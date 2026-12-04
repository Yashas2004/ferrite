//! Three-address code: the IR of the `-O2` pipeline.
//!
//! A function is a list of basic blocks. Each block is a straight list of
//! instructions, each doing one small thing, and ends with exactly one
//! terminator that says where control goes next. The edges between blocks
//! form the control-flow graph (see `cfg.rs`).
//!
//! Values:
//!
//! - A virtual register (`VReg`) holds one 8-byte scalar: an `i64`, a
//!   `bool` (0 or 1), or an address. There are as many as needed.
//! - A slot (`Slot`) is a region of the frame, as big as a struct. Every
//!   struct-typed local, parameter and temporary lives in one; structs
//!   never live in vregs. Instructions reach a slot through its address
//!   (`SlotAddr`).
//!
//! This is NOT static single assignment: a vreg may be assigned more than
//! once. Each scalar `let mut` local is one vreg, assigned at every
//! assignment, and the result of an `if` is one vreg that each branch
//! assigns. Converting to SSA (with phi nodes at join blocks) would make
//! dataflow optimizations simpler, and is a possible future direction.

use std::fmt::Write;

use crate::ast::{BinaryOp, UnaryOp};
use crate::codegen::{Panic, Routine};
use crate::span::Span;

/// A virtual register: an index into `Function::vregs`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct VReg(pub u32);

/// A frame slot: an index into `Function::slots`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Slot(pub u32);

/// A basic block: an index into `Function::blocks`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BlockId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operand {
    VReg(VReg),
    Imm(i64),
}

/// Binary operators. Arithmetic wraps. `Div` and `Rem` are the raw machine
/// operations: the checks that make them panic like Rust are explicit
/// branches before them, so a `Div` whose divisor is 0 is never reached.
/// Comparisons give 0 or 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Cmp(CmpOp),
}

/// Signed comparisons, used by `BinOp::Cmp` and by `Branch`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CmpOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

impl CmpOp {
    pub fn from_binary(op: BinaryOp) -> Option<CmpOp> {
        match op {
            BinaryOp::Eq => Some(CmpOp::Eq),
            BinaryOp::Ne => Some(CmpOp::Ne),
            BinaryOp::Lt => Some(CmpOp::Lt),
            BinaryOp::Le => Some(CmpOp::Le),
            BinaryOp::Gt => Some(CmpOp::Gt),
            BinaryOp::Ge => Some(CmpOp::Ge),
            _ => None,
        }
    }

    pub fn evaluate(self, a: i64, b: i64) -> bool {
        match self {
            CmpOp::Eq => a == b,
            CmpOp::Ne => a != b,
            CmpOp::Lt => a < b,
            CmpOp::Le => a <= b,
            CmpOp::Gt => a > b,
            CmpOp::Ge => a >= b,
        }
    }

    pub fn symbol(self) -> &'static str {
        match self {
            CmpOp::Eq => "==",
            CmpOp::Ne => "!=",
            CmpOp::Lt => "<",
            CmpOp::Le => "<=",
            CmpOp::Gt => ">",
            CmpOp::Ge => ">=",
        }
    }
}

