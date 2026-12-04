//! Lowering: HIR to three-address code (`tac.rs`), for the `-O2` pipeline.
//!
//! Every evaluation-order guarantee of the stack-machine backend is kept:
//!
//! - Operands are evaluated left to right. An operand that is a mutable
//!   scalar local is read from the local's own vreg, so if a later operand
//!   assigns that local (`x + { x = 5; 1 }`), the earlier read is first
//!   copied into a temp (`snapshot`).
//! - Struct literal fields run in source order (`eval_order`).
//! - A struct argument is copied into its own slot as soon as it is
//!   evaluated, so later arguments can't change it.
//! - Assignment evaluates the value, then the place.
//! - `&&` and `||` short-circuit: they become branches between blocks.
//!
//! Struct values are addresses (in a vreg), copied right away by whoever
//! uses them, exactly as in `codegen.rs`.
//!
//! Division and remainder checks are explicit branches to blocks that
//! `Panic`, so every panic is visible in the CFG. Dividing by a literal
//! other than 0 and -1 needs no checks.
//!
//! An expression of type `!` ends its block with a terminator. Code after
//! it goes in a fresh block with no predecessors, which the CFG cleanup
//! removes. Where such an expression's value would be used, the operand is
//! a placeholder `0`, only ever read by that unreachable code.

use std::collections::{HashMap, HashSet};

use crate::ast::{BinaryOp, UnaryOp};
use crate::codegen::{Panic, Routine};
use crate::hir::{Block, ElseBranch, Expr, ExprKind, FnDef, LocalId, Program, StmtKind};
use crate::layout::Layouts;
use crate::span::Span;
use crate::tac::{
    self, BinOp, BlockId, Callee, CmpOp, Function, Inst, Operand, Param, Slot, SlotInfo,
    Terminator, VReg,
};
use crate::types::Ty;

/// Lowers every function of `program`.
pub fn lower_program(program: &Program) -> Vec<Function> {
    let layouts = Layouts::compute(program);
    let mut functions = Vec::new();
    for def in &program.fns {
        functions.push(lower_function(program, &layouts, def));
    }
    functions
}

/// What an expression produced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Value {
    /// An `i64` or `bool`.
    Scalar(Operand),
    /// A struct: the address of its bytes.
    Address(VReg),
    /// Nothing: a `()`, a zero-sized struct... or an expression of type `!`,
    /// whose code never finishes.
    Nothing,
}

/// Where a local lives.
#[derive(Debug, Clone, Copy)]
enum Home {
    VReg(VReg),
    Slot(Slot),
    /// `()` and `!` locals take no space.
    Nowhere,
}

struct Lowerer<'a> {
    program: &'a Program,
    layouts: &'a Layouts,
    def: &'a FnDef,
    function: Function,
    /// The block instructions are added to.
    current: BlockId,
    homes: Vec<Home>,
    /// For each mutable scalar local's vreg, the local.
    mutable_locals: HashMap<VReg, LocalId>,
    /// Exit blocks of the enclosing loops, innermost last.
    loop_exits: Vec<BlockId>,
    /// The epilogue block, made when first needed.
    exit: Option<BlockId>,
    /// What `return` and the body's value are copied into: the scalar
    /// result, or the address of the struct result.
    result: Option<VReg>,
    /// Names already used by vregs, and by slots.
    vreg_names: HashSet<String>,
    slot_names: HashSet<String>,
    next_temp: u32,
}

fn lower_function(program: &Program, layouts: &Layouts, def: &FnDef) -> Function {
    let lowerer = Lowerer {
        program,
        layouts,
        def,
        function: Function {
            name: def.name.clone(),
            params: Vec::new(),
            sret: None,
            blocks: Vec::new(),
            entry: BlockId(0),
            vregs: Vec::new(),
            slots: Vec::new(),
        },
        current: BlockId(0),
        homes: Vec::new(),
        mutable_locals: HashMap::new(),
        loop_exits: Vec::new(),
        exit: None,
        result: None,
        vreg_names: HashSet::new(),
        slot_names: HashSet::new(),
        next_temp: 1,
    };
    lowerer.function()
}

impl<'a> Lowerer<'a> {
    // ---- Building blocks ----------------------------------------------

    fn new_block(&mut self) -> BlockId {
        let id = BlockId(self.function.blocks.len() as u32);
        self.function.blocks.push(tac::Block {
            insts: Vec::new(),
            term: None,
        });
        id
    }

    fn switch_to(&mut self, block: BlockId) {
        self.current = block;
    }

    fn emit(&mut self, inst: Inst) {
        let current = self.current;
        self.function.block_mut(current).insts.push(inst);
    }

