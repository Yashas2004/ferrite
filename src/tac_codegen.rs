//! The `-O2` backend: x86-64 assembly from TAC.
//!
//! The register allocator (`regalloc.rs`) gives every vreg a location: a
//! register, or a spill slot in the frame. Each TAC instruction then
//! becomes a few machine instructions:
//!
//! - An operand in a register, or an immediate that fits in 32 bits, is
//!   used in place: `cmpq $2, %rbx`, `addq %r12, %rbx`, `movq %rbx, %rdi`.
//! - A spilled operand (or a 64-bit immediate) is loaded into a scratch
//!   register first: %rax, %rcx, %rdx and %r11, which the allocator never
//!   hands out.
//! - A result is computed in its destination's register, or in a scratch
//!   register and then stored to its spill slot.
//!
//! With `--no-regalloc`, every vreg is spilled to its own slot, as in the
//! naive backend of phase 7a: each instruction loads its operands, works,
//! and stores its result back.
//!
//! Structs always live in frame slots (`Slot`), never in registers; only
//! their addresses are vregs.
//!
//! The frame size is computed once, up front, and %rsp never moves after
//! the prologue: there are no pushes but the prologue's. Arguments beyond
//! the sixth are written to an outgoing-argument area at the bottom of the
//! frame, big enough for the call that needs the most.
//!
//! The calling convention is the one `codegen.rs` uses, so functions from
//! either backend could call each other: the first six argument words in
//! %rdi, %rsi, %rdx, %rcx, %r8, %r9, the rest on the stack; a struct
//! argument passed as the address of a copy; a struct result written
//! through a hidden pointer in %rdi (which shifts every argument one word
//! later) and returned in %rax.
//!
//! Blocks are laid out in reverse postorder, the order the CFG passes
//! number them in and the register allocator numbers instructions in. A
//! jump to the block laid out next is left out, and a branch whose `then`
//! or `else` block comes next jumps only to the other one, on the inverted
//! condition for `else`.
//!
//! The output then goes through the peephole pass.

use crate::asm::{Cond, Gap, Inst, Line, Operand as Asm, Reg};
use crate::ast::UnaryOp;
use crate::codegen::{Options, Panic, Routine};
use crate::peephole;
use crate::regalloc::{self, Allocation, Location, Pool};
use crate::tac::{
    self, BinOp, BlockId, Callee, CmpOp, Function, Inst as Tac, Operand, Param, Slot, Terminator,
    VReg,
};

/// System V integer argument registers, in order.
const ARG_REGISTERS: [Reg; 6] = [Reg::Rdi, Reg::Rsi, Reg::Rdx, Reg::Rcx, Reg::R8, Reg::R9];

/// What `--debug-checks` fills dead frames with.
const POISON: u64 = 0xDEAD_BEEF_DEAD_BEEF;

/// Where everything lives in a function's frame, from the top:
///
/// - The callee-saved registers the function uses, pushed right after
///   %rbp: the first at -8(%rbp), the next at -16(%rbp), and so on.
/// - The spill slots, 8 bytes each.
/// - The struct slots.
/// - The outgoing-argument area, at 0(%rsp).
///
/// The total is rounded up to a multiple of 16, so that %rsp stays
/// aligned whether an odd or even number of registers is saved.
struct Frame {
    /// The callee-saved registers saved, in push order.
    saved: Vec<Reg>,
    /// `spills[i]` is the %rbp offset of spill slot i.
    spills: Vec<i64>,
    /// `slots[i]` is the %rbp offset of the start of slot i.
    slots: Vec<i64>,
    /// The size of the frame, a multiple of 16.
    size: usize,
    /// Lines describing the layout, for the comment above the function.
    description: Vec<String>,
}

