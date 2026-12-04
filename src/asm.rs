//! The instruction IR: the x86-64 instructions ferrite generates, as data
//! rather than text, so the optimizer can inspect and rewrite them. The
//! emitter at the bottom prints them in AT&T syntax.
//!
//! Only the instructions and operand shapes the code generator uses are
//! modelled. Every instruction works on 64-bit values (`movq`, `addq`...),
//! except `set<cc>`, which writes `%al`, `movzbq`, which widens it, and
//! `movb`, which stores one byte (the runtime's `print` uses it).

use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reg {
    Rax,
    Rbx,
    Rcx,
    Rdx,
    Rsi,
    Rdi,
    Rsp,
    Rbp,
    R8,
    R9,
    R10,
    R11,
    R12,
    R13,
    R14,
    R15,
    /// The low byte of %rax, written by `set<cc>`.
    Al,
    /// The low byte of %rdx.
    Dl,
}

impl Reg {
    pub fn name(self) -> &'static str {
        match self {
            Reg::Rax => "%rax",
            Reg::Rbx => "%rbx",
            Reg::Rcx => "%rcx",
            Reg::Rdx => "%rdx",
            Reg::Rsi => "%rsi",
            Reg::Rdi => "%rdi",
            Reg::Rsp => "%rsp",
            Reg::Rbp => "%rbp",
            Reg::R8 => "%r8",
            Reg::R9 => "%r9",
            Reg::R10 => "%r10",
            Reg::R11 => "%r11",
            Reg::R12 => "%r12",
            Reg::R13 => "%r13",
            Reg::R14 => "%r14",
            Reg::R15 => "%r15",
            Reg::Al => "%al",
            Reg::Dl => "%dl",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Operand {
    Reg(Reg),
    /// An immediate, written in decimal: `$-16`.
    Imm(i64),
    /// An immediate written in hex, for masks and markers: `$0xff`.
    Hex(u64),
    /// `disp(base)`. The displacement is always written, even when 0.
    Mem {
        base: Reg,
        disp: i64,
    },
    /// `label(%rip)`: the address of a label, relative to the instruction.
    RipLabel(String),
}

impl Operand {
    pub fn mem(base: Reg, disp: i64) -> Operand {
        Operand::Mem { base, disp }
    }

    /// Does this operand read or write `reg`, as itself or in an address?
    /// %al counts as part of %rax.
    pub fn uses(&self, reg: Reg) -> bool {
        match self {
            Operand::Reg(own) => same_register(*own, reg),
            Operand::Mem { base, .. } => same_register(*base, reg),
            Operand::Imm(_) | Operand::Hex(_) | Operand::RipLabel(_) => false,
        }
    }
}

/// Are `a` and `b` the same register, or parts of one?
fn same_register(a: Reg, b: Reg) -> bool {
    let widen = |reg: Reg| match reg {
        Reg::Al => Reg::Rax,
        Reg::Dl => Reg::Rdx,
        other => other,
    };
    widen(a) == widen(b)
}

impl fmt::Display for Operand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Operand::Reg(reg) => write!(f, "{}", reg.name()),
            Operand::Imm(value) => write!(f, "${value}"),
            Operand::Hex(value) => write!(f, "${value:#x}"),
            Operand::Mem { base, disp } => write!(f, "{disp}({})", base.name()),
            Operand::RipLabel(label) => write!(f, "{label}(%rip)"),
        }
    }
}

/// A condition for `j<cc>` and `set<cc>`, on the flags of a signed
/// comparison or a test. `Z`/`Nz` are the same conditions as `E`/`Ne`,
/// kept separate only because the output spells them differently where
/// they test for zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cond {
    E,
    Ne,
    Z,
    Nz,
    L,
    Le,
    G,
    Ge,
}