    /// Ends the current block. Every block is ended exactly once: a second
    /// terminator is a lowering bug.
    fn terminate(&mut self, term: Terminator) {
        let current = self.current;
        let block = self.function.block_mut(current);
        assert!(block.term.is_none(), "bb{} terminated twice", current.0);
        block.term = Some(term);
    }

    fn jump(&mut self, target: BlockId) {
        self.terminate(Terminator::Jump(target));
    }

    /// After a terminator that isn't followed by a known block (`return`,
    /// `break`): later code goes in a fresh block, which nothing jumps to.
    fn start_unreachable_block(&mut self) {
        let block = self.new_block();
        self.switch_to(block);
    }

    /// A block that panics with `panic`, blamed on `span`.
    fn panic_block(&mut self, panic: Panic, span: Span) -> BlockId {
        let block = self.new_block();
        let saved = self.current;
        self.switch_to(block);
        self.emit(Inst::Panic { panic, span });
        self.terminate(Terminator::Unreachable);
        self.switch_to(saved);
        block
    }

    // ---- Vregs and slots ----------------------------------------------

    /// `name`, or `name.2`, `name.3`... if it is taken.
    fn unique(used: &mut HashSet<String>, name: &str) -> String {
        let mut candidate = name.to_string();
        let mut suffix = 2;
        while used.contains(&candidate) {
            candidate = format!("{name}.{suffix}");
            suffix += 1;
        }
        used.insert(candidate.clone());
        candidate
    }

    fn named_vreg(&mut self, name: &str) -> VReg {
        let name = Self::unique(&mut self.vreg_names, name);
        let vreg = VReg(self.function.vregs.len() as u32);
        self.function.vregs.push(name);
        vreg
    }

    /// A fresh temporary: `t1`, `t2`... (skipping names locals took).
    fn temp(&mut self) -> VReg {
        loop {
            let name = format!("t{}", self.next_temp);
            self.next_temp += 1;
            if !self.vreg_names.contains(&name) {
                return self.named_vreg(&name);
            }
        }
    }

    fn new_slot(&mut self, name: &str, size: usize) -> Slot {
        let name = Self::unique(&mut self.slot_names, name);
        let slot = Slot(self.function.slots.len() as u32);
        self.function.slots.push(SlotInfo { name, size });
        slot
    }

    /// A vreg holding the address of `slot`.
    fn slot_addr(&mut self, slot: Slot) -> VReg {
        let dst = self.temp();
        self.emit(Inst::SlotAddr { dst, slot });
        dst
    }

    fn size_of(&self, ty: Ty) -> usize {
        self.layouts.size_of(ty)
    }

    fn is_scalar(ty: Ty) -> bool {
        ty == Ty::I64 || ty == Ty::Bool
    }

    /// Copies the struct at `src` to `dst`, unless it has no bytes.
    fn copy_bytes(&mut self, dst: VReg, src: VReg, ty: Ty) {
        let size = self.size_of(ty);
        if size > 0 {
            self.emit(Inst::CopyBytes { dst, src, size });
        }
    }

    /// `addr + offset`, as a vreg (`addr` itself when the offset is 0).
    fn offset_addr(&mut self, addr: VReg, offset: i64, span: Span) -> VReg {
        if offset == 0 {
            return addr;
        }
        let dst = self.temp();
        self.emit(Inst::BinOp {
            dst,
            op: BinOp::Add,
            a: Operand::VReg(addr),
            b: Operand::Imm(offset),
            span,
        });
        dst
    }

    // ---- Functions ----------------------------------------------------

    fn function(mut self) -> Function {
        let def = self.def;
        let entry = self.new_block();
        self.function.entry = entry;
        self.switch_to(entry);

        // Every local gets its home up front: parameters first, as the
        // HIR numbers them.
        for (index, local) in def.locals.iter().enumerate() {
            let home = if Self::is_scalar(local.ty) {
                let vreg = self.named_vreg(&local.name);
                if local.mutable {
                    self.mutable_locals.insert(vreg, LocalId(index));
                }
                Home::VReg(vreg)
            } else if let Ty::Struct(_) = local.ty {
                Home::Slot(self.new_slot(&local.name, self.size_of(local.ty)))
            } else {
                Home::Nowhere
            };
            self.homes.push(home);
        }
        for param in &def.params {
            let param = match self.homes[param.0] {
                Home::VReg(vreg) => Param::Scalar(vreg),
                Home::Slot(slot) => Param::Struct(slot),
                Home::Nowhere => Param::ZeroSized,
            };
            self.function.params.push(param);
        }
        if let Ty::Struct(_) = def.ret_ty {
            self.function.sret = Some(self.named_vreg("sret"));
        }
        if Self::is_scalar(def.ret_ty) || matches!(def.ret_ty, Ty::Struct(_)) {
            self.result = Some(self.named_vreg("ret"));
        }

        let value = self.block(&def.body);
        self.return_value(value);
        self.finish_exit();
        self.function
    }