impl BinOp {
    pub fn symbol(self) -> &'static str {
        match self {
            BinOp::Add => "+",
            BinOp::Sub => "-",
            BinOp::Mul => "*",
            BinOp::Div => "/",
            BinOp::Rem => "%",
            BinOp::Cmp(op) => op.symbol(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Inst {
    /// `dst = src`
    Copy { dst: VReg, src: Operand },
    /// `dst = a op b`. `span` is the source operation, for warnings.
    BinOp {
        dst: VReg,
        op: BinOp,
        a: Operand,
        b: Operand,
        span: Span,
    },
    /// `dst = op a`
    Unary { dst: VReg, op: UnaryOp, a: Operand },
    /// `dst = load [addr + offset]`: read 8 bytes.
    Load { dst: VReg, addr: VReg, offset: i64 },
    /// `store [addr + offset], src`: write 8 bytes.
    Store {
        addr: VReg,
        offset: i64,
        src: Operand,
    },
    /// `dst = &slot`
    SlotAddr { dst: VReg, slot: Slot },
    /// Copy `size` bytes from `[src]` to `[dst]`. Every size is a multiple
    /// of 8.
    CopyBytes { dst: VReg, src: VReg, size: usize },
    /// `dst = call callee(args)`. Every argument is one word: a scalar,
    /// a struct's address, or 0 for a zero-sized value. A callee returning
    /// a struct gets `sret`, the address of the slot to write the result
    /// to, as a hidden first argument, and returns that same address.
    Call {
        dst: Option<VReg>,
        callee: Callee,
        args: Vec<Operand>,
        sret: Option<VReg>,
    },
    /// Print the panic message and exit with status 101. Never falls
    /// through: it is the last instruction of its block, whose terminator
    /// is `Unreachable`. `span` is the operation that panics.
    Panic { panic: Panic, span: Span },
}

/// What a `Call` calls: a function of the program, or a runtime routine
/// such as `print`'s. Either way it is a real call, with side effects
/// and clobbering the caller-saved registers, so the passes that treat
/// calls specially need no extra case.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Callee {
    Fn(String),
    Runtime(Routine),
}

impl Callee {
    /// The assembly symbol called.
    pub fn symbol(&self) -> String {
        match self {
            Callee::Fn(name) => format!("_fe_{name}"),
            Callee::Runtime(routine) => routine.symbol().to_string(),
        }
    }

    /// The name `--tac` prints: a function's own name, or a routine's
    /// symbol, which can't clash with one.
    pub fn name(&self) -> String {
        match self {
            Callee::Fn(name) => name.clone(),
            Callee::Runtime(routine) => routine.symbol().to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Terminator {
    Jump(BlockId),
    /// Go to `then_bb` if `a op b`, else to `else_bb`.
    Branch {
        op: CmpOp,
        a: Operand,
        b: Operand,
        then_bb: BlockId,
        else_bb: BlockId,
    },
    /// Return from the function, with a value in %rax if given.
    Return(Option<Operand>),
    /// Control never gets here: after a `Panic`, or in a block nothing
    /// jumps to.
    Unreachable,
}

impl Terminator {
    /// The blocks control may go to next, in order (then before else).
    pub fn successors(&self) -> Vec<BlockId> {
        match self {
            Terminator::Jump(target) => vec![*target],
            Terminator::Branch {
                then_bb, else_bb, ..
            } => vec![*then_bb, *else_bb],
            Terminator::Return(_) | Terminator::Unreachable => Vec::new(),
        }
    }

    /// Replaces every jump to `from` with a jump to `to`.
    pub fn retarget(&mut self, from: BlockId, to: BlockId) {
        match self {
            Terminator::Jump(target) => {
                if *target == from {
                    *target = to;
                }
            }
            Terminator::Branch {
                then_bb, else_bb, ..
            } => {
                if *then_bb == from {
                    *then_bb = to;
                }
                if *else_bb == from {
                    *else_bb = to;
                }
            }
            Terminator::Return(_) | Terminator::Unreachable => {}
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    pub insts: Vec<Inst>,
    /// `None` only while the block is being built. The validator rejects a
    /// finished block without one.
    pub term: Option<Terminator>,
}

/// How a parameter arrives and where it is kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Param {
    /// An `i64` or `bool`, kept in this vreg.
    Scalar(VReg),
    /// A struct, passed as the address of the caller's copy and copied into
    /// this slot on entry, so the callee owns its value.
    Struct(Slot),
    /// A zero-sized value (`()` or an empty struct): its argument word is
    /// ignored.
    ZeroSized,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlotInfo {
    /// For printing, e.g. `p` or `literal.3`.
    pub name: String,
    pub size: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Function {
    pub name: String,
    pub params: Vec<Param>,
    /// For a function returning a struct: the vreg holding the hidden
    /// return pointer, which arrives in %rdi.
    pub sret: Option<VReg>,
    /// Indexed by `BlockId`.
    pub blocks: Vec<Block>,
    pub entry: BlockId,
    /// Debug names of the vregs, indexed by `VReg`: a local's name (made
    /// unique, `x.2` for a shadowing `x`) or `t<n>` for a temporary.
    pub vregs: Vec<String>,
    /// Indexed by `Slot`.
    pub slots: Vec<SlotInfo>,
}

impl Function {
    pub fn block(&self, id: BlockId) -> &Block {
        &self.blocks[id.0 as usize]
    }

    pub fn block_mut(&mut self, id: BlockId) -> &mut Block {
        &mut self.blocks[id.0 as usize]
    }

    pub fn vreg_name(&self, vreg: VReg) -> &str {
        &self.vregs[vreg.0 as usize]
    }

    /// The terminator of a finished block.
    pub fn term(&self, id: BlockId) -> &Terminator {
        self.block(id)
            .term
            .as_ref()
            .expect("finished blocks have a terminator")
    }
}

// ---- Printing ----------------------------------------------------------

/// Prints a function, one block per paragraph:
///
/// ```text
/// fn fib(n)
/// bb0:  # entry
///   branch n < 2 then bb1 else bb2
/// bb1:  # preds: bb0
///   return n
/// ```
///
/// `preds` gives each block's predecessors, for the header comments.
pub fn print_function(function: &Function, preds: &[Vec<BlockId>]) -> String {
    let mut out = String::new();
    let mut params = Vec::new();
    for param in &function.params {
        match param {
            Param::Scalar(vreg) => params.push(function.vreg_name(*vreg).to_string()),
            Param::Struct(slot) => {
                params.push(format!("&{}", function.slots[slot.0 as usize].name))
            }
            Param::ZeroSized => params.push("_".to_string()),
        }
    }
    let _ = write!(out, "fn {}({})", function.name, params.join(", "));
    if let Some(sret) = function.sret {
        let _ = write!(
            out,
            "  # struct result through {}",
            function.vreg_name(sret)
        );
    }
    out.push('\n');
    for slot in &function.slots {
        let _ = writeln!(out, "  slot {}: {} bytes", slot.name, slot.size);
    }
    for (index, block) in function.blocks.iter().enumerate() {
        let id = BlockId(index as u32);
        out.push('\n');
        out.push_str(&block_header(function, id, preds));
        for inst in &block.insts {
            let _ = writeln!(out, "  {}", print_inst(function, inst));
        }
        match &block.term {
            Some(term) => {
                let _ = writeln!(out, "  {}", print_term(function, term));
            }
            None => out.push_str("  <no terminator>\n"),
        }
    }
    out
}

/// `bb1:  # preds: bb0, bb3`, or `bb0:  # entry`.
pub fn block_header(function: &Function, id: BlockId, preds: &[Vec<BlockId>]) -> String {
    let mut notes = Vec::new();
    if id == function.entry {
        notes.push("entry".to_string());
    }
    if let Some(block_preds) = preds.get(id.0 as usize) {
        if !block_preds.is_empty() {
            let mut names = Vec::new();
            for pred in block_preds {
                names.push(format!("bb{}", pred.0));
            }
            notes.push(format!("preds: {}", names.join(", ")));
        } else if id != function.entry {
            notes.push("no preds".to_string());
        }
    }
    if notes.is_empty() {
        format!("bb{}:\n", id.0)
    } else {
        format!("bb{}:  # {}\n", id.0, notes.join("; "))
    }
}

pub fn print_operand(function: &Function, operand: Operand) -> String {
    match operand {
        Operand::VReg(vreg) => function.vreg_name(vreg).to_string(),
        Operand::Imm(value) => value.to_string(),
    }
}

pub fn print_inst(function: &Function, inst: &Inst) -> String {
    let v = |vreg: VReg| function.vreg_name(vreg).to_string();
    let o = |operand: Operand| print_operand(function, operand);
    match inst {
        Inst::Copy { dst, src } => format!("{} = {}", v(*dst), o(*src)),
        Inst::BinOp { dst, op, a, b, .. } => {
            format!("{} = {} {} {}", v(*dst), o(*a), op.symbol(), o(*b))
        }
        Inst::Unary { dst, op, a } => {
            let symbol = match op {
                UnaryOp::Neg => "-",
                UnaryOp::Not => "!",
            };
            format!("{} = {symbol}{}", v(*dst), o(*a))
        }
        Inst::Load { dst, addr, offset } => {
            format!("{} = load [{} + {offset}]", v(*dst), v(*addr))
        }
        Inst::Store { addr, offset, src } => {
            format!("store [{} + {offset}], {}", v(*addr), o(*src))
        }
        Inst::SlotAddr { dst, slot } => {
            format!("{} = &{}", v(*dst), function.slots[slot.0 as usize].name)
        }
        Inst::CopyBytes { dst, src, size } => {
            format!("copy {size} bytes [{}] <- [{}]", v(*dst), v(*src))
        }
        Inst::Call {
            dst,
            callee,
            args,
            sret,
        } => {
            let mut text = String::new();
            if let Some(dst) = dst {
                text.push_str(&format!("{} = ", v(*dst)));
            }
            let mut printed = Vec::new();
            for arg in args {
                printed.push(o(*arg));
            }
            text.push_str(&format!("call {}({})", callee.name(), printed.join(", ")));
            if let Some(sret) = sret {
                text.push_str(&format!(" sret {}", v(*sret)));
            }
            text
        }
        Inst::Panic { panic, .. } => format!("panic \"{}\"", panic.message()),
    }
}

pub fn print_term(function: &Function, term: &Terminator) -> String {
    let o = |operand: Operand| print_operand(function, operand);
    match term {
        Terminator::Jump(target) => format!("jump bb{}", target.0),
        Terminator::Branch {
            op,
            a,
            b,
            then_bb,
            else_bb,
        } => format!(
            "branch {} {} {} then bb{} else bb{}",
            o(*a),
            op.symbol(),
            o(*b),
            then_bb.0,
            else_bb.0
        ),
        Terminator::Return(Some(value)) => format!("return {}", o(*value)),
        Terminator::Return(None) => "return".to_string(),
        Terminator::Unreachable => "unreachable".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prints_blocks_with_predecessors() {
        let n = VReg(0);
        let function = Function {
            name: "f".to_string(),
            params: vec![Param::Scalar(n)],
            sret: None,
            blocks: vec![
                Block {
                    insts: Vec::new(),
                    term: Some(Terminator::Branch {
                        op: CmpOp::Lt,
                        a: Operand::VReg(n),
                        b: Operand::Imm(2),
                        then_bb: BlockId(1),
                        else_bb: BlockId(2),
                    }),
                },
                Block {
                    insts: Vec::new(),
                    term: Some(Terminator::Return(Some(Operand::VReg(n)))),
                },
                Block {
                    insts: vec![Inst::Panic {
                        panic: Panic::DivideByZero,
                        span: Span::new(0, 0),
                    }],
                    term: Some(Terminator::Unreachable),
                },
            ],
            entry: BlockId(0),
            vregs: vec!["n".to_string()],
            slots: vec![SlotInfo {
                name: "p".to_string(),
                size: 16,
            }],
        };
        let preds = vec![Vec::new(), vec![BlockId(0)], vec![BlockId(0)]];
        let expected = "\
fn f(n)
  slot p: 16 bytes

bb0:  # entry
  branch n < 2 then bb1 else bb2

bb1:  # preds: bb0
  return n

bb2:  # preds: bb0
  panic \"attempt to divide by zero\"
  unreachable
";
        assert_eq!(print_function(&function, &preds), expected);
    }
}