impl Frame {
    fn new(function: &Function, allocation: &Allocation) -> Frame {
        let mut used = 0;
        let mut description = Vec::new();
        let saved = allocation.callee_saved_used.clone();
        for register in &saved {
            used += 8;
            description.push(format!("{:<5} saved {}", -(used as i64), register.name()));
        }

        // The vregs in each spill slot and in each register, by name.
        let mut spilled: Vec<Vec<String>> = vec![Vec::new(); allocation.spill_slots];
        let mut in_registers: Vec<(Reg, Vec<String>)> = Vec::new();
        for (index, location) in allocation.locations.iter().enumerate() {
            let name = function.vregs[index].clone();
            match location {
                Some(Location::Spill(slot)) => spilled[*slot].push(name),
                Some(Location::Reg(reg)) => {
                    let mut found = false;
                    for (other, names) in &mut in_registers {
                        if other == reg {
                            names.push(name.clone());
                            found = true;
                        }
                    }
                    if !found {
                        in_registers.push((*reg, vec![name]));
                    }
                }
                None => {}
            }
        }

        let mut spills = Vec::new();
        for names in &spilled {
            used += 8;
            spills.push(-(used as i64));
            description.push(format!("{:<5} {}", -(used as i64), names.join(", ")));
        }
        let mut slots = Vec::new();
        for slot in &function.slots {
            used += slot.size;
            slots.push(-(used as i64));
            description.push(format!(
                "{:<5} slot {}: {} bytes",
                -(used as i64),
                slot.name,
                slot.size
            ));
        }
        // The outgoing-argument area sits at the bottom, at 0(%rsp) up.
        let outgoing = 8 * max_stack_args(function);
        if outgoing > 0 {
            description.push(format!("0(%rsp) outgoing arguments: {outgoing} bytes"));
        }
        for (reg, names) in &in_registers {
            description.push(format!("{:<5} {}", reg.name(), names.join(", ")));
        }
        let size = round_up_to_16(used + outgoing);
        Frame {
            saved,
            spills,
            slots,
            size,
            description,
        }
    }
}

/// The most argument words any call in `function` passes on the stack.
fn max_stack_args(function: &Function) -> usize {
    let mut most = 0;
    for block in &function.blocks {
        for inst in &block.insts {
            if let Tac::Call { args, sret, .. } = inst {
                let words = args.len() + usize::from(sret.is_some());
                most = most.max(words.saturating_sub(ARG_REGISTERS.len()));
            }
        }
    }
    most
}

struct Backend<'f> {
    function: &'f Function,
    allocation: Allocation,
    frame: Frame,
    options: Options,
    lines: Vec<Line>,
    used_panics: &'f mut Vec<Panic>,
    used_routines: &'f mut Vec<Routine>,
}

/// Generates one function. `heading` goes in the comment above it, and
/// every panic the function can raise is added to `used_panics`, and
/// every runtime routine it calls to `used_routines`.
pub fn function(
    function: &Function,
    heading: String,
    options: Options,
    used_panics: &mut Vec<Panic>,
    used_routines: &mut Vec<Routine>,
) -> Vec<Line> {
    let allocation = if options.no_regalloc {
        Allocation::naive(function)
    } else {
        regalloc::allocate(function, &Pool::full())
    };
    let frame = Frame::new(function, &allocation);
    let mut backend = Backend {
        function,
        allocation,
        frame,
        options,
        lines: Vec::new(),
        used_panics,
        used_routines,
    };
    backend.emit(Inst::Heading(heading));
    backend.prologue();
    // Reverse postorder starts at the entry, so the prologue falls into
    // it. Blocks the entry can't reach are left out.
    let order = regalloc::layout(function);
    for (position, id) in order.iter().enumerate() {
        let next = order.get(position + 1).copied();
        backend.block(*id, next);
    }
    backend.emit(Inst::Blank);
    peephole::optimize(&mut backend.lines);
    backend.lines
}

fn reg(reg: Reg) -> Asm {
    Asm::Reg(reg)
}

fn imm(value: i64) -> Asm {
    Asm::Imm(value)
}

fn rbp(offset: i64) -> Asm {
    Asm::mem(Reg::Rbp, offset)
}