    /// Copies `value` into the result and jumps to the epilogue: what both
    /// `return` and the end of the body do.
    fn return_value(&mut self, value: Value) {
        if let Some(result) = self.result {
            match value {
                Value::Scalar(operand) => self.emit(Inst::Copy {
                    dst: result,
                    src: operand,
                }),
                Value::Address(addr) => self.emit(Inst::Copy {
                    dst: result,
                    src: Operand::VReg(addr),
                }),
                // The value never arrives: this code is unreachable.
                Value::Nothing => {}
            }
        }
        let exit = self.exit_block();
        self.jump(exit);
    }

    fn exit_block(&mut self) -> BlockId {
        match self.exit {
            Some(exit) => exit,
            None => {
                let exit = self.new_block();
                self.exit = Some(exit);
                exit
            }
        }
    }

    /// The epilogue: a struct result is copied through the hidden pointer,
    /// whose value is then returned, as System V does.
    fn finish_exit(&mut self) {
        let exit = self.exit_block();
        self.switch_to(exit);
        let term = match (self.function.sret, self.result) {
            (Some(sret), Some(result)) => {
                self.copy_bytes(sret, result, self.def.ret_ty);
                Terminator::Return(Some(Operand::VReg(sret)))
            }
            (None, Some(result)) => Terminator::Return(Some(Operand::VReg(result))),
            _ => Terminator::Return(None),
        };
        self.terminate(term);
    }

    // ---- Blocks and statements ----------------------------------------

    fn block(&mut self, block: &Block) -> Value {
        for stmt in &block.stmts {
            match &stmt.kind {
                StmtKind::Let { local, init } => {
                    let value = self.expr(init);
                    self.store_local(*local, value);
                }
                StmtKind::Expr { expr, .. } => {
                    self.expr(expr);
                }
            }
        }
        match &block.tail {
            Some(tail) => self.expr(tail),
            None => Value::Nothing,
        }
    }

    /// Stores `value` into the whole of local `local`.
    fn store_local(&mut self, local: LocalId, value: Value) {
        match (self.homes[local.0], value) {
            (Home::VReg(vreg), Value::Scalar(src)) => self.emit(Inst::Copy { dst: vreg, src }),
            (Home::Slot(slot), Value::Address(src)) => {
                let dst = self.slot_addr(slot);
                let ty = self.def.locals[local.0].ty;
                self.copy_bytes(dst, src, ty);
            }
            // Zero-sized, or a value that never arrives.
            _ => {}
        }
    }

    // ---- Expressions --------------------------------------------------

    /// The operand for a scalar value. A missing value (from an expression
    /// of type `!`, in unreachable code) becomes a placeholder 0.
    fn scalar(value: Value) -> Operand {
        match value {
            Value::Scalar(operand) => operand,
            Value::Nothing => Operand::Imm(0),
            Value::Address(_) => unreachable!("typeck: a struct is not a scalar"),
        }
    }

    /// Lowers a scalar expression to an operand.
    fn operand(&mut self, expr: &Expr) -> Operand {
        let value = self.expr(expr);
        Self::scalar(value)
    }

    /// If `operand` is a mutable local's vreg and evaluating `later` may
    /// assign that local, copies the current value to a temp first.
    fn snapshot(&mut self, operand: Operand, later: &[&Expr]) -> Operand {
        let Operand::VReg(vreg) = operand else {
            return operand;
        };
        let Some(&local) = self.mutable_locals.get(&vreg) else {
            return operand;
        };
        let mut assigned = false;
        for expr in later {
            if assigns(expr, local) {
                assigned = true;
            }
        }
        if !assigned {
            return operand;
        }
        let dst = self.temp();
        self.emit(Inst::Copy { dst, src: operand });
        Operand::VReg(dst)
    }

