//! The `-O2` backend: x86-64 assembly from TAC, done as naively as
//! possible.
//!
//! - Every vreg has its own 8-byte home in the frame, and every slot its
//!   own region. Nothing is shared, and nothing lives in a register across
//!   instructions.
//! - Each TAC instruction loads its operands from their homes into scratch
//!   registers (%rax, %rcx, %rdx, %r11), does its work, and stores the
//!   result back to the destination's home.
//! - The frame size is computed once, up front, and %rsp never moves after
//!   the prologue: there are no pushes. Arguments beyond the sixth are
//!   written to an outgoing-argument area at the bottom of the frame, big
//!   enough for the call that needs the most.
//!
//! The calling convention is the one `codegen.rs` uses, so functions from
//! either backend could call each other: the first six argument words in
//! %rdi, %rsi, %rdx, %rcx, %r8, %r9, the rest on the stack; a struct
//! argument passed as the address of a copy; a struct result written
//! through a hidden pointer in %rdi (which shifts every argument one word
//! later) and returned in %rax.
//!
//! The output then goes through the peephole pass, which mostly removes
//! reloads of a value just stored.
//!
//! Register allocation would be the next step: this backend is a baseline
//! that is correct and easy to check, not fast.

use crate::asm::{Cond, Gap, Inst, Line, Operand as Asm, Reg};
use crate::ast::UnaryOp;
use crate::codegen::{Options, Panic};
use crate::peephole;
use crate::tac::{
    self, BinOp, BlockId, CmpOp, Function, Inst as Tac, Operand, Param, Slot, Terminator, VReg,
};

/// System V integer argument registers, in order.
const ARG_REGISTERS: [Reg; 6] = [Reg::Rdi, Reg::Rsi, Reg::Rdx, Reg::Rcx, Reg::R8, Reg::R9];

/// What `--debug-checks` fills dead frames with.
const POISON: u64 = 0xDEAD_BEEF_DEAD_BEEF;

/// Where everything lives in a function's frame.
struct Frame {
    /// `vregs[i]` is the %rbp offset of vreg i.
    vregs: Vec<i64>,
    /// `slots[i]` is the %rbp offset of the start of slot i.
    slots: Vec<i64>,
    /// The size of the frame, a multiple of 16.
    size: usize,
    /// Lines describing the layout, for the comment above the function.
    description: Vec<String>,
}