impl Cond {
    pub fn suffix(self) -> &'static str {
        match self {
            Cond::E => "e",
            Cond::Ne => "ne",
            Cond::Z => "z",
            Cond::Nz => "nz",
            Cond::L => "l",
            Cond::Le => "le",
            Cond::G => "g",
            Cond::Ge => "ge",
        }
    }

    /// The condition that holds exactly when this one doesn't.
    pub fn invert(self) -> Cond {
        match self {
            Cond::E => Cond::Ne,
            Cond::Ne => Cond::E,
            Cond::Z => Cond::Nz,
            Cond::Nz => Cond::Z,
            Cond::L => Cond::Ge,
            Cond::Le => Cond::G,
            Cond::G => Cond::Le,
            Cond::Ge => Cond::L,
        }
    }
}

/// One line of assembly. Operands are in AT&T order: source first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Inst {
    Mov(Operand, Operand),
    /// `movabsq`: `mov` with a full 64-bit immediate.
    Movabs(Operand, Reg),
    Lea(Operand, Reg),
    Push(Operand),
    Pop(Operand),
    Add(Operand, Operand),
    Sub(Operand, Operand),
    Imul(Operand, Operand),
    And(Operand, Operand),
    Xor(Operand, Operand),
    Neg(Operand),
    /// Sign-extends %rax into %rdx:%rax.
    Cqo,
    Idiv(Operand),
    /// Unsigned division of %rdx:%rax.
    Div(Operand),
    /// `movb`: stores the low byte of a register, or an immediate byte.
    Movb(Operand, Operand),
    Cmp(Operand, Operand),
    Test(Operand, Operand),
    Setcc(Cond, Reg),
    /// `movzbq`: zero-extends a byte register.
    Movzb(Reg, Reg),
    Jmp(String),
    Jcc(Cond, String),
    Call(String),
    Ret,
    Syscall,
    Label(String),
    /// A comment on a line of its own, indented like instructions.
    Comment(String),
    /// A comment at the start of a line, introducing a function or routine.
    Heading(String),
    /// An assembler directive such as `.globl _start`.
    Directive(String),
    /// An empty line.
    Blank,
}

impl Inst {
    /// The instruction's text, without indentation or comment.
    fn text(&self) -> String {
        match self {
            Inst::Mov(src, dst) => format!("movq {src}, {dst}"),
            Inst::Movabs(src, dst) => format!("movabsq {src}, {}", dst.name()),
            Inst::Lea(src, dst) => format!("leaq {src}, {}", dst.name()),
            Inst::Push(op) => format!("pushq {op}"),
            Inst::Pop(op) => format!("popq {op}"),
            Inst::Add(src, dst) => format!("addq {src}, {dst}"),
            Inst::Sub(src, dst) => format!("subq {src}, {dst}"),
            Inst::Imul(src, dst) => format!("imulq {src}, {dst}"),
            Inst::And(src, dst) => format!("andq {src}, {dst}"),
            Inst::Xor(src, dst) => format!("xorq {src}, {dst}"),
            Inst::Neg(op) => format!("negq {op}"),
            Inst::Cqo => "cqo".to_string(),
            Inst::Idiv(op) => format!("idivq {op}"),
            Inst::Div(op) => format!("divq {op}"),
            Inst::Movb(src, dst) => format!("movb {src}, {dst}"),
            Inst::Cmp(src, dst) => format!("cmpq {src}, {dst}"),
            Inst::Test(src, dst) => format!("testq {src}, {dst}"),
            Inst::Setcc(cond, reg) => format!("set{} {}", cond.suffix(), reg.name()),
            Inst::Movzb(src, dst) => format!("movzbq {}, {}", src.name(), dst.name()),
            Inst::Jmp(label) => format!("jmp {label}"),
            Inst::Jcc(cond, label) => format!("j{} {label}", cond.suffix()),
            Inst::Call(name) => format!("call {name}"),
            Inst::Ret => "ret".to_string(),
            Inst::Syscall => "syscall".to_string(),
            Inst::Label(label) => format!("{label}:"),
            Inst::Comment(text) => format!("# {text}"),
            Inst::Heading(text) => format!("# {text}"),
            Inst::Directive(text) => text.clone(),
            Inst::Blank => String::new(),
        }
    }
}