    fn expr(&mut self, expr: &Expr) -> Value {
        match &expr.kind {
            ExprKind::IntLit(value) => Value::Scalar(Operand::Imm(*value)),
            ExprKind::Print(arg) => {
                let value = self.operand(arg);
                self.emit(Inst::Call {
                    dst: None,
                    callee: Callee::Runtime(Routine::print_for(arg.ty)),
                    args: vec![value],
                    sret: None,
                });
                Value::Nothing
            }
            ExprKind::BoolLit(value) => Value::Scalar(Operand::Imm(if *value { 1 } else { 0 })),
            ExprKind::UnitLit => Value::Nothing,
            ExprKind::Local(id) => match self.homes[id.0] {
                Home::VReg(vreg) => Value::Scalar(Operand::VReg(vreg)),
                Home::Slot(slot) => Value::Address(self.slot_addr(slot)),
                Home::Nowhere => Value::Nothing,
            },
            ExprKind::Unary { op, expr: operand } => {
                let a = self.operand(operand);
                let dst = self.temp();
                self.emit(Inst::Unary { dst, op: *op, a });
                Value::Scalar(Operand::VReg(dst))
            }
            ExprKind::Binary { op, lhs, rhs } => self.binary(expr, *op, lhs, rhs),
            ExprKind::Assign { target, value } => {
                self.assign(target, value);
                Value::Nothing
            }
            ExprKind::Call { func, args } => self.call(expr, *func, args),
            ExprKind::Field { base, index } => self.field(expr, base, *index),
            ExprKind::StructLit {
                id,
                fields,
                eval_order,
            } => {
                let name = format!("{}.lit", self.program.structs[id.0].name);
                let slot = self.new_slot(&name, self.size_of(expr.ty));
                let addr = self.slot_addr(slot);
                let offsets = self.layouts.of(*id).offsets.clone();
                // Fields run in the order the source writes them; each
                // value is stored as soon as it is known.
                for &index in eval_order {
                    let field = &fields[index];
                    let value = self.expr(field);
                    self.store_at(addr, offsets[index] as i64, field, value);
                }
                Value::Address(addr)
            }
            ExprKind::If {
                cond,
                then_block,
                else_branch,
            } => self.if_expr(expr, cond, then_block, else_branch.as_ref()),
            ExprKind::While { cond, body } => {
                let header = self.new_block();
                let body_block = self.new_block();
                let exit = self.new_block();
                self.jump(header);
                self.switch_to(header);
                self.cond(cond, body_block, exit);
                self.switch_to(body_block);
                self.loop_body(body, exit);
                self.jump(header);
                self.switch_to(exit);
                Value::Nothing
            }
            ExprKind::Loop { body } => {
                let body_block = self.new_block();
                let exit = self.new_block();
                self.jump(body_block);
                self.switch_to(body_block);
                self.loop_body(body, exit);
                self.jump(body_block);
                // Only reachable through a `break`.
                self.switch_to(exit);
                Value::Nothing
            }
            ExprKind::Break => {
                let exit = *self
                    .loop_exits
                    .last()
                    .expect("typeck rejects `break` outside loops");
                self.jump(exit);
                self.start_unreachable_block();
                Value::Nothing
            }
            ExprKind::Return(value) => {
                let value = match value {
                    Some(value) => self.expr(value),
                    None => Value::Nothing,
                };
                self.return_value(value);
                self.start_unreachable_block();
                Value::Nothing
            }
            ExprKind::Block(block) => self.block(block),
        }
    }

    fn loop_body(&mut self, body: &Block, exit: BlockId) {
        self.loop_exits.push(exit);
        self.block(body);
        self.loop_exits.pop();
    }

    /// Stores the value of `field_expr` at `addr + offset`.
    fn store_at(&mut self, addr: VReg, offset: i64, field_expr: &Expr, value: Value) {
        match value {
            Value::Scalar(src) => self.emit(Inst::Store { addr, offset, src }),
            Value::Address(src) => {
                let dst = self.offset_addr(addr, offset, field_expr.span);
                self.copy_bytes(dst, src, field_expr.ty);
            }
            Value::Nothing => {}
        }
    }

    fn binary(&mut self, expr: &Expr, op: BinaryOp, lhs: &Expr, rhs: &Expr) -> Value {
        if op == BinaryOp::And || op == BinaryOp::Or {
            // As a value: branch on the condition, then set 1 or 0.
            let dst = self.temp();
            let true_block = self.new_block();
            let false_block = self.new_block();
            let join = self.new_block();
            self.cond(expr, true_block, false_block);
            self.switch_to(true_block);
            self.emit(Inst::Copy {
                dst,
                src: Operand::Imm(1),
            });
            self.jump(join);
            self.switch_to(false_block);
            self.emit(Inst::Copy {
                dst,
                src: Operand::Imm(0),
            });
            self.jump(join);
            self.switch_to(join);
            return Value::Scalar(Operand::VReg(dst));
        }

        let a = self.operand(lhs);
        let a = self.snapshot(a, &[rhs]);
        let b = self.operand(rhs);
        let bin_op = match op {
            BinaryOp::Add => BinOp::Add,
            BinaryOp::Sub => BinOp::Sub,
            BinaryOp::Mul => BinOp::Mul,
            BinaryOp::Div => BinOp::Div,
            BinaryOp::Rem => BinOp::Rem,
            _ => BinOp::Cmp(CmpOp::from_binary(op).expect("a comparison")),
        };
        if bin_op == BinOp::Div || bin_op == BinOp::Rem {
            self.division_checks(bin_op, a, b, expr.span);
        }
        let dst = self.temp();
        self.emit(Inst::BinOp {
            dst,
            op: bin_op,
            a,
            b,
            span: expr.span,
        });
        Value::Scalar(Operand::VReg(dst))
    }