impl Frame {
    fn new(function: &Function) -> Frame {
        let mut used = 0;
        let mut description = Vec::new();
        let mut vregs = Vec::new();
        for name in &function.vregs {
            used += 8;
            vregs.push(-(used as i64));
            description.push(format!("{:<5} {name}", -(used as i64)));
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
        let size = round_up_to_16(used + outgoing);
        Frame {
            vregs,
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
    frame: Frame,
    options: Options,
    lines: Vec<Line>,
    used_panics: &'f mut Vec<Panic>,
}

/// Generates one function. `heading` goes in the comment above it, and
/// every panic the function can raise is added to `used_panics`.
pub fn function(
    function: &Function,
    heading: String,
    options: Options,
    used_panics: &mut Vec<Panic>,
) -> Vec<Line> {
    let mut backend = Backend {
        function,
        frame: Frame::new(function),
        options,
        lines: Vec::new(),
        used_panics,
    };
    backend.emit(Inst::Heading(heading));
    backend.prologue();
    let mut first = true;
    for index in 0..function.blocks.len() {
        let id = BlockId(index as u32);
        // The entry is normally bb0 (the CFG passes number blocks in
        // reverse postorder), but don't rely on it.
        if first && id != function.entry {
            backend.emit(Inst::Jmp(backend.label(function.entry)));
        }
        first = false;
        backend.block(id);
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

    fn home(&self, vreg: VReg) -> Asm {
        rbp(self.frame.vregs[vreg.0 as usize])
    }

    fn slot_offset(&self, slot: Slot) -> i64 {
        self.frame.slots[slot.0 as usize]
    }

    /// Loads an operand into a scratch register.
    fn load(&mut self, operand: Operand, target: Reg) {
        match operand {
            Operand::VReg(vreg) => {
                let home = self.home(vreg);
                self.emit(Inst::Mov(home, reg(target)));
            }
            Operand::Imm(value) if fits_in_32_bits(value) => {
                self.emit(Inst::Mov(imm(value), reg(target)));
            }
            Operand::Imm(value) => self.emit(Inst::Movabs(imm(value), target)),
        }
    }

    /// Stores a scratch register to a vreg's home.
    fn store(&mut self, source: Reg, vreg: VReg) {
        let home = self.home(vreg);
        self.emit(Inst::Mov(reg(source), home));
    }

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
        if size > 0 {
            self.emit(Inst::Sub(imm(size as i64), reg(Reg::Rsp)));
        }
        if self.options.debug_checks {
            self.emit(Inst::Test(imm(15), reg(Reg::Rsp)));
            self.jump_to_panic(Some(Cond::Nz), Panic::MisalignedStack);
        }

        // The hidden return pointer is argument word 0.
        let mut hidden = 0;
        if let Some(sret) = self.function.sret {
            let home = self.home(sret);
            self.emit_with(Inst::Mov(reg(Reg::Rdi), home), "hidden return pointer");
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
                    let name = self.function.vreg_name(vreg).to_string();
                    let home = self.home(vreg);
                    if index < ARG_REGISTERS.len() {
                        self.emit_with(Inst::Mov(incoming, home), format!("parameter {name}"));
                    } else {
                        self.emit_with(
                            Inst::Mov(incoming, reg(Reg::Rax)),
                            format!("parameter {name}"),
                        );
                        self.emit(Inst::Mov(reg(Reg::Rax), home));
                    }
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

    fn block(&mut self, id: BlockId) {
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
        self.terminator(term);
    }

    fn inst(&mut self, inst: &Tac) {
        match inst {
            Tac::Copy { dst, src } => {
                self.load(*src, Reg::Rax);
                self.store(Reg::Rax, *dst);
            }
            Tac::BinOp { dst, op, a, b, .. } => {
                self.load(*a, Reg::Rax);
                self.load(*b, Reg::Rcx);
                match op {
                    BinOp::Add => self.emit(Inst::Add(reg(Reg::Rcx), reg(Reg::Rax))),
                    BinOp::Sub => self.emit(Inst::Sub(reg(Reg::Rcx), reg(Reg::Rax))),
                    BinOp::Mul => self.emit(Inst::Imul(reg(Reg::Rcx), reg(Reg::Rax))),
                    BinOp::Div | BinOp::Rem => {
                        // The checks are branches before this: the divisor
                        // is neither 0 nor -1 with a dividend of i64::MIN.
                        self.emit(Inst::Cqo);
                        self.emit(Inst::Idiv(reg(Reg::Rcx)));
                        if *op == BinOp::Rem {
                            self.emit(Inst::Mov(reg(Reg::Rdx), reg(Reg::Rax)));
                        }
                    }
                    BinOp::Cmp(cmp) => {
                        self.emit(Inst::Cmp(reg(Reg::Rcx), reg(Reg::Rax)));
                        self.emit(Inst::Setcc(condition(*cmp), Reg::Al));
                        self.emit(Inst::Movzb(Reg::Al, Reg::Rax));
                    }
                }
                self.store(Reg::Rax, *dst);
            }
            Tac::Unary { dst, op, a } => {
                self.load(*a, Reg::Rax);
                match op {
                    UnaryOp::Neg => self.emit(Inst::Neg(reg(Reg::Rax))),
                    UnaryOp::Not => self.emit(Inst::Xor(imm(1), reg(Reg::Rax))),
                }
                self.store(Reg::Rax, *dst);
            }
            Tac::Load { dst, addr, offset } => {
                self.load(Operand::VReg(*addr), Reg::Rax);
                self.emit(Inst::Mov(Asm::mem(Reg::Rax, *offset), reg(Reg::Rax)));
                self.store(Reg::Rax, *dst);
            }
            Tac::Store { addr, offset, src } => {
                self.load(Operand::VReg(*addr), Reg::Rax);
                self.load(*src, Reg::Rcx);
                self.emit(Inst::Mov(reg(Reg::Rcx), Asm::mem(Reg::Rax, *offset)));
            }
            Tac::SlotAddr { dst, slot } => {
                let offset = self.slot_offset(*slot);
                self.emit(Inst::Lea(rbp(offset), Reg::Rax));
                self.store(Reg::Rax, *dst);
            }
            Tac::CopyBytes { dst, src, size } => {
                self.load(Operand::VReg(*dst), Reg::Rax);
                self.load(Operand::VReg(*src), Reg::Rcx);
                self.copy_words(*size, Reg::Rcx, 0, Reg::Rax, 0);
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

    fn call(&mut self, dst: Option<VReg>, callee: &str, args: &[Operand], sret: Option<VReg>) {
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
            self.load(words[index], Reg::Rax);
            let offset = 8 * (index - ARG_REGISTERS.len()) as i64;
            self.emit(Inst::Mov(reg(Reg::Rax), Asm::mem(Reg::Rsp, offset)));
            index += 1;
        }
        // Then the register words, straight from their homes.
        let in_registers = words.len().min(ARG_REGISTERS.len());
        for index in 0..in_registers {
            self.load(words[index], ARG_REGISTERS[index]);
        }
        self.emit(Inst::Call(format!("_fe_{callee}")));
        if let Some(dst) = dst {
            self.store(Reg::Rax, dst);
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

    fn terminator(&mut self, term: &Terminator) {
        match term {
            Terminator::Jump(target) => {
                let label = self.label(*target);
                self.emit(Inst::Jmp(label));
            }
            Terminator::Branch {
                op,
                a,
                b,
                then_bb,
                else_bb,
            } => {
                self.load(*a, Reg::Rax);
                self.load(*b, Reg::Rcx);
                self.emit(Inst::Cmp(reg(Reg::Rcx), reg(Reg::Rax)));
                let then_label = self.label(*then_bb);
                let else_label = self.label(*else_bb);
                self.emit(Inst::Jcc(condition(*op), then_label));
                self.emit(Inst::Jmp(else_label));
            }
            Terminator::Return(value) => {
                if let Some(value) = value {
                    self.load(*value, Reg::Rax);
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
        self.emit(Inst::Mov(reg(Reg::Rbp), reg(Reg::Rsp)));
        self.emit(Inst::Pop(reg(Reg::Rbp)));
        self.emit(Inst::Ret);
    }

    /// Overwrites the frame with garbage, through %r11 so that the return
    /// value in %rax survives (see `Options::debug_checks`).
    fn poison_frame(&mut self) {
        let size = self.frame.size;
        if size == 0 {
            return;
        }
        self.emit(Inst::Comment(format!("poison the frame: {size} bytes")));
        self.emit(Inst::Movabs(Asm::Hex(POISON), Reg::R11));
        let mut offset = 8;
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
    (bytes + 15) / 16 * 16
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codegen;
    use crate::lexer::tokenize;
    use crate::lower::lower_program;
    use crate::parser::parse_program;
    use crate::typeck::check_program;

    /// TAC for `source`, after the CFG passes.
    fn tac(source: &str) -> Vec<Function> {
        let tokens = tokenize(source).unwrap();
        let hir = check_program(&parse_program(&tokens).unwrap()).unwrap();
        let mut functions = lower_program(&hir);
        for function in &mut functions {
            crate::cfg::optimize(function);
        }
        functions
    }

    /// The whole program at `-O2`.
    fn asm(source: &str, debug_checks: bool) -> String {
        let tokens = tokenize(source).unwrap();
        let hir = check_program(&parse_program(&tokens).unwrap()).unwrap();
        let mut functions = lower_program(&hir);
        for function in &mut functions {
            crate::cfg::optimize(function);
        }
        let options = Options {
            debug_checks,
            opt_level: 2,
        };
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

    #[test]
    fn every_vreg_and_slot_has_its_own_home() {
        let functions = tac("struct P { x: i64, y: i64 }\n\
             fn f(a: i64, p: P) -> i64 { let q = P { x: a, y: p.x }; q.y + a }\n\
             fn main() {}");
        let function = &functions[0];
        let frame = Frame::new(function);
        // [start, end) byte ranges below %rbp.
        let mut regions = Vec::new();
        for offset in &frame.vregs {
            regions.push((*offset, *offset + 8));
        }
        for (index, offset) in frame.slots.iter().enumerate() {
            regions.push((*offset, *offset + function.slots[index].size as i64));
        }
        assert_eq!(regions.len(), function.vregs.len() + function.slots.len());
        for (i, a) in regions.iter().enumerate() {
            assert!(a.1 <= 0, "{a:?} is above %rbp");
            assert!(-a.0 <= frame.size as i64, "{a:?} is outside the frame");
            for b in &regions[i + 1..] {
                assert!(a.1 <= b.0 || b.1 <= a.0, "{a:?} and {b:?} overlap");
            }
        }
        assert_eq!(frame.size % 16, 0);
    }

    #[test]
    fn instructions_go_through_scratch_registers_without_pushes() {
        let out = asm(
            "fn fib(n: i64) -> i64 { if n < 2 { n } else { fib(n - 1) + fib(n - 2) } }\n\
             fn main() -> i64 { fib(10) }",
            false,
        );
        let body = body_of(&out, "fib");
        let mut pushes = 0;
        for line in &body {
            if line.starts_with("pushq") || line.starts_with("popq") {
                pushes += 1;
            }
        }
        assert_eq!(pushes, 2, "only %rbp is pushed and popped: {body:#?}");
        assert!(body.contains(&"cmpq %rcx, %rax".to_string()));
        assert!(body.contains(&"jl .L.fib.bb1".to_string()));
        assert!(body.contains(&"call _fe_fib".to_string()));
        assert!(body.contains(&"subq $64, %rsp".to_string()));
    }

    #[test]
    fn stack_arguments_go_to_the_outgoing_area() {
        let out = asm(
            "fn f(a: i64, b: i64, c: i64, d: i64, e: i64, g: i64, h: i64, i: i64) -> i64 { h - i }\n\
             fn main() -> i64 { f(1, 2, 3, 4, 5, 6, 7, 8) }",
            false,
        );
        let main = body_of(&out, "main");
        assert!(main.contains(&"movq $7, %rax".to_string()));
        assert!(main.contains(&"movq %rax, 0(%rsp)".to_string()));
        assert!(main.contains(&"movq $8, %rax".to_string()));
        assert!(main.contains(&"movq %rax, 8(%rsp)".to_string()));
        assert!(main.contains(&"movq $6, %r9".to_string()));
        assert!(out.contains("0(%rsp) outgoing arguments: 16 bytes"));
        let f = body_of(&out, "f");
        assert!(f.contains(&"movq 16(%rbp), %rax".to_string()));
        assert!(f.contains(&"movq 24(%rbp), %rax".to_string()));
    }

    #[test]
    fn struct_results_go_through_the_hidden_pointer() {
        let out = asm(
            "struct P { x: i64, y: i64 }\n\
             fn f(a: i64) -> P { P { x: a, y: 2 } }\n\
             fn main() -> i64 { f(1).y }",
            false,
        );
        let f = body_of(&out, "f");
        // a is v0 at -8 and the hidden pointer v1 at -16; both arrive one
        // register later than they would without the pointer.
        assert!(f.contains(&"movq %rdi, -16(%rbp)".to_string()), "{f:#?}");
        assert!(f.contains(&"movq %rsi, -8(%rbp)".to_string()), "{f:#?}");
        let main = body_of(&out, "main");
        assert!(main.contains(&"movq $1, %rsi".to_string()), "{main:#?}");
    }

    #[test]
    fn panics_jump_to_shared_stubs() {
        let out = asm("fn main() -> i64 { let a = 7; let b = 0; a / b }", false);
        // Folded to a constant division by zero, which is kept as a panic.
        assert!(out.contains("jmp .L.panic.divide_by_zero"));
        assert!(out.contains(".L.panic.divide_by_zero:"));
        assert!(out.contains(".L.msg.divide_by_zero:"));
    }

    #[test]
    fn debug_checks_test_alignment_and_poison_the_frame() {
        let out = asm("fn main() -> i64 { let a = 1; let b = 2; a + b }", true);
        let main = body_of(&out, "main");
        assert!(main.contains(&"testq $15, %rsp".to_string()));
        assert!(main.contains(&"jnz .L.panic.misaligned_stack".to_string()));
        assert!(main.contains(&"movabsq $0xdeadbeefdeadbeef, %r11".to_string()));
        assert!(out.contains(".L.panic.misaligned_stack:"));
    }
}