/// How far a trailing comment sits from its instruction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gap {
    /// Start the comment at the comment column, so comments line up.
    Column,
    /// Exactly this many spaces after the instruction. Kept for the few
    /// places whose layout predates the column.
    Spaces(usize),
}

/// A line of output: an instruction and an optional trailing comment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub inst: Inst,
    pub comment: Option<(String, Gap)>,
}

impl Line {
    pub fn new(inst: Inst) -> Line {
        Line {
            inst,
            comment: None,
        }
    }
}

/// Width of an instruction before its trailing comment, so that comments
/// start in the same column.
const COMMENT_COLUMN: usize = 27;

/// Prints lines as AT&T assembly.
pub fn emit(lines: &[Line]) -> String {
    let mut out = String::new();
    for line in lines {
        emit_line(&mut out, line);
    }
    out
}

fn emit_line(out: &mut String, line: &Line) {
    match &line.inst {
        Inst::Label(_) | Inst::Heading(_) | Inst::Blank => {}
        _ => out.push_str("    "),
    }
    let text = line.inst.text();
    match &line.comment {
        None => out.push_str(&text),
        Some((comment, Gap::Column)) => {
            // An instruction too long for the column still gets a space.
            if text.len() < COMMENT_COLUMN {
                out.push_str(&format!("{text:<COMMENT_COLUMN$}# {comment}"));
            } else {
                out.push_str(&format!("{text} # {comment}"));
            }
        }
        Some((comment, Gap::Spaces(spaces))) => {
            out.push_str(&text);
            out.push_str(&" ".repeat(*spaces));
            out.push_str(&format!("# {comment}"));
        }
    }
    out.push('\n');
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn operands_print_in_att_syntax() {
        assert_eq!(Operand::Reg(Reg::R11).to_string(), "%r11");
        assert_eq!(Operand::Imm(-16).to_string(), "$-16");
        assert_eq!(Operand::Hex(255).to_string(), "$0xff");
        assert_eq!(Operand::mem(Reg::Rbp, -8).to_string(), "-8(%rbp)");
        assert_eq!(Operand::mem(Reg::Rax, 0).to_string(), "0(%rax)");
        assert_eq!(Operand::RipLabel(".L.x".into()).to_string(), ".L.x(%rip)");
    }

    #[test]
    fn lines_are_indented_and_commented() {
        let lines = vec![
            Line::new(Inst::Heading("fn f() -> i64".into())),
            Line::new(Inst::Directive(".globl _fe_f".into())),
            Line::new(Inst::Label("_fe_f".into())),
            Line::new(Inst::Comment("1:1: f".into())),
            Line {
                inst: Inst::Mov(Operand::Reg(Reg::Rdi), Operand::mem(Reg::Rbp, -8)),
                comment: Some(("parameter n".into(), Gap::Column)),
            },
            Line {
                inst: Inst::Jcc(Cond::E, ".L.end.1".into()),
                comment: Some(("why".into(), Gap::Spaces(3))),
            },
            Line::new(Inst::Setcc(Cond::Le, Reg::Al)),
            Line::new(Inst::Blank),
        ];
        let expected = "\
# fn f() -> i64
    .globl _fe_f
_fe_f:
    # 1:1: f
    movq %rdi, -8(%rbp)        # parameter n
    je .L.end.1   # why
    setle %al

";
        assert_eq!(emit(&lines), expected);
    }

    #[test]
    fn conditions_invert() {
        let all = [
            Cond::E,
            Cond::Ne,
            Cond::Z,
            Cond::Nz,
            Cond::L,
            Cond::Le,
            Cond::G,
            Cond::Ge,
        ];
        for cond in all {
            assert_ne!(cond.invert(), cond);
            assert_eq!(cond.invert().invert(), cond);
        }
        assert_eq!(Cond::L.invert(), Cond::Ge);
        assert_eq!(Cond::Le.invert(), Cond::G);
    }
}