    /// Branches to a panic if `a op b` (division or remainder) would
    /// panic, and leaves the current block where it can't. Rust panics on
    /// a zero divisor and on `i64::MIN / -1`, so a literal divisor other
    /// than 0 and -1 needs no checks.
    fn division_checks(&mut self, op: BinOp, a: Operand, b: Operand, span: Span) {
        if let Operand::Imm(divisor) = b {
            if divisor != 0 && divisor != -1 {
                return;
            }
        }
        let (by_zero, overflow) = if op == BinOp::Div {
            (Panic::DivideByZero, Panic::DivideOverflow)
        } else {
            (Panic::RemainderByZero, Panic::RemainderOverflow)
        };
        let zero_panic = self.panic_block(by_zero, span);
        let check_minus_one = self.new_block();
        let check_min = self.new_block();
        let overflow_panic = self.panic_block(overflow, span);
        let ok = self.new_block();
        self.terminate(Terminator::Branch {
            op: CmpOp::Eq,
            a: b,
            b: Operand::Imm(0),
            then_bb: zero_panic,
            else_bb: check_minus_one,
        });
        self.switch_to(check_minus_one);
        self.terminate(Terminator::Branch {
            op: CmpOp::Eq,
            a: b,
            b: Operand::Imm(-1),
            then_bb: check_min,
            else_bb: ok,
        });
        self.switch_to(check_min);
        self.terminate(Terminator::Branch {
            op: CmpOp::Eq,
            a,
            b: Operand::Imm(i64::MIN),
            then_bb: overflow_panic,
            else_bb: ok,
        });
        self.switch_to(ok);
    }

    /// Lowers a `bool` expression for control flow only: jumps to
    /// `then_block` if it is true, to `else_block` if false, and ends the
    /// current block. `&&` and `||` become chains of branches, so the right
    /// side runs only when it must.
    fn cond(&mut self, cond: &Expr, then_block: BlockId, else_block: BlockId) {
        match &cond.kind {
            ExprKind::Binary { op, lhs, rhs } if op.is_comparison() => {
                let a = self.operand(lhs);
                let a = self.snapshot(a, &[rhs]);
                let b = self.operand(rhs);
                self.terminate(Terminator::Branch {
                    op: CmpOp::from_binary(*op).expect("a comparison"),
                    a,
                    b,
                    then_bb: then_block,
                    else_bb: else_block,
                });
            }
            ExprKind::Binary {
                op: BinaryOp::And,
                lhs,
                rhs,
            } => {
                // a && b: a false is enough to go to else.
                let right = self.new_block();
                self.cond(lhs, right, else_block);
                self.switch_to(right);
                self.cond(rhs, then_block, else_block);
            }
            ExprKind::Binary {
                op: BinaryOp::Or,
                lhs,
                rhs,
            } => {
                // a || b: a true is enough to go to then.
                let right = self.new_block();
                self.cond(lhs, then_block, right);
                self.switch_to(right);
                self.cond(rhs, then_block, else_block);
            }
            ExprKind::Unary {
                op: UnaryOp::Not,
                expr: operand,
            } => self.cond(operand, else_block, then_block),
            ExprKind::BoolLit(value) => {
                self.jump(if *value { then_block } else { else_block });
            }
            _ => {
                let value = self.operand(cond);
                self.terminate(Terminator::Branch {
                    op: CmpOp::Ne,
                    a: value,
                    b: Operand::Imm(0),
                    then_bb: then_block,
                    else_bb: else_block,
                });
            }
        }
    }