impl Backend<'_> {
    fn emit(&mut self, inst: Inst) {
        self.lines.push(Line::new(inst));
    }

    fn emit_with(&mut self, inst: Inst, comment: impl Into<String>) {
        self.lines.push(Line {
            inst,
            comment: Some((comment.into(), Gap::Column)),
        });
    }

    fn label(&self, id: BlockId) -> String {
        format!(".L.{}.bb{}", self.function.name, id.0)
    }

    fn slot_offset(&self, slot: Slot) -> i64 {
        self.frame.slots[slot.0 as usize]
    }

    // ---- Operands ------------------------------------------------------

    /// The register `vreg` lives in, if it isn't spilled.
    fn reg_of(&self, vreg: VReg) -> Option<Reg> {
        match self.allocation.location(vreg) {
            Location::Reg(reg) => Some(reg),
            Location::Spill(_) => None,
        }
    }

    /// The frame slot of a spilled vreg.
    fn spill_home(&self, vreg: VReg) -> Asm {
        match self.allocation.location(vreg) {
            Location::Spill(slot) => rbp(self.frame.spills[slot]),
            Location::Reg(reg) => unreachable!("{:?} is in {reg:?}", vreg),
        }
    }

    /// Is `operand` a vreg that lives in `target`?
    fn is_in(&self, operand: Operand, target: Reg) -> bool {
        match operand {
            Operand::VReg(vreg) => self.reg_of(vreg) == Some(target),
            Operand::Imm(_) => false,
        }
    }

    /// Puts the value of `operand` in `target`.
    fn load_into(&mut self, operand: Operand, target: Reg) {
        match operand {
            Operand::VReg(vreg) => match self.reg_of(vreg) {
                // The peephole pass drops it if `reg` is `target`.
                Some(reg) => self.emit(Inst::Mov(Asm::Reg(reg), Asm::Reg(target))),
                None => {
                    let home = self.spill_home(vreg);
                    self.emit(Inst::Mov(home, Asm::Reg(target)));
                }
            },
            Operand::Imm(value) if fits_in_32_bits(value) => {
                self.emit(Inst::Mov(imm(value), reg(target)));
            }
            Operand::Imm(value) => self.emit(Inst::Movabs(imm(value), target)),
        }
    }

    /// `operand` as an instruction operand: its register, or an immediate
    /// that fits in 32 bits, used in place. A spilled vreg or a 64-bit
    /// immediate is loaded into `scratch` first.
    fn operand(&mut self, operand: Operand, scratch: Reg) -> Asm {
        match operand {
            Operand::VReg(vreg) => {
                if let Some(reg) = self.reg_of(vreg) {
                    return Asm::Reg(reg);
                }
            }
            Operand::Imm(value) => {
                if fits_in_32_bits(value) {
                    return imm(value);
                }
            }
        }
        self.load_into(operand, scratch);
        Asm::Reg(scratch)
    }

    /// `operand` in a register: its own, or `scratch` after loading it.
    fn operand_reg(&mut self, operand: Operand, scratch: Reg) -> Reg {
        if let Operand::VReg(vreg) = operand {
            if let Some(reg) = self.reg_of(vreg) {
                return reg;
            }
        }
        self.load_into(operand, scratch);
        scratch
    }

    /// The register to compute `dst` in: its own, or `scratch` if it is
    /// spilled.
    fn result_reg(&self, dst: VReg, scratch: Reg) -> Reg {
        self.reg_of(dst).unwrap_or(scratch)
    }

    /// Moves a result computed in `source` to `dst`, if it isn't there.
    fn finish(&mut self, dst: VReg, source: Reg) {
        match self.reg_of(dst) {
            Some(reg) => {
                if reg != source {
                    self.emit(Inst::Mov(Asm::Reg(source), Asm::Reg(reg)));
                }
            }
            None => {
                let home = self.spill_home(dst);
                self.emit(Inst::Mov(Asm::Reg(source), home));
            }
        }
    }

    // ---- Prologue -----------------------------------------------------

    /// Copies `size` bytes, a word at a time through %r11.
    fn copy_words(&mut self, size: usize, from: Reg, from_offset: i64, to: Reg, to_offset: i64) {
        let mut offset = 0;
        while offset < size as i64 {
            self.emit(Inst::Mov(
                Asm::mem(from, from_offset + offset),
                reg(Reg::R11),
            ));
            self.emit(Inst::Mov(reg(Reg::R11), Asm::mem(to, to_offset + offset)));
            offset += 8;
        }
    }

    fn prologue(&mut self) {
        let name = self.function.name.clone();
        self.emit(Inst::Directive(format!(".globl _fe_{name}")));
        self.emit(Inst::Label(format!("_fe_{name}")));
        let size = self.frame.size;
        self.emit(Inst::Comment(format!("frame: {size} bytes")));
        let description = self.frame.description.clone();
        for line in description {
            self.emit(Inst::Comment(format!("  {line}")));
        }
        self.emit(Inst::Push(reg(Reg::Rbp)));
        self.emit(Inst::Mov(reg(Reg::Rsp), reg(Reg::Rbp)));
        // Save the callee-saved registers this function uses, then make
        // room for the rest of the frame.
        let saved = self.frame.saved.clone();
        for register in &saved {
            self.emit(Inst::Push(reg(*register)));
        }
        let rest = size - 8 * saved.len();
        if rest > 0 {
            self.emit(Inst::Sub(imm(rest as i64), reg(Reg::Rsp)));
        }
        if self.options.debug_checks {
            self.emit(Inst::Test(imm(15), reg(Reg::Rsp)));
            self.jump_to_panic(Some(Cond::Nz), Panic::MisalignedStack);
        }

        // Move the parameters to their locations. None of those is an
        // argument register (the allocator never hands those out), so no
        // move can overwrite an argument still to be read, and the moves
        // can go in any order.
        //
        // The hidden return pointer is argument word 0.
        let mut hidden = 0;
        if let Some(sret) = self.function.sret {
            self.move_incoming(reg(Reg::Rdi), sret, "hidden return pointer".to_string());
            hidden = 1;
        }
        let params = self.function.params.clone();
        for (param_index, param) in params.iter().enumerate() {
            let index = param_index + hidden;
            let incoming = if index < ARG_REGISTERS.len() {
                reg(ARG_REGISTERS[index])
            } else {
                rbp(16 + 8 * (index - ARG_REGISTERS.len()) as i64)
            };
            match *param {
                Param::Scalar(vreg) => {
                    let what = format!("parameter {}", self.function.vreg_name(vreg));
                    self.move_incoming(incoming, vreg, what);
                }
                Param::Struct(slot) => {
                    // Copy the caller's copy into our own slot, through
                    // %rax and %r11, which hold no arguments.
                    let info = &self.function.slots[slot.0 as usize];
                    let (name, size) = (info.name.clone(), info.size);
                    self.emit_with(
                        Inst::Mov(incoming, reg(Reg::Rax)),
                        format!("address of parameter {name}"),
                    );
                    let offset = self.slot_offset(slot);
                    self.copy_words(size, Reg::Rax, 0, Reg::Rbp, offset);
                }
                Param::ZeroSized => {}
            }
        }
    }

    /// Moves an incoming argument word (a register, or a slot of the
    /// caller's frame) to `vreg`'s location.
    fn move_incoming(&mut self, incoming: Asm, vreg: VReg, what: String) {
        match self.reg_of(vreg) {
            Some(target) => self.emit_with(Inst::Mov(incoming, reg(target)), what),
            None => {
                let home = self.spill_home(vreg);
                if let Asm::Reg(_) = incoming {
                    self.emit_with(Inst::Mov(incoming, home), what);
                } else {
                    // Memory to memory goes through %rax.
                    self.emit_with(Inst::Mov(incoming, reg(Reg::Rax)), what);
                    self.emit(Inst::Mov(reg(Reg::Rax), home));
                }
            }
        }
    }

    // ---- Blocks and instructions --------------------------------------

    /// Emits block `id`; `next` is the block laid out after it.
    fn block(&mut self, id: BlockId, next: Option<BlockId>) {
        let label = self.label(id);
        self.emit(Inst::Label(label));
        let function = self.function;
        let block = function.block(id);
        for inst in &block.insts {
            self.emit(Inst::Comment(tac::print_inst(function, inst)));
            self.inst(inst);
        }
        let term = function.term(id);
        self.emit(Inst::Comment(tac::print_term(function, term)));
        self.terminator(term, next);
    }

    fn inst(&mut self, inst: &Tac) {
        match inst {
            Tac::Copy { dst, src } => match self.reg_of(*dst) {
                Some(target) => self.load_into(*src, target),
                None => {
                    let value = self.operand(*src, Reg::Rax);
                    let home = self.spill_home(*dst);
                    self.emit(Inst::Mov(value, home));
                }
            },
            Tac::BinOp { dst, op, a, b, .. } => self.binary(*dst, *op, *a, *b),
            Tac::Unary { dst, op, a } => {
                let target = self.result_reg(*dst, Reg::Rax);
                self.load_into(*a, target);
                match op {
                    UnaryOp::Neg => self.emit(Inst::Neg(reg(target))),
                    UnaryOp::Not => self.emit(Inst::Xor(imm(1), reg(target))),
                }
                self.finish(*dst, target);
            }
            Tac::Load { dst, addr, offset } => {
                let base = self.operand_reg(Operand::VReg(*addr), Reg::Rax);
                let target = self.result_reg(*dst, Reg::Rax);
                self.emit(Inst::Mov(Asm::mem(base, *offset), reg(target)));
                self.finish(*dst, target);
            }
            Tac::Store { addr, offset, src } => {
                let base = self.operand_reg(Operand::VReg(*addr), Reg::Rax);
                let value = self.operand(*src, Reg::Rcx);
                self.emit(Inst::Mov(value, Asm::mem(base, *offset)));
            }
            Tac::SlotAddr { dst, slot } => {
                let offset = self.slot_offset(*slot);
                let target = self.result_reg(*dst, Reg::Rax);
                self.emit(Inst::Lea(rbp(offset), target));
                self.finish(*dst, target);
            }
            Tac::CopyBytes { dst, src, size } => {
                let to = self.operand_reg(Operand::VReg(*dst), Reg::Rax);
                let from = self.operand_reg(Operand::VReg(*src), Reg::Rcx);
                self.copy_words(*size, from, 0, to, 0);
            }
            Tac::Call {
                dst,
                callee,
                args,
                sret,
            } => self.call(*dst, callee, args, *sret),
            Tac::Panic { panic, .. } => self.jump_to_panic(None, *panic),
        }
    }

    fn binary(&mut self, dst: VReg, op: BinOp, a: Operand, b: Operand) {
        match op {
            BinOp::Add | BinOp::Sub | BinOp::Mul => {
                // Compute in dst's register, unless b lives there: then
                // loading a into it would destroy b. %rax then.
                let target = match self.reg_of(dst) {
                    Some(own) if !self.is_in(b, own) => own,
                    _ => Reg::Rax,
                };
                self.load_into(a, target);
                let b = self.operand(b, Reg::Rcx);
                match op {
                    BinOp::Add => self.emit(Inst::Add(b, reg(target))),
                    BinOp::Sub => self.emit(Inst::Sub(b, reg(target))),
                    _ => self.emit(Inst::Imul(b, reg(target))),
                }
                self.finish(dst, target);
            }
            BinOp::Div | BinOp::Rem => {
                // The checks are branches before this: the divisor is
                // neither 0 nor -1 with a dividend of i64::MIN. `idivq`
                // divides %rdx:%rax, which no vreg lives in, by a register.
                self.load_into(a, Reg::Rax);
                let divisor = self.operand_reg(b, Reg::Rcx);
                self.emit(Inst::Cqo);
                self.emit(Inst::Idiv(reg(divisor)));
                let result = if op == BinOp::Rem { Reg::Rdx } else { Reg::Rax };
                self.finish(dst, result);
            }
            BinOp::Cmp(cmp) => {
                self.compare(a, b);
                self.emit(Inst::Setcc(condition(cmp), Reg::Al));
                let target = self.result_reg(dst, Reg::Rax);
                self.emit(Inst::Movzb(Reg::Al, target));
                self.finish(dst, target);
            }
        }
    }

    /// `cmpq b, a`: sets the flags for `a op b`.
    fn compare(&mut self, a: Operand, b: Operand) {
        let a = self.operand_reg(a, Reg::Rax);
        let b = self.operand(b, Reg::Rcx);
        self.emit(Inst::Cmp(b, reg(a)));
    }

    fn call(&mut self, dst: Option<VReg>, callee: &Callee, args: &[Operand], sret: Option<VReg>) {
        // Argument words: the hidden return pointer, if any, then the
        // arguments.
        let mut words = Vec::new();
        if let Some(sret) = sret {
            words.push(Operand::VReg(sret));
        }
        words.extend_from_slice(args);

        // Words past the sixth go to the outgoing area, the 7th at 0(%rsp).
        let mut index = ARG_REGISTERS.len();
        while index < words.len() {
            let value = self.operand(words[index], Reg::Rax);
            let offset = 8 * (index - ARG_REGISTERS.len()) as i64;
            self.emit(Inst::Mov(value, Asm::mem(Reg::Rsp, offset)));
            index += 1;
        }
        // Then the register words. No vreg lives in an argument register,
        // so loading one can't overwrite another still to be read: the
        // order doesn't matter.
        let in_registers = words.len().min(ARG_REGISTERS.len());
        for index in 0..in_registers {
            self.load_into(words[index], ARG_REGISTERS[index]);
        }
        if let Callee::Runtime(routine) = callee {
            if !self.used_routines.contains(routine) {
                self.used_routines.push(*routine);
            }
        }
        self.emit(Inst::Call(callee.symbol()));
        if let Some(dst) = dst {
            self.finish(dst, Reg::Rax);
        }
    }

    /// Jumps to the stub of `panic`, if `cond` holds or always.
    fn jump_to_panic(&mut self, cond: Option<Cond>, panic: Panic) {
        if !self.used_panics.contains(&panic) {
            self.used_panics.push(panic);
        }
        let label = format!(".L.panic.{}", panic.name());
        match cond {
            Some(cond) => self.emit(Inst::Jcc(cond, label)),
            None => self.emit(Inst::Jmp(label)),
        }
    }

    fn terminator(&mut self, term: &Terminator, next: Option<BlockId>) {
        match term {
            Terminator::Jump(target) => {
                // Falls through to the next block.
                if next != Some(*target) {
                    let label = self.label(*target);
                    self.emit(Inst::Jmp(label));
                }
            }
            Terminator::Branch {
                op,
                a,
                b,
                then_bb,
                else_bb,
            } => {
                self.compare(*a, *b);
                let cond = condition(*op);
                let then_label = self.label(*then_bb);
                let else_label = self.label(*else_bb);
                if next == Some(*then_bb) {
                    // Fall through to `then`; jump to `else` when the
                    // condition fails.
                    self.emit(Inst::Jcc(cond.invert(), else_label));
                } else if next == Some(*else_bb) {
                    self.emit(Inst::Jcc(cond, then_label));
                } else {
                    self.emit(Inst::Jcc(cond, then_label));
                    self.emit(Inst::Jmp(else_label));
                }
            }
            Terminator::Return(value) => {
                if let Some(value) = value {
                    self.load_into(*value, Reg::Rax);
                }
                self.epilogue();
            }
            // Nothing jumps here, and the block before ended with a jump
            // or a return, so control can't fall in either.
            Terminator::Unreachable => {}
        }
    }

    fn epilogue(&mut self) {
        if self.options.debug_checks {
            self.poison_frame();
        }
        // Restore the saved registers, last pushed first.
        let saved = self.frame.saved.clone();
        let mut index = saved.len();
        while index > 0 {
            index -= 1;
            let offset = -8 * (index as i64 + 1);
            self.emit(Inst::Mov(rbp(offset), reg(saved[index])));
        }
        self.emit(Inst::Mov(reg(Reg::Rbp), reg(Reg::Rsp)));
        self.emit(Inst::Pop(reg(Reg::Rbp)));
        self.emit(Inst::Ret);
    }

    /// Overwrites the frame with garbage, through %r11 so that the return
    /// value in %rax survives (see `Options::debug_checks`). The saved
    /// registers at the top are spared: they are still to be restored.
    fn poison_frame(&mut self) {
        let size = self.frame.size;
        let saved = 8 * self.frame.saved.len();
        if size == saved {
            return;
        }
        self.emit(Inst::Comment(format!(
            "poison the frame: {} bytes",
            size - saved
        )));
        self.emit(Inst::Movabs(Asm::Hex(POISON), Reg::R11));
        let mut offset = saved + 8;
        while offset <= size {
            self.emit(Inst::Mov(reg(Reg::R11), rbp(-(offset as i64))));
            offset += 8;
        }
    }
}