    fn if_expr(
        &mut self,
        expr: &Expr,
        cond: &Expr,
        then_block: &Block,
        else_branch: Option<&ElseBranch>,
    ) -> Value {
        // Where both branches put the value: a vreg for a scalar, a slot
        // for a struct (whose address is taken before branching, so it is
        // defined on both paths).
        let mut result_vreg = None;
        let mut result_addr = None;
        if Self::is_scalar(expr.ty) {
            result_vreg = Some(self.temp());
        } else if let Ty::Struct(_) = expr.ty {
            let slot = self.new_slot("if.result", self.size_of(expr.ty));
            result_addr = Some(self.slot_addr(slot));
        }

        let then_entry = self.new_block();
        let else_entry = self.new_block();
        let join = self.new_block();
        self.cond(cond, then_entry, else_entry);

        self.switch_to(then_entry);
        let value = self.block(then_block);
        self.set_result(result_vreg, result_addr, value, expr.ty);
        self.jump(join);

        self.switch_to(else_entry);
        let value = match else_branch {
            Some(ElseBranch::Block(block)) => self.block(block),
            Some(ElseBranch::If(else_if)) => self.expr(else_if),
            None => Value::Nothing,
        };
        self.set_result(result_vreg, result_addr, value, expr.ty);
        self.jump(join);

        self.switch_to(join);
        match (result_vreg, result_addr) {
            (Some(vreg), _) => Value::Scalar(Operand::VReg(vreg)),
            (_, Some(addr)) => Value::Address(addr),
            _ => Value::Nothing,
        }
    }

    fn set_result(&mut self, vreg: Option<VReg>, addr: Option<VReg>, value: Value, ty: Ty) {
        match (vreg, addr, value) {
            (Some(dst), _, Value::Scalar(src)) => self.emit(Inst::Copy { dst, src }),
            (_, Some(dst), Value::Address(src)) => self.copy_bytes(dst, src, ty),
            // A branch of type `!` produces no value.
            _ => {}
        }
    }

    fn field(&mut self, expr: &Expr, base: &Expr, index: usize) -> Value {
        let Value::Address(addr) = self.expr(base) else {
            // A base of type `!`: unreachable.
            return Value::Nothing;
        };
        let Ty::Struct(id) = base.ty else {
            unreachable!("typeck allows field access only on structs");
        };
        let offset = self.layouts.of(id).offsets[index] as i64;
        if let Ty::Struct(_) = expr.ty {
            Value::Address(self.offset_addr(addr, offset, expr.span))
        } else if Self::is_scalar(expr.ty) {
            let dst = self.temp();
            self.emit(Inst::Load { dst, addr, offset });
            Value::Scalar(Operand::VReg(dst))
        } else {
            Value::Nothing
        }
    }

    /// `target = value`: the value first, then the place. A place is a
    /// local or fields of one, so finding it has no effects.
    fn assign(&mut self, target: &Expr, value: &Expr) {
        let value_result = self.expr(value);
        let (local, offset) = place(target, self.layouts);
        match (self.homes[local.0], value_result) {
            (_, Value::Nothing) => {}
            (Home::VReg(vreg), Value::Scalar(src)) => {
                self.emit(Inst::Copy { dst: vreg, src });
            }
            (Home::Slot(slot), _) => {
                let base = self.slot_addr(slot);
                self.store_at(base, offset, target, value_result);
            }
            _ => unreachable!("typeck: assignment types match"),
        }
    }

    fn call(&mut self, expr: &Expr, func: crate::hir::FnId, args: &[Expr]) -> Value {
        let callee = self.program.fns[func.0].name.clone();
        let mut operands = Vec::new();
        for (index, arg) in args.iter().enumerate() {
            let value = self.expr(arg);
            let operand = match value {
                Value::Scalar(operand) => {
                    let mut later = Vec::new();
                    for next in &args[index + 1..] {
                        later.push(next);
                    }
                    self.snapshot(operand, &later)
                }
                // A struct argument is copied right away into its own slot,
                // and the copy's address is passed.
                Value::Address(src) => {
                    let name = match &arg.kind {
                        ExprKind::Local(id) => format!("{}.copy", self.def.locals[id.0].name),
                        _ => "arg.copy".to_string(),
                    };
                    let slot = self.new_slot(&name, self.size_of(arg.ty));
                    let dst = self.slot_addr(slot);
                    self.copy_bytes(dst, src, arg.ty);
                    Operand::VReg(dst)
                }
                Value::Nothing => Operand::Imm(0),
            };
            operands.push(operand);
        }

        let ret_ty = self.program.fns[func.0].ret_ty;
        if let Ty::Struct(_) = ret_ty {
            let slot = self.new_slot(&format!("{callee}.ret"), self.size_of(ret_ty));
            let sret = self.slot_addr(slot);
            self.emit(Inst::Call {
                dst: None,
                callee: Callee::Fn(callee),
                args: operands,
                sret: Some(sret),
            });
            // The callee returns `sret` itself.
            return Value::Address(sret);
        }
        let dst = if Self::is_scalar(expr.ty) {
            Some(self.temp())
        } else {
            None
        };
        self.emit(Inst::Call {
            dst,
            callee: Callee::Fn(callee),
            args: operands,
            sret: None,
        });
        match dst {
            Some(dst) => Value::Scalar(Operand::VReg(dst)),
            None => Value::Nothing,
        }
    }
}

/// The local at the root of assignment target `target`, and the byte
/// offset of the target inside it.
fn place(target: &Expr, layouts: &Layouts) -> (LocalId, i64) {
    match &target.kind {
        ExprKind::Local(id) => (*id, 0),
        ExprKind::Field { base, index } => {
            let (local, base_offset) = place(base, layouts);
            let Ty::Struct(id) = base.ty else {
                unreachable!("typeck allows field access only on structs");
            };
            (local, base_offset + layouts.of(id).offsets[*index] as i64)
        }
        _ => unreachable!("the parser only allows locals and fields as targets"),
    }
}

/// Does evaluating `expr` possibly assign (part of) local `local`?
fn assigns(expr: &Expr, local: LocalId) -> bool {
    match &expr.kind {
        ExprKind::IntLit(_)
        | ExprKind::BoolLit(_)
        | ExprKind::UnitLit
        | ExprKind::Local(_)
        | ExprKind::Break
        | ExprKind::Return(None) => false,
        ExprKind::Unary { expr: operand, .. } => assigns(operand, local),
        ExprKind::Binary { lhs, rhs, .. } => assigns(lhs, local) || assigns(rhs, local),
        ExprKind::Assign { target, value } => {
            let mut root = target.as_ref();
            while let ExprKind::Field { base, .. } = &root.kind {
                root = base;
            }
            root.kind == ExprKind::Local(local) || assigns(value, local)
        }
        ExprKind::Call { args, .. } => any_assigns(args.iter(), local),
        ExprKind::Print(arg) => assigns(arg, local),
        ExprKind::Field { base, .. } => assigns(base, local),
        ExprKind::StructLit { fields, .. } => any_assigns(fields.iter(), local),
        ExprKind::If {
            cond,
            then_block,
            else_branch,
        } => {
            let else_assigns = match else_branch {
                Some(ElseBranch::Block(block)) => block_assigns(block, local),
                Some(ElseBranch::If(else_if)) => assigns(else_if, local),
                None => false,
            };
            assigns(cond, local) || block_assigns(then_block, local) || else_assigns
        }
        ExprKind::While { cond, body } => assigns(cond, local) || block_assigns(body, local),
        ExprKind::Loop { body } => block_assigns(body, local),
        ExprKind::Return(Some(value)) => assigns(value, local),
        ExprKind::Block(block) => block_assigns(block, local),
    }
}

fn any_assigns<'e>(exprs: impl Iterator<Item = &'e Expr>, local: LocalId) -> bool {
    for expr in exprs {
        if assigns(expr, local) {
            return true;
        }
    }
    false
}