/// The condition under which `op` holds after `cmpq b, a`.
fn condition(op: CmpOp) -> Cond {
    match op {
        CmpOp::Eq => Cond::E,
        CmpOp::Ne => Cond::Ne,
        CmpOp::Lt => Cond::L,
        CmpOp::Le => Cond::Le,
        CmpOp::Gt => Cond::G,
        CmpOp::Ge => Cond::Ge,
    }
}

fn fits_in_32_bits(value: i64) -> bool {
    value >= i32::MIN as i64 && value <= i32::MAX as i64
}

fn round_up_to_16(bytes: usize) -> usize {
    bytes.next_multiple_of(16)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codegen;
    use crate::lexer::tokenize;
    use crate::lower::lower_program;
    use crate::parser::parse_program;
    use crate::typeck::check_program;

    /// TAC for `source`, after every -O2 pass.
    fn tac(source: &str) -> Vec<Function> {
        let tokens = tokenize(source).unwrap();
        let hir = check_program(&parse_program(&tokens).unwrap()).unwrap();
        let mut functions = lower_program(&hir);
        for function in &mut functions {
            crate::cfg::optimize(function);
            crate::simplify::optimize(function);
        }
        functions
    }

    const NAIVE: Options = Options {
        debug_checks: false,
        opt_level: 2,
        no_regalloc: true,
    };

    const ALLOCATED: Options = Options {
        debug_checks: false,
        opt_level: 2,
        no_regalloc: false,
    };

    /// The whole program at `-O2`, with `options`.
    fn asm(source: &str, options: Options) -> String {
        let tokens = tokenize(source).unwrap();
        let hir = check_program(&parse_program(&tokens).unwrap()).unwrap();
        let mut functions = lower_program(&hir);
        for function in &mut functions {
            crate::cfg::optimize(function);
            crate::simplify::optimize(function);
        }
        codegen::generate_from_tac(&hir, source, options, &functions).unwrap()
    }

    /// The instruction lines of `_fe_<name>`, without comments.
    fn body_of(out: &str, name: &str) -> Vec<String> {
        let mut lines = Vec::new();
        let mut inside = false;
        for line in out.lines() {
            if line == format!("_fe_{name}:") {
                inside = true;
                continue;
            }
            if !inside {
                continue;
            }
            if line.is_empty() {
                break;
            }
            let text = match line.find('#') {
                Some(start) => &line[..start],
                None => line,
            };
            if !text.trim().is_empty() {
                lines.push(text.trim().to_string());
            }
        }
        lines
    }

    fn has(body: &[String], line: &str) -> bool {
        body.contains(&line.to_string())
    }

    const FIB: &str = "fn fib(n: i64) -> i64 { if n < 2 { n } else { fib(n - 1) + fib(n - 2) } }\n\
                       fn main() -> i64 { fib(10) }";

    #[test]
    fn every_spill_slot_and_struct_slot_has_its_own_region() {
        let functions = tac("struct P { x: i64, y: i64 }\n\
             fn f(a: i64, p: P) -> i64 { let q = P { x: a, y: p.x }; q.y + a }\n\
             fn main() {}");
        let function = &functions[0];
        let tiny = Pool {
            callee_saved: Vec::new(),
            caller_saved: vec![Reg::R10],
        };
        for allocation in [
            Allocation::naive(function),
            regalloc::allocate(function, &tiny),
        ] {
            let frame = Frame::new(function, &allocation);
            // [start, end) byte ranges below %rbp.
            let mut regions = Vec::new();
            for offset in &frame.spills {
                regions.push((*offset, *offset + 8));
            }
            for (index, offset) in frame.slots.iter().enumerate() {
                regions.push((*offset, *offset + function.slots[index].size as i64));
            }
            assert_eq!(regions.len(), allocation.spill_slots + function.slots.len());
            for (i, a) in regions.iter().enumerate() {
                assert!(a.1 <= 0, "{a:?} is above %rbp");
                assert!(-a.0 <= frame.size as i64, "{a:?} is outside the frame");
                for b in &regions[i + 1..] {
                    assert!(a.1 <= b.0 || b.1 <= a.0, "{a:?} and {b:?} overlap");
                }
            }
            assert_eq!(frame.size % 16, 0);
        }
        // Naively, every vreg has a slot of its own.
        assert_eq!(
            Allocation::naive(function).spill_slots,
            function.vregs.len()
        );
    }

    #[test]
    fn naive_code_goes_through_the_frame_without_pushes() {
        let body = body_of(&asm(FIB, NAIVE), "fib");
        let mut pushes = 0;
        for line in &body {
            if line.starts_with("pushq") || line.starts_with("popq") {
                pushes += 1;
            }
        }
        assert_eq!(pushes, 2, "only %rbp is pushed and popped: {body:#?}");
        assert!(has(&body, "movq %rdi, -8(%rbp)"), "{body:#?}");
        assert!(has(&body, "movq -8(%rbp), %rax"), "{body:#?}");
        assert!(has(&body, "cmpq $2, %rax"), "{body:#?}");
        assert!(has(&body, "call _fe_fib"), "{body:#?}");
    }

    #[test]
    fn stack_arguments_go_to_the_outgoing_area() {
        let source = "fn f(a: i64, b: i64, c: i64, d: i64, e: i64, g: i64, h: i64, i: i64) -> i64 { h - i }\n\
             fn main() -> i64 { f(1, 2, 3, 4, 5, 6, 7, 8) }";
        for options in [NAIVE, ALLOCATED] {
            let out = asm(source, options);
            let main = body_of(&out, "main");
            assert!(has(&main, "movq $7, 0(%rsp)"), "{main:#?}");
            assert!(has(&main, "movq $8, 8(%rsp)"), "{main:#?}");
            assert!(has(&main, "movq $6, %r9"), "{main:#?}");
            assert!(out.contains("0(%rsp) outgoing arguments: 16 bytes"));
        }
        let f = body_of(&asm(source, NAIVE), "f");
        assert!(has(&f, "movq 16(%rbp), %rax"), "{f:#?}");
        assert!(has(&f, "movq 24(%rbp), %rax"), "{f:#?}");
    }

    #[test]
    fn struct_results_go_through_the_hidden_pointer() {
        let source = "struct P { x: i64, y: i64 }\n\
                      fn f(a: i64) -> P { P { x: a, y: 2 } }\n\
                      fn main() -> i64 { f(1).y }";
        let out = asm(source, NAIVE);
        let f = body_of(&out, "f");
        // a is v0 at -8 and the hidden pointer v1 at -16; both arrive one
        // register later than they would without the pointer.
        assert!(has(&f, "movq %rdi, -16(%rbp)"), "{f:#?}");
        assert!(has(&f, "movq %rsi, -8(%rbp)"), "{f:#?}");
        let main = body_of(&out, "main");
        assert!(has(&main, "movq $1, %rsi"), "{main:#?}");
    }

    #[test]
    fn panics_jump_to_shared_stubs() {
        let out = asm(
            "fn main() -> i64 { let a = 7; let b = 0; a / b }",
            ALLOCATED,
        );
        // Folded to a constant division by zero, which is kept as a panic.
        assert!(out.contains("jmp .L.panic.divide_by_zero"));
        assert!(out.contains(".L.panic.divide_by_zero:"));
        assert!(out.contains(".L.msg.divide_by_zero:"));
    }

    #[test]
    fn debug_checks_test_alignment_and_poison_the_frame() {
        let options = Options {
            debug_checks: true,
            ..NAIVE
        };
        let out = asm("fn main() -> i64 { let a = 1; let b = 2; a + b }", options);
        let main = body_of(&out, "main");
        assert!(has(&main, "testq $15, %rsp"));
        assert!(has(&main, "jnz .L.panic.misaligned_stack"));
        assert!(has(&main, "movabsq $0xdeadbeefdeadbeef, %r11"));
        assert!(out.contains(".L.panic.misaligned_stack:"));
    }

    #[test]
    fn used_callee_saved_registers_are_saved_and_restored() {
        let options = Options {
            debug_checks: true,
            ..ALLOCATED
        };
        let body = body_of(&asm(FIB, options), "fib");
        // n, t1 and t3 cross calls: %rbx, %r12 and %r13. Three pushes after
        // %rbp's leave %rsp 8 bytes off alignment, so the frame adds 8.
        let prologue = [
            "pushq %rbp",
            "movq %rsp, %rbp",
            "pushq %rbx",
            "pushq %r12",
            "pushq %r13",
            "subq $8, %rsp",
            "testq $15, %rsp",
        ];
        assert_eq!(body[..prologue.len()], prologue, "{body:#?}");
        // Poisoning spares the saved registers; they are restored in
        // reverse.
        let epilogue = [
            "movabsq $0xdeadbeefdeadbeef, %r11",
            "movq %r11, -32(%rbp)",
            "movq -24(%rbp), %r13",
            "movq -16(%rbp), %r12",
            "movq -8(%rbp), %rbx",
            "movq %rbp, %rsp",
            "popq %rbp",
            "ret",
        ];
        assert_eq!(body[body.len() - epilogue.len()..], epilogue, "{body:#?}");
        // main uses only %r10: nothing to save.
        let main = body_of(&asm(FIB, options), "main");
        assert!(!has(&main, "pushq %rbx"), "{main:#?}");
    }

    #[test]
    fn branches_fall_through_to_the_next_block() {
        // fib: bb0 branches to bb1 (next: inverted jump to bb2), bb1 jumps
        // over bb2 to bb3, and bb2 falls into bb3.
        let body = body_of(&asm(FIB, ALLOCATED), "fib");
        assert!(has(&body, "jge .L.fib.bb2"), "{body:#?}");
        assert!(!has(&body, "jl .L.fib.bb1"), "{body:#?}");
        let mut jumps_to_bb3 = 0;
        for line in &body {
            if line == "jmp .L.fib.bb3" {
                jumps_to_bb3 += 1;
            }
        }
        assert_eq!(jumps_to_bb3, 1, "{body:#?}");

        // The `else` side next: in primes.rs, `branch t1 > n then bb11
        // else bb4` has its `then`, a join block, laid out further on, so
        // it jumps there on the condition itself and falls into bb4.
        let source = include_str!("../examples/primes.rs");
        let tac = tac(source);
        let numbered = regalloc::print_numbered(&tac[0], &regalloc::linearize(&tac[0]));
        assert!(
            numbered.contains("branch t1 > n then bb11 else bb4\n      bb4:"),
            "{numbered}"
        );
        let body = body_of(&asm(source, ALLOCATED), "count_primes");
        assert!(has(&body, "jg .L.count_primes.bb11"), "{body:#?}");
    }

    #[test]
    fn a_branch_to_neither_next_block_jumps_twice() {
        // bb0: jump bb1
        // bb1: branch a < 10 then bb0 else bb1
        // Both of bb1's successors lie behind it, so neither falls through.
        // (The loop never ends; the code is only generated, not run.)
        use crate::tac::Block;
        let block = |insts: Vec<Tac>, term| Block {
            insts,
            term: Some(term),
        };
        let a = Operand::VReg(VReg(0));
        let function = Function {
            name: "g".to_string(),
            params: vec![Param::Scalar(VReg(0))],
            sret: None,
            blocks: vec![
                block(vec![], Terminator::Jump(BlockId(1))),
                block(
                    vec![],
                    Terminator::Branch {
                        op: CmpOp::Lt,
                        a,
                        b: Operand::Imm(10),
                        then_bb: BlockId(0),
                        else_bb: BlockId(1),
                    },
                ),
            ],
            entry: BlockId(0),
            vregs: vec!["a".to_string()],
            slots: Vec::new(),
        };
        let mut panics = Vec::new();
        let lines = super::function(
            &function,
            "g".to_string(),
            ALLOCATED,
            &mut panics,
            &mut Vec::new(),
        );
        let out = crate::asm::emit(&lines);
        let body = body_of(&out, "g");
        let expected_end = ["jl .L.g.bb0", "jmp .L.g.bb1"];
        assert_eq!(body[body.len() - 2..], expected_end, "{body:#?}");
    }

    #[test]
    fn operands_in_registers_are_used_in_place() {
        let body = body_of(&asm(FIB, ALLOCATED), "fib");
        // t2 = n - 1 in %r10, passed straight to fib.
        assert!(has(&body, "subq $1, %r10"), "{body:#?}");
        assert!(has(&body, "movq %r10, %rdi"), "{body:#?}");
    }
}