fn block_assigns(block: &Block, local: LocalId) -> bool {
    for stmt in &block.stmts {
        let expr = match &stmt.kind {
            StmtKind::Let { init, .. } => init,
            StmtKind::Expr { expr, .. } => expr,
        };
        if assigns(expr, local) {
            return true;
        }
    }
    match &block.tail {
        Some(tail) => assigns(tail, local),
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cfg;
    use crate::lexer::tokenize;
    use crate::parser::parse_program;
    use crate::typeck::check_program;

    /// Lowers `source` and prints function `name`, straight from lowering
    /// (no cleanup), with predecessors.
    fn lowered(source: &str, name: &str) -> String {
        let tokens = tokenize(source).unwrap();
        let program = check_program(&parse_program(&tokens).unwrap()).unwrap();
        for function in lower_program(&program) {
            if function.name == name {
                let preds = cfg::analyze(&function).preds;
                return tac::print_function(&function, &preds);
            }
        }
        panic!("no function {name}");
    }

    #[test]
    fn fib() {
        let expected = "\
fn fib(n)

bb0:  # entry
  branch n < 2 then bb1 else bb2

bb1:  # preds: bb0
  t1 = n
  jump bb3

bb2:  # preds: bb0
  t2 = n - 1
  t3 = call fib(t2)
  t4 = n - 2
  t5 = call fib(t4)
  t6 = t3 + t5
  t1 = t6
  jump bb3

bb3:  # preds: bb1, bb2
  ret = t1
  jump bb4

bb4:  # preds: bb3
  return ret
";
        assert_eq!(lowered(include_str!("../examples/fib.rs"), "fib"), expected);
    }

    #[test]
    fn short_circuit_condition() {
        let source = "fn f(a: i64, b: i64) -> i64 {\n\
                      if a < 1 && (b > 2 || !(a == b)) { 1 } else { 2 }\n\
                      }\n\
                      fn main() {}";
        // Each comparison is its own branch; `!` swaps the targets. The
        // right side of `&&` (bb4) only runs when `a < 1`.
        let expected = "\
fn f(a, b)

bb0:  # entry
  branch a < 1 then bb4 else bb2

bb1:  # preds: bb4, bb5
  t1 = 1
  jump bb3

bb2:  # preds: bb0, bb5
  t1 = 2
  jump bb3

bb3:  # preds: bb1, bb2
  ret = t1
  jump bb6

bb4:  # preds: bb0
  branch b > 2 then bb1 else bb5

bb5:  # preds: bb4
  branch a == b then bb2 else bb1

bb6:  # preds: bb3
  return ret
";
        assert_eq!(lowered(source, "f"), expected);
    }

    #[test]
    fn struct_literal_fields_in_source_order() {
        let source = "struct P { x: i64, y: i64 }\n\
                      fn f(n: i64) -> P { let mut c = n; P { y: { c = c + 1; c }, x: c * 10 } }\n\
                      fn main() {}";
        // y (offset 8) is evaluated and stored before x (offset 0), and x
        // sees the incremented c.
        let expected = "\
fn f(n)  # struct result through sret
  slot P.lit: 16 bytes

bb0:  # entry
  c = n
  t1 = &P.lit
  t2 = c + 1
  c = t2
  store [t1 + 8], c
  t3 = c * 10
  store [t1 + 0], t3
  ret = t1
  jump bb1

bb1:  # preds: bb0
  copy 16 bytes [sret] <- [ret]
  return sret
";
        assert_eq!(lowered(source, "f"), expected);
    }

    #[test]
    fn loop_with_break() {
        let source = "fn f(n: i64) -> i64 {\n\
                      let mut i = 0; loop { if i * i > n { break; } i = i + 1; } i\n\
                      }\n\
                      fn main() {}";
        // `break` jumps to the loop's exit (bb2). The code after it would
        // fall to the `if`'s join (bb5) from a block nothing reaches (bb6).
        let expected = "\
fn f(n)

bb0:  # entry
  i = 0
  jump bb1

bb1:  # preds: bb0, bb5
  t1 = i * i
  branch t1 > n then bb3 else bb4

bb2:  # preds: bb3
  ret = i
  jump bb7

bb3:  # preds: bb1
  jump bb2

bb4:  # preds: bb1
  jump bb5

bb5:  # preds: bb4, bb6
  t2 = i + 1
  i = t2
  jump bb1

bb6:  # no preds
  jump bb5

bb7:  # preds: bb2
  return ret
";
        assert_eq!(lowered(source, "f"), expected);
    }

    #[test]
    fn division_checks_are_branches_to_panics() {
        let source = "fn f(a: i64, b: i64) -> i64 { a / b + a % 3 }\nfn main() {}";
        let expected = "\
fn f(a, b)

bb0:  # entry
  branch b == 0 then bb1 else bb2

bb1:  # preds: bb0
  panic \"attempt to divide by zero\"
  unreachable

bb2:  # preds: bb0
  branch b == -1 then bb3 else bb5

bb3:  # preds: bb2
  branch a == -9223372036854775808 then bb4 else bb5

bb4:  # preds: bb3
  panic \"attempt to divide with overflow\"
  unreachable

bb5:  # preds: bb2, bb3
  t1 = a / b
  t2 = a % 3
  t3 = t1 + t2
  ret = t3
  jump bb6

bb6:  # preds: bb5
  return ret
";
        assert_eq!(lowered(source, "f"), expected);
    }

    #[test]
    fn earlier_operands_see_values_before_later_assignments() {
        // `x` is read before the right side assigns it: copied first.
        let source = "fn f() -> i64 { let mut x = 1; x + { x = 5; x } }\nfn main() {}";
        let out = lowered(source, "f");
        assert!(out.contains("  t1 = x\n  x = 5\n  t2 = t1 + x\n"), "{out}");
        // Without an assignment there's no copy.
        let out = lowered("fn f() -> i64 { let mut x = 1; x + x }\nfn main() {}", "f");
        assert!(out.contains("  t1 = x + x\n"), "{out}");
    }

    #[test]
    fn struct_arguments_are_copied_when_evaluated() {
        let source = "struct P { x: i64 }\n\
                      fn g(p: P, n: i64) -> i64 { p.x + n }\n\
                      fn f() -> i64 { let mut p = P { x: 1 }; g(p, { p.x = 5; 0 }) }\n\
                      fn main() {}";
        let out = lowered(source, "f");
        let copy = out.find("copy 8 bytes [t4] <- [t3]").expect("the snapshot");
        let assign = out.find("store [t5 + 0], 5").expect("the assignment");
        assert!(copy < assign, "{out}");
        assert!(out.contains("call g(t4, 0)"), "{out}");
    }
}
