//! Code generator: HIR -> x86-64 assembly (AT&T syntax, System V ABI,
//! Linux), for a program linked without libc.
//!
//! This is a simple stack machine:
//!
//! - Every expression leaves its value in `%rax`. A `bool` is 0 or 1. A `()`
//!   leaves `%rax` unspecified. An expression of type `!` never falls through
//!   to the code after it.
//! - A struct-typed expression leaves the ADDRESS of the struct's bytes in
//!   `%rax`: a local's slot, a temp, or a field inside one of those. Whoever
//!   uses the value copies the bytes right away (into a local, a temp, a
//!   field or the caller's result), so the address is never kept while
//!   other code runs.
//! - Temporaries are pushed on the machine stack. `depth` counts the 8-byte
//!   pushes made since the prologue, so stack alignment is always known.
//! - Every local (parameters included) has its own slot in the frame, as
//!   big as its type: 8 bytes for `i64` and `bool`, the struct's size for a
//!   struct, nothing for `()`. Slots are never shared, even between locals
//!   whose scopes don't overlap.
//! - The frame also holds "temps": one per struct literal, per call that
//!   returns a struct, and per struct-typed call argument. They are assigned
//!   by a pre-pass over the function (see `FrameBuilder`).
//!
//! Frame layout of a function, addresses growing upwards:
//!
//! ```text
//!   24(%rbp)   8th argument          \  only for functions with more
//!   16(%rbp)   7th argument          /  than 6 parameters
//!    8(%rbp)   return address
//!    0(%rbp)   caller's %rbp
//!   -8(%rbp)   first local (the first parameter)
//!      ...     the other locals, then the temps (rounded up to 16 bytes)
//!              values pushed while evaluating expressions
//! ```
//!
//! Instructions are built as `asm::Inst`s, one `Vec` per function, and
//! printed by `asm::emit` at the end, so later passes can rewrite them.
//!
//! Symbols: a ferrite function `f` becomes `_fe_f`. Runtime routines
//! contain a `.`, which no identifier can, so they never clash with user
//! functions: `_fe.panic`. The program's entry point is `_start`.

use std::collections::HashMap;

use crate::asm::{self, Cond, Gap, Inst, Line, Operand, Reg};
use crate::ast::{BinaryOp, UnaryOp};
use crate::error::CompileError;
use crate::hir::StmtKind;
use crate::hir::{Block, ElseBranch, Expr, ExprKind, FnDef, FnId, LocalId, Program, Stmt};
use crate::layout::Layouts;
use crate::peephole;
use crate::span::{LineIndex, Span};
use crate::tac;
use crate::tac_codegen;
use crate::types::Ty;

/// Options that change the generated code.
#[derive(Debug, Clone, Copy, Default)]
pub struct Options {
    /// Extra runtime checks that make codegen bugs visible; the tests use
    /// them.
    ///
    /// - At the entry of every function, check that `%rsp` is 16-byte
    ///   aligned, and panic with "misaligned stack" otherwise. Nothing in
    ///   the generated code needs alignment (there is no libc and no SSE),
    ///   so this is the only way to see alignment bugs.
    /// - Just before every function's epilogue, overwrite its whole frame
    ///   with `0xDEADBEEFDEADBEEF`. Code that reads a dead frame (say, a
    ///   caller reading a struct through an address into its callee's
    ///   frame) then gets garbage instead of the value that happened to
    ///   still be there. (The registers a function saves in its frame are
    ///   spared, so that they can still be restored.)
    /// - Before `_start` calls main, put a distinct canary value in each
    ///   callee-saved register the allocator uses (%rbx, %r12-%r15), and
    ///   panic with "callee-saved register clobbered" if any differs once
    ///   main returns. A function that uses one without saving and
    ///   restoring it is then caught.
    pub debug_checks: bool,
    /// 0: plain stack-machine code. 1: also use immediate and memory
    /// operands, fuse compares into branches, and run the peephole pass.
    /// (Constant folding, the other part of `-O1`, runs on the HIR before
    /// code generation; see `fold.rs`.) 2: generate the bodies from TAC
    /// (see `generate_from_tac`); the other parts are as at 0.
    pub opt_level: u8,
    /// At `-O2`: don't allocate registers, but keep every vreg in its own
    /// frame slot, as the naive backend of phase 7a did (the hidden
    /// `--no-regalloc` flag). The tests compare the two.
    pub no_regalloc: bool,
}

/// Generates the assembly for a whole program.
pub fn generate(program: &Program, source: &str, options: Options) -> Result<String, CompileError> {
    generate_with(program, source, options, None)
}

/// Generates the assembly for a whole program whose functions have been
/// lowered to TAC (`-O2`): the bodies come from `tac_codegen.rs`, and the
/// runtime, panic stubs and messages from here, as at the other levels.
/// `functions` is in the order of `program.fns`.
pub fn generate_from_tac(
    program: &Program,
    source: &str,
    options: Options,
    functions: &[tac::Function],
) -> Result<String, CompileError> {
    generate_with(program, source, options, Some(functions))
}

fn generate_with(
    program: &Program,
    source: &str,
    options: Options,
    tac: Option<&[tac::Function]>,
) -> Result<String, CompileError> {
    let mut codegen = Codegen {
        tac,
        program,
        struct_names: program.struct_names(),
        layouts: Layouts::compute(program),
        index: LineIndex::new(source),
        options,
        out: Vec::new(),
        lines: Vec::new(),
        next_label: 0,
        depth: 0,
        frame: Frame::default(),
        current_fn: FnId(0),
        return_label: String::new(),
        loops: Vec::new(),
        used_panics: Vec::new(),
        used_routines: Vec::new(),
    };
    codegen.program()?;
    Ok(asm::emit(&codegen.out))
}

/// A runtime routine that generated code calls, other than `_fe.panic`.
/// Each one is emitted only if the program uses it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Routine {
    /// `_fe.print_i64(value: %rdi)`
    PrintI64,
    /// `_fe.print_bool(value: %rdi)`, with `value` 0 or 1.
    PrintBool,
}

impl Routine {
    /// The routine for `print(x)`, by the type of `x`. An `x` of type `!`
    /// never gets to the call; it uses `PrintI64`.
    pub fn print_for(ty: Ty) -> Routine {
        if ty == Ty::Bool {
            Routine::PrintBool
        } else {
            Routine::PrintI64
        }
    }

    /// The assembly symbol. The `.` keeps it apart from the `_fe_<name>`
    /// of every function in the program.
    pub fn symbol(self) -> &'static str {
        match self {
            Routine::PrintI64 => "_fe.print_i64",
            Routine::PrintBool => "_fe.print_bool",
        }
    }
}

/// A runtime panic the program may raise. Each one used gets a message in
/// `.rodata` and a small stub that passes the message to `_fe.panic`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Panic {
    DivideByZero,
    RemainderByZero,
    DivideOverflow,
    RemainderOverflow,
    MisalignedStack,
    CalleeSavedClobbered,
}

impl Panic {
    /// The message, worded as in Rust.
    pub fn message(self) -> &'static str {
        match self {
            Panic::DivideByZero => "attempt to divide by zero",
            Panic::RemainderByZero => "attempt to calculate the remainder with a divisor of zero",
            Panic::DivideOverflow => "attempt to divide with overflow",
            Panic::RemainderOverflow => "attempt to calculate the remainder with overflow",
            Panic::MisalignedStack => "misaligned stack",
            Panic::CalleeSavedClobbered => "callee-saved register clobbered",
        }
    }

    /// The suffix of this panic's labels: `.L.panic.<name>` for the stub
    /// and `.L.msg.<name>` for the message.
    pub fn name(self) -> &'static str {
        match self {
            Panic::DivideByZero => "divide_by_zero",
            Panic::RemainderByZero => "remainder_by_zero",
            Panic::DivideOverflow => "divide_overflow",
            Panic::RemainderOverflow => "remainder_overflow",
            Panic::MisalignedStack => "misaligned_stack",
            Panic::CalleeSavedClobbered => "callee_saved_clobbered",
        }
    }
}

/// The labels of an enclosing loop, for `break`.
struct LoopLabels {
    /// Where `break` jumps to.
    end: String,
    /// `depth` at the start of the loop. A `break` from inside a partly
    /// evaluated expression must first drop the temporaries pushed since.
    depth: usize,
}

/// Where everything in a function's frame lives. Offsets are relative to
/// `%rbp` and point at the lowest address of the slot.
#[derive(Default)]
struct Frame {
    /// The slot of each local, indexed by `LocalId`.
    locals: Vec<i64>,
    /// Temps holding the value of a struct literal or of a call returning a
    /// struct, keyed by that expression.
    value_temps: HashMap<*const Expr, i64>,
    /// Temps holding the copy of a struct-typed call argument, keyed by the
    /// argument expression. (An argument that is itself a struct literal has
    /// both kinds of temp, which is why there are two maps.)
    arg_temps: HashMap<*const Expr, i64>,
    /// For a function returning a struct, the slot saving the hidden
    /// return pointer: where the caller wants the result written.
    return_pointer: Option<i64>,
    /// Total size, a multiple of 16.
    size: usize,
    /// `(offset, size, description)` of every slot, for a comment in the
    /// output.
    description: Vec<(i64, usize, String)>,
}

/// Lays out a function's frame: the locals first, then the temps found by
/// walking the body.
///
/// Every temp gets its own slot, never reused within the function, even
/// when two temps are never live at the same time. This keeps reasoning
/// about aliasing trivial. Sharing slots between temps with disjoint
/// lifetimes would shrink frames; that is a possible future optimization.
struct FrameBuilder<'b> {
    layouts: &'b Layouts,
    struct_names: &'b [String],
    index: &'b LineIndex<'b>,
    frame: Frame,
    /// Bytes allocated so far.
    used: usize,
}

impl FrameBuilder<'_> {
    /// Reserves `size` bytes and returns their offset from %rbp.
    fn allocate(&mut self, size: usize, description: String) -> i64 {
        self.used += size;
        let offset = -(self.used as i64);
        self.frame.description.push((offset, size, description));
        offset
    }

    fn position(&self, span: Span) -> String {
        let (line, column) = self.index.line_col(span.start);
        format!("{line}:{column}")
    }

    fn describe_ty(&self, ty: Ty) -> String {
        let name = ty.display(self.struct_names).to_string();
        match ty {
            Ty::Struct(_) => format!("{name} ({} bytes)", self.layouts.size_of(ty)),
            _ => name,
        }
    }

    fn block(&mut self, block: &Block) {
        for stmt in &block.stmts {
            match &stmt.kind {
                StmtKind::Let { init, .. } => self.expr(init),
                StmtKind::Expr { expr, .. } => self.expr(expr),
            }
        }
        if let Some(tail) = &block.tail {
            self.expr(tail);
        }
    }

    fn expr(&mut self, expr: &Expr) {
        match &expr.kind {
            ExprKind::IntLit(_)
            | ExprKind::BoolLit(_)
            | ExprKind::UnitLit
            | ExprKind::Local(_)
            | ExprKind::Break => {}
            ExprKind::Unary { expr: operand, .. } => self.expr(operand),
            ExprKind::Binary { lhs, rhs, .. } => {
                self.expr(lhs);
                self.expr(rhs);
            }
            ExprKind::Assign { target, value } => {
                self.expr(target);
                self.expr(value);
            }
            ExprKind::Call { args, .. } => {
                for arg in args {
                    self.expr(arg);
                    if let Ty::Struct(_) = arg.ty {
                        let description = format!(
                            "argument copy: {} at {}",
                            self.describe_ty(arg.ty),
                            self.position(arg.span)
                        );
                        let offset = self.allocate(self.layouts.size_of(arg.ty), description);
                        self.frame.arg_temps.insert(arg as *const Expr, offset);
                    }
                }
                if let Ty::Struct(_) = expr.ty {
                    let description = format!(
                        "call result: {} at {}",
                        self.describe_ty(expr.ty),
                        self.position(expr.span)
                    );
                    let offset = self.allocate(self.layouts.size_of(expr.ty), description);
                    self.frame.value_temps.insert(expr as *const Expr, offset);
                }
            }
            ExprKind::Print(arg) => self.expr(arg),
            ExprKind::Field { base, .. } => self.expr(base),
            ExprKind::StructLit { fields, .. } => {
                for field in fields {
                    self.expr(field);
                }
                let description = format!(
                    "literal: {} at {}",
                    self.describe_ty(expr.ty),
                    self.position(expr.span)
                );
                let offset = self.allocate(self.layouts.size_of(expr.ty), description);
                self.frame.value_temps.insert(expr as *const Expr, offset);
            }
            ExprKind::If {
                cond,
                then_block,
                else_branch,
            } => {
                self.expr(cond);
                self.block(then_block);
                match else_branch {
                    Some(ElseBranch::Block(block)) => self.block(block),
                    Some(ElseBranch::If(else_if)) => self.expr(else_if),
                    None => {}
                }
            }
            ExprKind::While { cond, body } => {
                self.expr(cond);
                self.block(body);
            }
            ExprKind::Loop { body } => self.block(body),
            ExprKind::Return(value) => {
                if let Some(value) = value {
                    self.expr(value);
                }
            }
            ExprKind::Block(block) => self.block(block),
        }
    }
}

struct Codegen<'a> {
    program: &'a Program,
    /// At `-O2`, the functions lowered to TAC, which replace the
    /// stack-machine code generated from `program`'s bodies.
    tac: Option<&'a [tac::Function]>,
    struct_names: Vec<String>,
    layouts: Layouts,
    index: LineIndex<'a>,
    options: Options,
    /// The finished output: the runtime, then each function as it is
    /// completed.
    out: Vec<Line>,
    /// Lines of the function (or runtime routine) being generated.
    lines: Vec<Line>,
    /// Counter that makes every generated label unique.
    next_label: usize,

    // State for the function being generated.
    /// Number of 8-byte values pushed since the prologue.
    depth: usize,
    /// The frame of the function being generated.
    frame: Frame,
    /// The function being generated.
    current_fn: FnId,
    /// The label of the function's epilogue, where `return` jumps.
    return_label: String,
    /// Enclosing loops, innermost last.
    loops: Vec<LoopLabels>,

    /// Panics referenced anywhere in the program.
    used_panics: Vec<Panic>,
    /// Runtime routines called anywhere in the program.
    used_routines: Vec<Routine>,
}

/// `%reg` as an operand.
fn reg(reg: Reg) -> Operand {
    Operand::Reg(reg)
}

/// `$value` as an operand.
fn imm(value: i64) -> Operand {
    Operand::Imm(value)
}

/// `offset(%rbp)`: a slot in the frame.
fn rbp(offset: i64) -> Operand {
    Operand::mem(Reg::Rbp, offset)
}

impl<'a> Codegen<'a> {
    // ---- Output helpers -----------------------------------------------

    /// Emits one instruction.
    fn emit(&mut self, inst: Inst) {
        self.lines.push(Line::new(inst));
    }

    /// Emits one instruction with a comment after it, in the comment
    /// column.
    fn emit_with(&mut self, inst: Inst, comment: impl Into<String>) {
        self.lines.push(Line {
            inst,
            comment: Some((comment.into(), Gap::Column)),
        });
    }

    /// Emits a comment on a line of its own.
    fn emit_comment(&mut self, text: impl Into<String>) {
        self.emit(Inst::Comment(text.into()));
    }

    fn emit_label(&mut self, label: &str) {
        self.emit(Inst::Label(label.to_string()));
    }

    /// Moves the lines generated so far to the finished output.
    fn finish_lines(&mut self) {
        let lines = std::mem::take(&mut self.lines);
        self.out.extend(lines);
    }

    /// Emits `# line:col: <source line>` for the start of `span`, so the
    /// assembly can be read side by side with the source.
    fn emit_source_comment(&mut self, span: Span) {
        let (line, column) = self.index.line_col(span.start);
        let text = self.index.line_text(line).trim();
        self.emit_comment(format!("{line}:{column}: {text}"));
    }

    /// A fresh label such as `.L.and_end.12`.
    fn new_label(&mut self, kind: &str) -> String {
        let id = self.new_label_id();
        format!(".L.{kind}.{id}")
    }

    /// A fresh number for a group of related labels, such as `.L.else.12`
    /// and `.L.if_end.12`.
    fn new_label_id(&mut self) -> usize {
        let id = self.next_label;
        self.next_label += 1;
        id
    }

    fn push_rax(&mut self) {
        self.emit(Inst::Push(reg(Reg::Rax)));
        self.depth += 1;
    }

    fn pop(&mut self, register: Reg) {
        self.emit(Inst::Pop(reg(register)));
        self.depth -= 1;
    }

    /// The frame slot of a local, as an operand: `-24(%rbp)`.
    fn slot(&self, id: LocalId) -> Operand {
        rbp(self.frame.locals[id.0])
    }

    /// Does a value of this type take no space? True for `()` and `!`, and
    /// for empty structs. Such values are never stored or loaded.
    fn is_zero_sized(&self, ty: Ty) -> bool {
        self.layouts.size_of(ty) == 0
    }

    /// Lays out the frame of `def`: its locals in `LocalId` order, then
    /// the temps.
    fn build_frame(&self, def: &FnDef) -> Frame {
        let mut builder = FrameBuilder {
            layouts: &self.layouts,
            struct_names: &self.struct_names,
            index: &self.index,
            frame: Frame::default(),
            used: 0,
        };
        if let Ty::Struct(_) = def.ret_ty {
            let offset = builder.allocate(8, "hidden return pointer".to_string());
            builder.frame.return_pointer = Some(offset);
        }
        for (index, local) in def.locals.iter().enumerate() {
            let kind = if index < def.params.len() {
                "parameter"
            } else {
                "local"
            };
            let description = format!("{kind} {}: {}", local.name, builder.describe_ty(local.ty));
            let offset = builder.allocate(self.layouts.size_of(local.ty), description);
            builder.frame.locals.push(offset);
        }
        builder.block(&def.body);
        builder.frame.size = round_up_to_16(builder.used);
        builder.frame
    }

    /// Jumps to the stub of `panic` if `cond` holds, recording that the
    /// panic is used.
    fn emit_panic_jump(&mut self, cond: Cond, panic: Panic) {
        if !self.used_panics.contains(&panic) {
            self.used_panics.push(panic);
        }
        self.emit(Inst::Jcc(cond, format!(".L.panic.{}", panic.name())));
    }

    fn ty_name(&self, ty: Ty) -> String {
        ty.display(&self.struct_names).to_string()
    }

    // ---- Program ------------------------------------------------------

    fn program(&mut self) -> Result<(), CompileError> {
        self.emit(Inst::Heading("Generated by ferrite.".to_string()));
        self.emit(Inst::Directive(".text".to_string()));
        self.emit(Inst::Blank);
        self.runtime();
        self.finish_lines();

        let program = self.program;
        if let Some(functions) = self.tac {
            for (index, def) in program.fns.iter().enumerate() {
                let heading = self.signature(def);
                let lines = tac_codegen::function(
                    &functions[index],
                    heading,
                    self.options,
                    &mut self.used_panics,
                    &mut self.used_routines,
                );
                self.out.extend(lines);
            }
        } else {
            for (index, def) in program.fns.iter().enumerate() {
                self.function(FnId(index), def)?;
            }
        }

        self.panic_stubs();
        self.routines();
        self.rodata();
        // Mark the stack as non-executable; without this, ld warns.
        self.emit(Inst::Blank);
        self.emit(Inst::Directive(
            ".section .note.GNU-stack,\"\",@progbits".to_string(),
        ));
        self.finish_lines();
        Ok(())
    }

    /// `_start` and `_fe.panic`.
    fn runtime(&mut self) {
        let main = &self.program.fns[self.program.main.0];
        let main_returns_unit = main.ret_ty != Ty::I64;

        self.emit(Inst::Heading(
            "Entry point: call main, then exit with its result as the status.".to_string(),
        ));
        self.emit(Inst::Directive(".globl _start".to_string()));
        self.emit_label("_start");
        self.emit_with(
            Inst::Xor(reg(Reg::Rbp), reg(Reg::Rbp)),
            "mark the outermost frame",
        );
        self.emit_with(
            Inst::And(imm(-16), reg(Reg::Rsp)),
            "align the stack for the call",
        );
        if self.options.debug_checks {
            for (register, canary) in CANARIES {
                self.emit_with(
                    Inst::Movabs(Operand::Hex(canary), register),
                    "canary: main must preserve it",
                );
            }
        }
        self.emit(Inst::Call("_fe_main".to_string()));
        if self.options.debug_checks {
            // %r11 is free here; %rax holds main's result.
            for (register, canary) in CANARIES {
                self.emit(Inst::Movabs(Operand::Hex(canary), Reg::R11));
                self.emit(Inst::Cmp(reg(Reg::R11), reg(register)));
                self.emit_panic_jump(Cond::Ne, Panic::CalleeSavedClobbered);
            }
        }
        if main_returns_unit {
            self.emit_with(
                Inst::Xor(reg(Reg::Rdi), reg(Reg::Rdi)),
                "main returns (): exit status 0",
            );
        } else {
            self.emit(Inst::Mov(reg(Reg::Rax), reg(Reg::Rdi)));
            self.emit_with(
                Inst::And(Operand::Hex(0xff), reg(Reg::Rdi)),
                "exit statuses are 0..=255",
            );
        }
        self.emit_with(Inst::Mov(imm(60), reg(Reg::Rax)), "syscall: exit");
        self.emit(Inst::Syscall);
        self.emit(Inst::Blank);

        self.emit(Inst::Heading(
            "_fe.panic(message: %rdi, length: %rsi): print".to_string(),
        ));
        self.emit(Inst::Heading(
            "  thread 'main' panicked: <message>".to_string(),
        ));
        self.emit(Inst::Heading(
            "to stderr and exit with status 101. Never returns.".to_string(),
        ));
        self.emit_label("_fe.panic");
        self.emit(Inst::Mov(reg(Reg::Rdi), reg(Reg::R12)));
        self.emit(Inst::Mov(reg(Reg::Rsi), reg(Reg::R13)));
        self.emit_write_stderr(".L.panic_prefix", PANIC_PREFIX.len());
        self.emit_with(
            Inst::Mov(imm(1), reg(Reg::Rax)),
            "syscall: write(2, message, length)",
        );
        self.emit(Inst::Mov(imm(2), reg(Reg::Rdi)));
        self.emit(Inst::Mov(reg(Reg::R12), reg(Reg::Rsi)));
        self.emit(Inst::Mov(reg(Reg::R13), reg(Reg::Rdx)));
        self.emit(Inst::Syscall);
        self.emit_write_stderr(".L.newline", 1);
        self.emit_with(Inst::Mov(imm(60), reg(Reg::Rax)), "syscall: exit(101)");
        self.emit(Inst::Mov(imm(101), reg(Reg::Rdi)));
        self.emit(Inst::Syscall);
        self.emit(Inst::Blank);
    }

    /// write(2, buffer, length)
    fn emit_write_stderr(&mut self, buffer: &str, length: usize) {
        self.emit_with(Inst::Mov(imm(1), reg(Reg::Rax)), "syscall: write");
        self.emit_with(Inst::Mov(imm(2), reg(Reg::Rdi)), "fd 2: stderr");
        self.emit(Inst::Lea(Operand::RipLabel(buffer.to_string()), Reg::Rsi));
        self.emit(Inst::Mov(imm(length as i64), reg(Reg::Rdx)));
        self.emit(Inst::Syscall);
    }

    fn panic_stubs(&mut self) {
        let panics = self.used_panics.clone();
        for panic in panics {
            self.emit_label(&format!(".L.panic.{}", panic.name()));
            let message = Operand::RipLabel(format!(".L.msg.{}", panic.name()));
            self.emit(Inst::Lea(message, Reg::Rdi));
            self.emit(Inst::Mov(imm(panic.message().len() as i64), reg(Reg::Rsi)));
            self.emit(Inst::Call("_fe.panic".to_string()));
        }
    }

    fn rodata(&mut self) {
        self.emit(Inst::Blank);
        self.emit(Inst::Directive(".section .rodata".to_string()));
        self.emit_label(".L.panic_prefix");
        self.emit(Inst::Directive(format!(
            ".ascii \"{}\"",
            escape(PANIC_PREFIX)
        )));
        self.emit_label(".L.newline");
        self.emit(Inst::Directive(".ascii \"\\n\"".to_string()));
        let panics = self.used_panics.clone();
        for panic in panics {
            self.emit_label(&format!(".L.msg.{}", panic.name()));
            self.emit(Inst::Directive(format!(
                ".ascii \"{}\"",
                escape(panic.message())
            )));
        }
        if self.used_routines.contains(&Routine::PrintBool) {
            self.emit_label(".L.rt.true");
            self.emit(Inst::Directive(".ascii \"true\\n\"".to_string()));
            self.emit_label(".L.rt.false");
            self.emit(Inst::Directive(".ascii \"false\\n\"".to_string()));
        }
    }

    /// The runtime routines the program uses, in a fixed order.
    fn routines(&mut self) {
        if self.used_routines.contains(&Routine::PrintI64) {
            self.print_i64();
        }
        if self.used_routines.contains(&Routine::PrintBool) {
            self.print_bool();
        }
    }

    /// `_fe.print_i64(value: %rdi)`: writes `value` in decimal and a
    /// newline to stdout.
    ///
    /// The digits come out of repeated division by 10 last digit first, so
    /// they are written into a buffer on the stack from its end backwards.
    /// The longest output, `-9223372036854775808` and the newline, is 21
    /// bytes; the buffer has 32, which keeps %rsp aligned.
    ///
    /// The division works on the magnitude, as an unsigned number. Negating
    /// a negative value gives its magnitude, with one exception: i64::MIN
    /// has no positive i64 counterpart, and `negq` leaves it unchanged.
    /// But its bits, 0x8000000000000000, read as unsigned, are 2^63: its
    /// magnitude after all. So the unsigned `divq` gets every value right,
    /// i64::MIN included, where `idivq` would not. Zero needs no special
    /// case either: the loop runs at least once, and writes its one digit.
    ///
    /// Uses only caller-saved registers, as any function may.
    fn print_i64(&mut self) {
        let label = ".L.rt.print_i64";
        self.emit(Inst::Heading(
            "_fe.print_i64(value: %rdi): print value in decimal and a newline.".to_string(),
        ));
        self.emit_label("_fe.print_i64");
        self.emit(Inst::Push(reg(Reg::Rbp)));
        self.emit(Inst::Mov(reg(Reg::Rsp), reg(Reg::Rbp)));
        self.check_routine_alignment();
        self.emit_with(
            Inst::Sub(imm(32), reg(Reg::Rsp)),
            "the buffer: -32(%rbp) up to %rbp",
        );
        self.emit_with(
            Inst::Lea(rbp(-1), Reg::Rsi),
            "%rsi: the next byte to write, moving down",
        );
        self.emit_with(
            Inst::Movb(imm(10), Operand::mem(Reg::Rsi, 0)),
            "'\\n', last",
        );
        self.emit_with(
            Inst::Mov(reg(Reg::Rdi), reg(Reg::Rax)),
            "%rax: the magnitude",
        );
        self.emit(Inst::Cmp(imm(0), reg(Reg::Rax)));
        self.emit(Inst::Jcc(Cond::Ge, format!("{label}.digits")));
        self.emit_with(
            Inst::Neg(reg(Reg::Rax)),
            "i64::MIN stays 0x8000000000000000: 2^63 unsigned",
        );
        self.emit_label(&format!("{label}.digits"));
        self.emit(Inst::Mov(imm(10), reg(Reg::Rcx)));
        self.emit_label(&format!("{label}.next_digit"));
        self.emit_with(
            Inst::Xor(reg(Reg::Rdx), reg(Reg::Rdx)),
            "divide %rdx:%rax, unsigned",
        );
        self.emit_with(
            Inst::Div(reg(Reg::Rcx)),
            "%rax = %rax / 10, %rdx = %rax % 10",
        );
        self.emit_with(Inst::Add(imm(48), reg(Reg::Rdx)), "the digit's ASCII code");
        self.emit(Inst::Sub(imm(1), reg(Reg::Rsi)));
        self.emit(Inst::Movb(reg(Reg::Dl), Operand::mem(Reg::Rsi, 0)));
        self.emit(Inst::Test(reg(Reg::Rax), reg(Reg::Rax)));
        self.emit_with(
            Inst::Jcc(Cond::Nz, format!("{label}.next_digit")),
            "until no digits are left",
        );
        self.emit(Inst::Cmp(imm(0), reg(Reg::Rdi)));
        self.emit(Inst::Jcc(Cond::Ge, format!("{label}.write")));
        self.emit(Inst::Sub(imm(1), reg(Reg::Rsi)));
        self.emit_with(Inst::Movb(imm(45), Operand::mem(Reg::Rsi, 0)), "'-'");
        self.emit_label(&format!("{label}.write"));
        self.emit_with(
            Inst::Mov(reg(Reg::Rbp), reg(Reg::Rdx)),
            "length: %rbp - %rsi",
        );
        self.emit(Inst::Sub(reg(Reg::Rsi), reg(Reg::Rdx)));
        self.emit_with(
            Inst::Mov(imm(1), reg(Reg::Rax)),
            "syscall: write(1, %rsi, %rdx)",
        );
        self.emit_with(Inst::Mov(imm(1), reg(Reg::Rdi)), "fd 1: stdout");
        self.emit(Inst::Syscall);
        self.emit(Inst::Mov(reg(Reg::Rbp), reg(Reg::Rsp)));
        self.emit(Inst::Pop(reg(Reg::Rbp)));
        self.emit(Inst::Ret);
        self.emit(Inst::Blank);
    }

    /// `_fe.print_bool(value: %rdi)`: writes `true` or `false` and a
    /// newline to stdout. The texts are in `.rodata`.
    fn print_bool(&mut self) {
        self.emit(Inst::Heading(
            "_fe.print_bool(value: %rdi, 0 or 1): print true or false and a newline.".to_string(),
        ));
        self.emit_label("_fe.print_bool");
        self.emit(Inst::Push(reg(Reg::Rbp)));
        self.emit(Inst::Mov(reg(Reg::Rsp), reg(Reg::Rbp)));
        self.check_routine_alignment();
        self.emit(Inst::Test(reg(Reg::Rdi), reg(Reg::Rdi)));
        self.emit(Inst::Jcc(Cond::Z, ".L.rt.print_bool.false".to_string()));
        self.emit(Inst::Lea(
            Operand::RipLabel(".L.rt.true".to_string()),
            Reg::Rsi,
        ));
        self.emit_with(Inst::Mov(imm(5), reg(Reg::Rdx)), "\"true\\n\"");
        self.emit(Inst::Jmp(".L.rt.print_bool.write".to_string()));
        self.emit_label(".L.rt.print_bool.false");
        self.emit(Inst::Lea(
            Operand::RipLabel(".L.rt.false".to_string()),
            Reg::Rsi,
        ));
        self.emit_with(Inst::Mov(imm(6), reg(Reg::Rdx)), "\"false\\n\"");
        self.emit_label(".L.rt.print_bool.write");
        self.emit_with(
            Inst::Mov(imm(1), reg(Reg::Rax)),
            "syscall: write(1, %rsi, %rdx)",
        );
        self.emit_with(Inst::Mov(imm(1), reg(Reg::Rdi)), "fd 1: stdout");
        self.emit(Inst::Syscall);
        self.emit(Inst::Pop(reg(Reg::Rbp)));
        self.emit(Inst::Ret);
        self.emit(Inst::Blank);
    }

    /// With `--debug-checks`, a routine checks the stack alignment of its
    /// caller like every function does: after `push %rbp`, %rsp must be a
    /// multiple of 16. Nothing in a routine needs it, but a caller that
    /// misaligns calls to routines would misalign calls to functions too.
    fn check_routine_alignment(&mut self) {
        if self.options.debug_checks {
            self.emit(Inst::Test(imm(15), reg(Reg::Rsp)));
            self.emit_panic_jump(Cond::Nz, Panic::MisalignedStack);
        }
    }

    // ---- Functions ----------------------------------------------------

    fn function(&mut self, id: FnId, def: &'a FnDef) -> Result<(), CompileError> {
        self.depth = 0;
        self.frame = self.build_frame(def);
        self.current_fn = id;
        self.loops.clear();
        self.return_label = format!(".L.return.{}", def.name);

        self.emit(Inst::Heading(self.signature(def)));
        self.emit(Inst::Directive(format!(".globl _fe_{}", def.name)));
        self.emit_label(&format!("_fe_{}", def.name));

        // Prologue. After `push %rbp`, %rsp is 16-byte aligned (the caller
        // aligned it before `call`, which pushed 8 bytes, and so did we),
        // and the frame size is a multiple of 16.
        let frame_size = self.frame.size;
        self.emit_comment(format!("frame: {frame_size} bytes"));
        let description = self.frame.description.clone();
        for (offset, size, what) in description {
            if size == 0 {
                self.emit_comment(format!("  -     {what} (no space)"));
            } else {
                self.emit_comment(format!("  {offset:<5} {what}"));
            }
        }
        self.emit(Inst::Push(reg(Reg::Rbp)));
        self.emit(Inst::Mov(reg(Reg::Rsp), reg(Reg::Rbp)));
        if frame_size > 0 {
            self.emit(Inst::Sub(imm(frame_size as i64), reg(Reg::Rsp)));
        }
        if self.options.debug_checks {
            self.emit(Inst::Test(imm(15), reg(Reg::Rsp)));
            self.emit_panic_jump(Cond::Nz, Panic::MisalignedStack);
        }

        // A function returning a struct receives a hidden first argument
        // in %rdi: the address to write its result to. Save it, since %rdi
        // is overwritten by the first call the body makes.
        let hidden = if let Some(offset) = self.frame.return_pointer {
            self.emit_with(
                Inst::Mov(reg(Reg::Rdi), rbp(offset)),
                "hidden return pointer",
            );
            1
        } else {
            0
        };

        // Move the parameters into their slots: the first six argument
        // words arrive in registers, the rest on the caller's stack above
        // the return address. The hidden return pointer, if any, is word 0,
        // which shifts every parameter one word later.
        //
        // A struct parameter arrives as the address of the caller's copy,
        // and is copied again into the parameter's own slot, so the callee
        // owns its value outright. The copy goes through %rax and %r11,
        // neither of which holds an argument, so the registers still to be
        // read are not disturbed.
        for (param_index, param) in def.params.iter().enumerate() {
            let local = &def.locals[param.0];
            if self.is_zero_sized(local.ty) {
                continue;
            }
            let index = param_index + hidden;
            let slot_offset = self.frame.locals[param.0];
            let incoming = if index < ARG_REGISTERS.len() {
                reg(ARG_REGISTERS[index])
            } else {
                rbp(16 + 8 * (index - ARG_REGISTERS.len()) as i64)
            };
            if let Ty::Struct(_) = local.ty {
                self.emit_with(
                    Inst::Mov(incoming, reg(Reg::Rax)),
                    format!("address of parameter {}", local.name),
                );
                let size = self.layouts.size_of(local.ty);
                let what = format!("parameter {}", local.name);
                self.copy(size, Reg::Rax, 0, Reg::Rbp, slot_offset, &what);
            } else if index < ARG_REGISTERS.len() {
                self.emit_with(
                    Inst::Mov(incoming, rbp(slot_offset)),
                    format!("parameter {}", local.name),
                );
            } else {
                self.emit_with(
                    Inst::Mov(incoming, reg(Reg::Rax)),
                    format!("parameter {}", local.name),
                );
                self.emit(Inst::Mov(reg(Reg::Rax), rbp(slot_offset)));
            }
        }

        self.block(&def.body)?;
        assert_eq!(self.depth, 0, "unbalanced pushes in `{}`", def.name);

        // Epilogue. `return` jumps here with its value in %rax. Restoring
        // %rsp from %rbp also drops any temporaries a `return` left behind.
        let return_label = self.return_label.clone();
        self.emit_label(&return_label);
        if let Some(pointer) = self.frame.return_pointer {
            // The value is a struct, so %rax holds its address. Copy it to
            // where the caller asked, and return that address, as System V
            // does for structs returned in memory. Both the end of the body
            // and every `return` arrive here, so both copy. The source is in
            // this frame (a local or temp) and the destination is the
            // caller's temp, so they never overlap.
            self.emit_with(
                Inst::Mov(rbp(pointer), reg(Reg::Rdx)),
                "hidden return pointer",
            );
            let size = self.layouts.size_of(def.ret_ty);
            self.copy(size, Reg::Rax, 0, Reg::Rdx, 0, "the caller's result temp");
            self.emit(Inst::Mov(reg(Reg::Rdx), reg(Reg::Rax)));
        }
        if self.options.debug_checks {
            self.poison_frame();
        }
        self.emit(Inst::Mov(reg(Reg::Rbp), reg(Reg::Rsp)));
        self.emit(Inst::Pop(reg(Reg::Rbp)));
        self.emit(Inst::Ret);
        self.emit(Inst::Blank);
        if self.options.opt_level >= 1 {
            peephole::optimize(&mut self.lines);
        }
        self.finish_lines();
        Ok(())
    }

    /// Overwrites every word of the frame with a recognizable garbage
    /// value (see `Options::debug_checks`). Uses only %r11, so the return
    /// value in %rax survives.
    fn poison_frame(&mut self) {
        let size = self.frame.size;
        if size == 0 {
            return;
        }
        self.emit_comment(format!("poison the frame: {size} bytes"));
        self.emit(Inst::Movabs(Operand::Hex(POISON), Reg::R11));
        let mut offset = 8;
        while offset <= size {
            self.emit(Inst::Mov(reg(Reg::R11), rbp(-(offset as i64))));
            offset += 8;
        }
    }

    /// `fn name(a: i64, b: bool) -> i64`, for a comment above the function.
    fn signature(&self, def: &FnDef) -> String {
        let mut params = Vec::new();
        for id in &def.params {
            let local = &def.locals[id.0];
            params.push(format!("{}: {}", local.name, self.ty_name(local.ty)));
        }
        format!(
            "fn {}({}) -> {}",
            def.name,
            params.join(", "),
            self.ty_name(def.ret_ty)
        )
    }

    // ---- Blocks and statements ----------------------------------------

    fn block(&mut self, block: &Block) -> Result<(), CompileError> {
        for stmt in &block.stmts {
            self.stmt(stmt)?;
        }
        if let Some(tail) = &block.tail {
            self.emit_source_comment(tail.span);
            self.expr(tail)?;
        }
        Ok(())
    }

    fn stmt(&mut self, stmt: &Stmt) -> Result<(), CompileError> {
        self.emit_source_comment(stmt.span);
        match &stmt.kind {
            StmtKind::Let { local, init } => {
                self.expr(init)?;
                let offset = self.frame.locals[local.0];
                let name = self.locals_name(*local);
                // A struct is copied into the new local's slot, so later
                // changes to the source don't affect it (and vice versa).
                self.store_rax(init.ty, Reg::Rbp, offset, &name);
            }
            StmtKind::Expr { expr, .. } => self.expr(expr)?,
        }
        Ok(())
    }

    // ---- Expressions --------------------------------------------------

    fn expr(&mut self, expr: &Expr) -> Result<(), CompileError> {
        match &expr.kind {
            ExprKind::IntLit(value) => self.load_immediate(*value),
            ExprKind::Print(arg) => {
                self.expr(arg)?;
                self.call_routine(Routine::print_for(arg.ty));
            }
            ExprKind::BoolLit(value) => {
                let bit = if *value { 1 } else { 0 };
                self.emit(Inst::Mov(imm(bit), reg(Reg::Rax)));
            }
            ExprKind::UnitLit => {}
            ExprKind::Local(id) => {
                let slot = self.slot(*id);
                if let Ty::Struct(_) = expr.ty {
                    self.emit(Inst::Lea(slot, Reg::Rax));
                } else if !self.is_zero_sized(expr.ty) {
                    self.emit(Inst::Mov(slot, reg(Reg::Rax)));
                }
            }
            ExprKind::Return(value) => {
                if let Some(value) = value {
                    self.expr(value)?;
                }
                let return_label = self.return_label.clone();
                self.emit(Inst::Jmp(return_label));
            }
            ExprKind::Block(block) => self.block(block)?,
            ExprKind::Unary { op, expr: operand } => {
                self.expr(operand)?;
                match op {
                    // Two's complement negation wraps: -i64::MIN == i64::MIN.
                    UnaryOp::Neg => self.emit(Inst::Neg(reg(Reg::Rax))),
                    // Bools are 0 or 1.
                    UnaryOp::Not => self.emit(Inst::Xor(imm(1), reg(Reg::Rax))),
                }
            }
            ExprKind::Binary { op, lhs, rhs } => self.binary(*op, lhs, rhs)?,
            ExprKind::Assign { target, value } => self.assign(target, value)?,
            ExprKind::Call { func, args } => self.call(expr, *func, args)?,
            ExprKind::If {
                cond,
                then_block,
                else_branch,
            } => self.if_expr(cond, then_block, else_branch.as_ref())?,
            ExprKind::While { cond, body } => {
                let id = self.new_label_id();
                let start = format!(".L.while.{id}");
                let end = format!(".L.while_end.{id}");
                self.emit_label(&start);
                self.jump_if_false(cond, &end)?;
                self.loop_body(body, &end)?;
                self.emit(Inst::Jmp(start));
                self.emit_label(&end);
            }
            ExprKind::Loop { body } => {
                let id = self.new_label_id();
                let start = format!(".L.loop.{id}");
                let end = format!(".L.loop_end.{id}");
                self.emit_label(&start);
                self.loop_body(body, &end)?;
                self.emit(Inst::Jmp(start));
                // Only reachable through a `break`.
                self.emit_label(&end);
            }
            ExprKind::Break => {
                let target = self
                    .loops
                    .last()
                    .expect("typeck rejects `break` outside loops");
                let end = target.end.clone();
                // Drop the temporaries pushed since the loop started, e.g.
                // the left operand in `1 + { break; }`. The code after the
                // `break` is unreachable, so `depth` stays as it is.
                let extra = self.depth - target.depth;
                if extra > 0 {
                    self.emit(Inst::Add(imm(8 * extra as i64), reg(Reg::Rsp)));
                }
                self.emit(Inst::Jmp(end));
            }
            ExprKind::Field { base, index } => {
                // The base leaves the struct's address in %rax.
                self.expr(base)?;
                let Ty::Struct(id) = base.ty else {
                    unreachable!("typeck allows field access only on structs");
                };
                let offset = self.layouts.of(id).offsets[*index] as i64;
                let name = &self.program.structs[id.0].fields[*index].name;
                let comment = format!(".{name}");
                if let Ty::Struct(_) = expr.ty {
                    // A struct field: its address.
                    self.emit_with(Inst::Lea(Operand::mem(Reg::Rax, offset), Reg::Rax), comment);
                } else if !self.is_zero_sized(expr.ty) {
                    self.emit_with(
                        Inst::Mov(Operand::mem(Reg::Rax, offset), reg(Reg::Rax)),
                        comment,
                    );
                }
            }
            ExprKind::StructLit {
                id,
                fields,
                eval_order,
            } => {
                let temp = self.frame.value_temps[&(expr as *const Expr)];
                let offsets = self.layouts.of(*id).offsets.clone();
                // Evaluate the fields in the order they were written, not in
                // declaration order: field values can have effects, e.g.
                // `P { y: { n = n + 1; n }, x: n }`.
                for &index in eval_order {
                    let value = &fields[index];
                    self.expr(value)?;
                    let name = &self.program.structs[id.0].fields[index].name;
                    let what = format!(".{name}");
                    self.store_rax(value.ty, Reg::Rbp, temp + offsets[index] as i64, &what);
                }
                let name = &self.program.structs[id.0].name;
                self.emit_with(
                    Inst::Lea(rbp(temp), Reg::Rax),
                    format!("the {name} literal"),
                );
            }
        }
        Ok(())
    }

    /// `target = value`.
    ///
    /// Rust evaluates the value first, then the place. A place here is a
    /// local or a chain of fields rooted at one (`r.top_left.x`), so its
    /// address is the local's slot plus constant offsets: computing it has
    /// no effects and needs no code.
    ///
    /// Struct values are copied word by word straight into the place, with
    /// no intermediate temp. That is safe because the source and the
    /// destination are always either the same bytes or disjoint:
    ///
    /// - A literal or a call result lives in a temp, which no place can
    ///   name.
    /// - Otherwise the source is itself a local or field (`p = q`,
    ///   `p.a = p.b`, or an `if`/block whose value is one). Two different
    ///   locals never overlap, and two different fields of one struct don't
    ///   either. The only way to overlap partially would be for one to
    ///   contain the other, as in `x.f = x.f.g`, but that needs `x.f.g` to
    ///   have the same type as `x.f`: a struct containing itself, which the
    ///   type checker rejects as a recursive type.
    /// - Copying bytes onto themselves (`p = p`) changes nothing.
    fn assign(&mut self, target: &Expr, value: &Expr) -> Result<(), CompileError> {
        self.expr(value)?;
        let (offset, text) = self.place(target);
        self.store_rax(value.ty, Reg::Rbp, offset, &text);
        Ok(())
    }

    /// The frame offset and source text of an assignment target.
    fn place(&self, target: &Expr) -> (i64, String) {
        match &target.kind {
            ExprKind::Local(id) => (self.frame.locals[id.0], self.locals_name(*id)),
            ExprKind::Field { base, index } => {
                let (base_offset, base_text) = self.place(base);
                let Ty::Struct(id) = base.ty else {
                    unreachable!("typeck allows field access only on structs");
                };
                let offset = self.layouts.of(id).offsets[*index] as i64;
                let name = &self.program.structs[id.0].fields[*index].name;
                (base_offset + offset, format!("{base_text}.{name}"))
            }
            _ => unreachable!("the parser only allows locals and fields as targets"),
        }
    }

    fn locals_name(&self, id: LocalId) -> String {
        let def = &self.program.fns[self.current_fn.0];
        def.locals[id.0].name.clone()
    }

    /// Stores the value in %rax, of type `ty`, at `offset(base)`. For a
    /// struct, %rax holds its address and the bytes are copied. Zero-sized
    /// values store nothing. `what` names the destination in a comment.
    fn store_rax(&mut self, ty: Ty, base: Reg, offset: i64, what: &str) {
        if let Ty::Struct(_) = ty {
            let size = self.layouts.size_of(ty);
            self.copy(size, Reg::Rax, 0, base, offset, what);
        } else if !self.is_zero_sized(ty) {
            self.emit_with(Inst::Mov(reg(Reg::Rax), Operand::mem(base, offset)), what);
        }
    }

    /// Copies `size` bytes from `src_offset(src)` to `dst_offset(dst)`, as
    /// an unrolled sequence of 8-byte moves through %r11. Every size is a
    /// multiple of 8. A size of 0 emits nothing. `what` names the
    /// destination in a comment.
    ///
    /// %r11 is used because it is neither an argument register nor %rax,
    /// so a copy never clobbers a value still needed around it.
    fn copy(
        &mut self,
        size: usize,
        src: Reg,
        src_offset: i64,
        dst: Reg,
        dst_offset: i64,
        what: &str,
    ) {
        if size == 0 {
            return;
        }
        self.emit_comment(format!("copy {size} bytes to {what}"));
        let mut done = 0;
        while done < size {
            let step = done as i64;
            self.emit(Inst::Mov(
                Operand::mem(src, src_offset + step),
                reg(Reg::R11),
            ));
            self.emit(Inst::Mov(
                reg(Reg::R11),
                Operand::mem(dst, dst_offset + step),
            ));
            done += 8;
        }
    }

    /// `if cond { then } else { otherwise }`. Whichever branch runs leaves
    /// the value in %rax.
    fn if_expr(
        &mut self,
        cond: &Expr,
        then_block: &Block,
        else_branch: Option<&ElseBranch>,
    ) -> Result<(), CompileError> {
        let id = self.new_label_id();
        let else_label = format!(".L.else.{id}");
        let end = format!(".L.if_end.{id}");

        self.jump_if_false(cond, &else_label)?;
        self.block(then_block)?;
        self.emit(Inst::Jmp(end.clone()));
        self.emit_label(&else_label);
        match else_branch {
            Some(ElseBranch::Block(block)) => self.block(block)?,
            Some(ElseBranch::If(else_if)) => self.expr(else_if)?,
            None => {}
        }
        self.emit_label(&end);
        Ok(())
    }

    /// Evaluates the condition of an `if` or `while`, jumping to `target`
    /// if it is false and falling through if it is true.
    fn jump_if_false(&mut self, cond: &Expr, target: &str) -> Result<(), CompileError> {
        if self.options.opt_level == 0 {
            self.expr(cond)?;
            self.emit(Inst::Test(reg(Reg::Rax), reg(Reg::Rax)));
            self.emit(Inst::Jcc(Cond::E, target.to_string()));
            return Ok(());
        }
        self.branch(cond, target, false)
    }

    /// -O1: evaluates the `bool` expression `cond` for its effect on
    /// control flow only, jumping to `target` if its value is `jump_if`
    /// and falling through otherwise. No 0/1 value is ever made:
    ///
    /// - A comparison becomes `cmpq` and a conditional jump, inverted when
    ///   jumping on false: `if a < b` jumps to the else branch with `jge`.
    /// - `&&` and `||` become chains of such jumps. In `a && b` jumping on
    ///   false, either side being false jumps straight to `target`. Jumping
    ///   on true, a false `a` skips `b` through a local label.
    /// - `!x` flips `jump_if`. A literal is an unconditional jump or
    ///   nothing.
    /// - Anything else is evaluated into %rax and tested.
    ///
    /// Every path leaves `depth` as it found it.
    fn branch(&mut self, cond: &Expr, target: &str, jump_if: bool) -> Result<(), CompileError> {
        match &cond.kind {
            ExprKind::Binary { op, lhs, rhs } if op.is_comparison() => {
                let condition = comparison_cond(*op);
                self.compare_operands(lhs, rhs)?;
                let jump = if jump_if {
                    condition
                } else {
                    condition.invert()
                };
                self.emit(Inst::Jcc(jump, target.to_string()));
            }
            ExprKind::Binary { op, lhs, rhs } if *op == BinaryOp::And || *op == BinaryOp::Or => {
                // `a && b` is false as soon as `a` is; `a || b` is true as
                // soon as `a` is. That is when `a` alone decides.
                let decides = *op == BinaryOp::Or;
                if jump_if == decides {
                    // Jumping when `a` decides: both sides jump to target.
                    self.branch(lhs, target, jump_if)?;
                    self.branch(rhs, target, jump_if)?;
                } else {
                    // Jumping only on the other outcome, which needs both
                    // sides: when `a` decides, skip `b` and fall through.
                    let skip = self.new_label(if *op == BinaryOp::And {
                        "and_skip"
                    } else {
                        "or_skip"
                    });
                    self.branch(lhs, &skip, decides)?;
                    self.branch(rhs, target, jump_if)?;
                    self.emit_label(&skip);
                }
            }
            ExprKind::Unary {
                op: UnaryOp::Not,
                expr: operand,
            } => self.branch(operand, target, !jump_if)?,
            ExprKind::BoolLit(value) => {
                if *value == jump_if {
                    self.emit(Inst::Jmp(target.to_string()));
                }
            }
            _ => {
                self.expr(cond)?;
                self.emit(Inst::Test(reg(Reg::Rax), reg(Reg::Rax)));
                let jump = if jump_if { Cond::Ne } else { Cond::E };
                self.emit(Inst::Jcc(jump, target.to_string()));
            }
        }
        Ok(())
    }

    /// Sets the flags for `lhs <compared with> rhs`: `cmpq rhs, lhs`, with
    /// `lhs` in %rax and `rhs` as a direct operand if it can be one.
    fn compare_operands(&mut self, lhs: &Expr, rhs: &Expr) -> Result<(), CompileError> {
        if let Some(operand) = self.simple_operand(rhs) {
            self.expr(lhs)?;
            self.emit(Inst::Cmp(operand, reg(Reg::Rax)));
            return Ok(());
        }
        self.expr(lhs)?;
        self.push_rax();
        self.expr(rhs)?;
        self.emit(Inst::Mov(reg(Reg::Rax), reg(Reg::Rdi)));
        self.pop(Reg::Rax);
        self.emit(Inst::Cmp(reg(Reg::Rdi), reg(Reg::Rax)));
        Ok(())
    }

    /// Generates a `while` or `loop` body, with `break` jumping to `end`.
    fn loop_body(&mut self, body: &Block, end: &str) -> Result<(), CompileError> {
        self.loops.push(LoopLabels {
            end: end.to_string(),
            depth: self.depth,
        });
        let result = self.block(body);
        self.loops.pop();
        result
    }

    /// Calls a function, following the System V calling convention:
    /// arguments 1 to 6 in %rdi, %rsi, %rdx, %rcx, %r8, %r9, the rest on
    /// the stack with the 7th at 0(%rsp), and %rsp 16-byte aligned at the
    /// `call`. The result comes back in %rax.
    fn call(&mut self, call: &Expr, func: FnId, args: &[Expr]) -> Result<(), CompileError> {
        let name = self.program.fns[func.0].name.clone();

        // 0. A function returning a struct takes a hidden first argument
        //    word: the address of the temp to write its result to. It comes
        //    back in %rax, which is then this call's value.
        let mut hidden = 0;
        if let Ty::Struct(_) = self.program.fns[func.0].ret_ty {
            let temp = self.frame.value_temps[&(call as *const Expr)];
            self.emit_with(Inst::Lea(rbp(temp), Reg::Rax), "hidden return pointer");
            self.push_rax();
            hidden = 1;
        }
        // Argument words: the hidden pointer, if any, then the arguments.
        let count = args.len() + hidden;
        let stack_args = count.saturating_sub(ARG_REGISTERS.len());

        // 1. Evaluate the arguments left to right, pushing each. Word i
        //    then sits at 8*(count-1-i)(%rsp).
        //
        //    A struct argument is passed as the address of a copy made right
        //    away, in its own temp. Copying at this point, not at the call,
        //    matters when a later argument changes the source: in
        //    `f(p, { p.x = 5; 0 })`, `f` must see the old `p.x`.
        for arg in args {
            self.expr(arg)?;
            if let Ty::Struct(_) = arg.ty {
                let temp = self.frame.arg_temps[&(arg as *const Expr)];
                self.store_rax(arg.ty, Reg::Rbp, temp, "the argument copy");
                self.emit_with(Inst::Lea(rbp(temp), Reg::Rax), "pass the copy's address");
            }
            self.push_rax();
        }

        // 2. Pad so that %rsp is 16-byte aligned at the `call`, counting
        //    the stack arguments still to be pushed in step 3.
        let padding = (self.depth + stack_args) % 2;
        if padding == 1 {
            self.emit_with(
                Inst::Sub(imm(8), reg(Reg::Rsp)),
                "align the stack for the call",
            );
            self.depth += 1;
        }

        // 3. Copy the stack arguments into place, last one first, so that
        //    the 7th word ends up at 0(%rsp). Each push moves %rsp, so
        //    the offset of the original copy grows as we go.
        let mut pushed = 0;
        let mut index = count;
        while index > ARG_REGISTERS.len() {
            index -= 1;
            let offset = 8 * (count - 1 - index) + 8 * padding + 8 * pushed;
            self.lines.push(Line {
                inst: Inst::Push(Operand::mem(Reg::Rsp, offset as i64)),
                comment: Some((format!("argument {}", index + 1 - hidden), Gap::Spaces(10))),
            });
            self.depth += 1;
            pushed += 1;
        }

        // 4. Load the register arguments from their pushed copies.
        let in_registers = count.min(ARG_REGISTERS.len());
        for index in 0..in_registers {
            let offset = 8 * (count - 1 - index) + 8 * padding + 8 * stack_args;
            self.emit(Inst::Mov(
                Operand::mem(Reg::Rsp, offset as i64),
                reg(ARG_REGISTERS[index]),
            ));
        }

        self.emit(Inst::Call(format!("_fe_{name}")));

        // 5. Drop the arguments, the padding and the stack-argument copies.
        let dropped = count + padding + stack_args;
        if dropped > 0 {
            self.emit(Inst::Add(imm(8 * dropped as i64), reg(Reg::Rsp)));
            self.depth -= dropped;
        }
        Ok(())
    }

    /// Calls a runtime routine with the value in %rax as its argument,
    /// keeping the stack aligned for the call like `call` does.
    fn call_routine(&mut self, routine: Routine) {
        if !self.used_routines.contains(&routine) {
            self.used_routines.push(routine);
        }
        self.emit(Inst::Mov(reg(Reg::Rax), reg(Reg::Rdi)));
        let padding = self.depth % 2 == 1;
        if padding {
            self.emit_with(
                Inst::Sub(imm(8), reg(Reg::Rsp)),
                "align the stack for the call",
            );
        }
        self.emit(Inst::Call(routine.symbol().to_string()));
        if padding {
            self.emit(Inst::Add(imm(8), reg(Reg::Rsp)));
        }
    }

    fn binary(&mut self, op: BinaryOp, lhs: &Expr, rhs: &Expr) -> Result<(), CompileError> {
        // `&&` and `||` short-circuit: the right side runs only if the left
        // side doesn't decide the result. Both sides are 0 or 1, so the
        // result is whichever side ran last.
        if op == BinaryOp::And || op == BinaryOp::Or {
            let end = self.new_label(if op == BinaryOp::And {
                "and_end"
            } else {
                "or_end"
            });
            self.expr(lhs)?;
            self.emit(Inst::Test(reg(Reg::Rax), reg(Reg::Rax)));
            // (These two comments keep their original spacing.)
            if op == BinaryOp::And {
                self.lines.push(Line {
                    inst: Inst::Jcc(Cond::E, end.clone()),
                    comment: Some(("false && _ is false".to_string(), Gap::Spaces(15))),
                });
            } else {
                self.lines.push(Line {
                    inst: Inst::Jcc(Cond::Ne, end.clone()),
                    comment: Some(("true || _ is true".to_string(), Gap::Spaces(14))),
                });
            }
            self.expr(rhs)?;
            self.emit_label(&end);
            return Ok(());
        }

        // At -O1, a right operand that is a small literal or a scalar local
        // is used in place, as an immediate or a memory operand, instead
        // of being pushed and popped through %rdi. Reading the local after
        // evaluating the left side is still the right order: in
        // `{ x = 5; 1 } + x`, the right side sees x = 5.
        if let Some(operand) = self.simple_operand(rhs) {
            self.expr(lhs)?;
            self.binary_with_operand(op, rhs, operand);
            return Ok(());
        }

        // Left operand in %rax, right operand in %rdi.
        self.expr(lhs)?;
        self.push_rax();
        self.expr(rhs)?;
        self.emit(Inst::Mov(reg(Reg::Rax), reg(Reg::Rdi)));
        self.pop(Reg::Rax);

        let rdi = reg(Reg::Rdi);
        let rax = reg(Reg::Rax);
        match op {
            // Rust's release-mode semantics: + - * wrap on overflow.
            BinaryOp::Add => self.emit(Inst::Add(rdi, rax)),
            BinaryOp::Sub => self.emit(Inst::Sub(rdi, rax)),
            BinaryOp::Mul => self.emit(Inst::Imul(rdi, rax)),
            BinaryOp::Div | BinaryOp::Rem => self.division(op),
            BinaryOp::Eq
            | BinaryOp::Ne
            | BinaryOp::Lt
            | BinaryOp::Le
            | BinaryOp::Gt
            | BinaryOp::Ge => self.compare(comparison_cond(op)),
            BinaryOp::And | BinaryOp::Or => unreachable!("handled above"),
        }
        Ok(())
    }

    /// %rax = (%rax <cond> %rdi) as 0 or 1, with signed comparisons.
    fn compare(&mut self, cond: Cond) {
        self.compare_with(cond, reg(Reg::Rdi));
    }

    /// %rax = (%rax <cond> operand) as 0 or 1, with signed comparisons.
    fn compare_with(&mut self, cond: Cond, operand: Operand) {
        self.emit(Inst::Cmp(operand, reg(Reg::Rax)));
        self.emit(Inst::Setcc(cond, Reg::Al));
        self.emit(Inst::Movzb(Reg::Al, Reg::Rax));
    }

    /// At -O1, an operand that can be used directly in an instruction
    /// instead of being evaluated into a register: an immediate for a
    /// literal that fits in 32 bits, or the slot of a scalar local.
    /// Evaluating either has no effects, so it can happen at any time.
    fn simple_operand(&self, expr: &Expr) -> Option<Operand> {
        if self.options.opt_level == 0 {
            return None;
        }
        match expr.kind {
            ExprKind::IntLit(value) if fits_in_32_bits(value) => Some(imm(value)),
            ExprKind::BoolLit(value) => Some(imm(if value { 1 } else { 0 })),
            ExprKind::Local(id) if expr.ty == Ty::I64 || expr.ty == Ty::Bool => Some(self.slot(id)),
            _ => None,
        }
    }

    /// `%rax = %rax op operand`, where `operand` is `rhs` as returned by
    /// `simple_operand`. Pushes nothing, so `depth` doesn't change.
    fn binary_with_operand(&mut self, op: BinaryOp, rhs: &Expr, operand: Operand) {
        let rax = reg(Reg::Rax);
        match op {
            BinaryOp::Add => self.emit(Inst::Add(operand, rax)),
            BinaryOp::Sub => self.emit(Inst::Sub(operand, rax)),
            BinaryOp::Mul => self.emit(Inst::Imul(operand, rax)),
            BinaryOp::Div | BinaryOp::Rem => {
                // `idiv` needs its divisor in a register or memory, not an
                // immediate.
                self.emit(Inst::Mov(operand, reg(Reg::Rdi)));
                match rhs.kind {
                    // A literal other than 0 and -1 can't make it panic,
                    // so the checks can go.
                    ExprKind::IntLit(divisor) if divisor != 0 && divisor != -1 => {
                        self.emit_with(Inst::Cqo, "sign-extend %rax into %rdx:%rax");
                        self.emit_with(
                            Inst::Idiv(reg(Reg::Rdi)),
                            format!("divisor {divisor}: can't panic"),
                        );
                        if op == BinaryOp::Rem {
                            self.emit(Inst::Mov(reg(Reg::Rdx), reg(Reg::Rax)));
                        }
                    }
                    _ => self.division(op),
                }
            }
            BinaryOp::Eq
            | BinaryOp::Ne
            | BinaryOp::Lt
            | BinaryOp::Le
            | BinaryOp::Gt
            | BinaryOp::Ge => self.compare_with(comparison_cond(op), operand),
            BinaryOp::And | BinaryOp::Or => {
                unreachable!("short-circuit operators are handled apart")
            }
        }
    }

    /// %rax = %rax / %rdi or %rax % %rdi, truncating toward zero like Rust.
    ///
    /// `idiv` traps (SIGFPE) on a zero divisor and on i64::MIN / -1, whose
    /// result does not fit. Rust panics in both cases, even in release
    /// builds, so we check first and call the matching panic.
    fn division(&mut self, op: BinaryOp) {
        let (by_zero, overflow) = if op == BinaryOp::Div {
            (Panic::DivideByZero, Panic::DivideOverflow)
        } else {
            (Panic::RemainderByZero, Panic::RemainderOverflow)
        };
        let ok = self.new_label("div_ok");
        self.emit(Inst::Test(reg(Reg::Rdi), reg(Reg::Rdi)));
        self.emit_panic_jump(Cond::Z, by_zero);
        self.emit(Inst::Cmp(imm(-1), reg(Reg::Rdi)));
        self.emit(Inst::Jcc(Cond::Ne, ok.clone()));
        self.emit(Inst::Movabs(imm(i64::MIN), Reg::Rcx));
        self.emit(Inst::Cmp(reg(Reg::Rcx), reg(Reg::Rax)));
        self.emit_panic_jump(Cond::E, overflow);
        self.emit_label(&ok);
        self.emit_with(Inst::Cqo, "sign-extend %rax into %rdx:%rax");
        self.emit_with(
            Inst::Idiv(reg(Reg::Rdi)),
            "quotient in %rax, remainder in %rdx",
        );
        if op == BinaryOp::Rem {
            self.emit(Inst::Mov(reg(Reg::Rdx), reg(Reg::Rax)));
        }
    }

    /// `movq` takes a sign-extended 32-bit immediate; larger values need
    /// `movabsq`.
    fn load_immediate(&mut self, value: i64) {
        if fits_in_32_bits(value) {
            self.emit(Inst::Mov(imm(value), reg(Reg::Rax)));
        } else {
            self.emit(Inst::Movabs(imm(value), Reg::Rax));
        }
    }
}

/// The condition under which comparison `op` is true.
fn comparison_cond(op: BinaryOp) -> Cond {
    match op {
        BinaryOp::Eq => Cond::E,
        BinaryOp::Ne => Cond::Ne,
        BinaryOp::Lt => Cond::L,
        BinaryOp::Le => Cond::Le,
        BinaryOp::Gt => Cond::G,
        BinaryOp::Ge => Cond::Ge,
        _ => unreachable!("not a comparison: {op:?}"),
    }
}

/// Can `value` be an instruction's immediate operand? Most x86-64
/// instructions take a 32-bit immediate, sign-extended to 64 bits.
fn fits_in_32_bits(value: i64) -> bool {
    value >= i32::MIN as i64 && value <= i32::MAX as i64
}

/// System V integer argument registers, in order.
const ARG_REGISTERS: [Reg; 6] = [Reg::Rdi, Reg::Rsi, Reg::Rdx, Reg::Rcx, Reg::R8, Reg::R9];

/// With `--debug-checks`, `_start` puts these in the callee-saved
/// registers before calling main, and checks them after.
const CANARIES: [(Reg, u64); 5] = [
    (Reg::Rbx, 0xCA11_EE5A_7ED0_00B0),
    (Reg::R12, 0xCA11_EE5A_7ED0_0012),
    (Reg::R13, 0xCA11_EE5A_7ED0_0013),
    (Reg::R14, 0xCA11_EE5A_7ED0_0014),
    (Reg::R15, 0xCA11_EE5A_7ED0_0015),
];

/// What `--debug-checks` fills dead frames with.
const POISON: u64 = 0xDEAD_BEEF_DEAD_BEEF;

const PANIC_PREFIX: &str = "thread 'main' panicked: ";

fn round_up_to_16(bytes: usize) -> usize {
    bytes.next_multiple_of(16)
}

/// Escapes text for an `.ascii` directive.
fn escape(text: &str) -> String {
    let mut out = String::new();
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            _ => out.push(ch),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer::tokenize;
    use crate::parser::parse_program;
    use crate::typeck::check_program;

    fn compile(source: &str) -> Result<String, CompileError> {
        let tokens = tokenize(source).unwrap();
        let ast = parse_program(&tokens).unwrap();
        let hir = check_program(&ast).unwrap();
        generate(&hir, source, Options::default())
    }

    fn asm(source: &str) -> String {
        compile(source).expect("codegen should succeed")
    }

    /// Code generation alone at -O1 (no folding, so literal operands stay).
    fn asm_o1(source: &str) -> String {
        let tokens = tokenize(source).unwrap();
        let hir = check_program(&parse_program(&tokens).unwrap()).unwrap();
        let options = Options {
            opt_level: 1,
            ..Options::default()
        };
        generate(&hir, source, options).unwrap()
    }

    /// The instructions of `_fe_<name>`, without comments, from its label
    /// up to its `ret`.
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
            let text = match line.find('#') {
                Some(hash) => line[..hash].trim(),
                None => line.trim(),
            };
            if !text.is_empty() {
                lines.push(text.to_string());
            }
            if text == "ret" {
                break;
            }
        }
        lines
    }

    #[test]
    fn functions_are_mangled() {
        let out = asm("fn start() {}\nfn main() { start() }");
        assert!(out.contains("\n_fe_start:\n"));
        assert!(out.contains("call _fe_start\n"));
        assert!(out.contains("\n_start:\n"));
        assert!(out.contains("\n_fe.panic:\n"));
    }

    #[test]
    fn every_label_is_defined_once() {
        let out = asm(include_str!("../tests/run/nested_if.rs"));
        let mut labels: Vec<&str> = Vec::new();
        for line in out.lines() {
            if let Some(label) = line.strip_suffix(':') {
                assert!(!labels.contains(&label), "label {label} defined twice");
                labels.push(label);
            }
        }
        assert!(labels.len() > 10);
    }

    #[test]
    fn panic_stubs_are_emitted_only_when_used() {
        let out = asm("fn main() -> i64 { 1 + 2 }");
        assert!(!out.contains(".L.panic.divide_by_zero"));
        let out = asm("fn main() -> i64 { 7 / 2 }");
        assert!(out.contains("\n.L.panic.divide_by_zero:\n"));
        assert!(out.contains("\n.L.panic.divide_overflow:\n"));
        assert!(!out.contains(".L.panic.remainder_by_zero"));
        assert!(out.contains(".ascii \"attempt to divide by zero\""));
    }

    #[test]
    fn large_immediates_use_movabs() {
        let out = asm("fn main() -> i64 { let a = 2147483647; let b = 2147483648; 0 }");
        assert!(out.contains("movq $2147483647, %rax"));
        assert!(out.contains("movabsq $2147483648, %rax"));
    }

    #[test]
    fn unit_main_exits_with_zero() {
        let out = asm("fn main() {}");
        assert!(out.contains("xorq %rdi, %rdi"));
        let out = asm("fn main() -> i64 { 3 }");
        assert!(out.contains("andq $0xff, %rdi"));
    }

    #[test]
    fn frame_size_is_rounded_to_16_bytes() {
        let out = asm("fn main() { let a = 1; }");
        assert!(out.contains("subq $16, %rsp"));
        let out = asm("fn main() { let a = 1; let b = 2; let c = 3; }");
        assert!(out.contains("subq $32, %rsp"));
        let out = asm("fn main() {}");
        assert!(!out.contains("subq $0"));
    }

    #[test]
    fn source_comments_and_signatures() {
        let out = asm("fn add(a: i64, b: bool) -> i64 {\n    a\n}\nfn main() {}");
        assert!(out.contains("# fn add(a: i64, b: bool) -> i64\n"));
        assert!(out.contains("    # 2:5: a\n"));
    }

    #[test]
    fn debug_checks_poison_the_whole_frame() {
        let source = "fn main() -> i64 { let a = 1; let b = 2; let c = 3; a }";
        let tokens = tokenize(source).unwrap();
        let hir = check_program(&parse_program(&tokens).unwrap()).unwrap();
        let options = Options {
            debug_checks: true,
            ..Options::default()
        };
        let out = generate(&hir, source, options).unwrap();
        // 3 locals: a 32-byte frame, poisoned word by word after the body.
        let expected = "\
    # poison the frame: 32 bytes
    movabsq $0xdeadbeefdeadbeef, %r11
    movq %r11, -8(%rbp)
    movq %r11, -16(%rbp)
    movq %r11, -24(%rbp)
    movq %r11, -32(%rbp)
    movq %rbp, %rsp
";
        assert!(out.contains(expected), "{out}");
        assert!(out.contains("testq $15, %rsp\n"));
        // Without the option, neither check is emitted.
        assert!(!asm(source).contains("0xdeadbeef"));
        assert!(!asm(source).contains("testq $15"));
    }

    #[test]
    fn debug_checks_put_canaries_in_callee_saved_registers() {
        let source = "fn main() -> i64 { 3 }";
        let tokens = tokenize(source).unwrap();
        let hir = check_program(&parse_program(&tokens).unwrap()).unwrap();
        let options = Options {
            debug_checks: true,
            ..Options::default()
        };
        let out = generate(&hir, source, options).unwrap();
        for (register, canary) in CANARIES {
            let set = format!("movabsq ${canary:#x}, {}", register.name());
            assert!(out.contains(&set), "{set}\n{out}");
            let check = format!(
                "    movabsq ${canary:#x}, %r11\n    cmpq %r11, {}\n    jne .L.panic.callee_saved_clobbered\n",
                register.name()
            );
            assert!(out.contains(&check), "{check}\n{out}");
        }
        assert!(out.contains(".L.msg.callee_saved_clobbered:"));
        assert!(!asm(source).contains("callee_saved"));
    }

    #[test]
    fn o1_uses_immediate_and_memory_operands() {
        let source = "fn g(a: i64, b: i64) -> i64 { (a + 2) * 3 - b }\nfn main() {}";
        let body = body_of(&asm_o1(source), "g");
        let expected = [
            "movq -8(%rbp), %rax",
            "addq $2, %rax",
            "imulq $3, %rax",
            "subq -16(%rbp), %rax",
        ];
        for line in expected {
            assert!(
                body.contains(&line.to_string()),
                "{line} missing in {body:#?}"
            );
        }
        assert!(!body.contains(&"pushq %rax".to_string()));
        // -O0 still pushes and pops.
        assert!(body_of(&asm(source), "g").contains(&"pushq %rax".to_string()));
    }

    #[test]
    fn o1_compares_against_operands() {
        let source = "fn g(a: i64, b: i64) -> bool { a < b }\nfn main() {}";
        let body = body_of(&asm_o1(source), "g");
        assert!(
            body.contains(&"cmpq -16(%rbp), %rax".to_string()),
            "{body:#?}"
        );
        assert!(body.contains(&"setl %al".to_string()));
    }

    #[test]
    fn o1_division_by_a_safe_literal_needs_no_checks() {
        let out = asm_o1("fn main() -> i64 { let a = 7; a / 2 + a % 3 }");
        assert!(out.contains("movq $2, %rdi\n"));
        assert!(out.contains("movq $3, %rdi\n"));
        assert!(!out.contains(".L.panic.divide_by_zero"));
        // A divisor of -1 can overflow, and a local can be anything.
        let out = asm_o1("fn main() -> i64 { let a = 7; a / -1 }");
        assert!(out.contains(".L.panic.divide_overflow"));
        let out = asm_o1("fn main() -> i64 { let a = 7; let b = 2; a % b }");
        assert!(out.contains("movq -16(%rbp), %rdi\n"));
        assert!(out.contains(".L.panic.remainder_by_zero"));
    }

    #[test]
    fn o1_large_literals_are_not_immediates() {
        // 2^31 doesn't fit in a sign-extended 32-bit immediate.
        let body = body_of(
            &asm_o1("fn g(a: i64) -> i64 { a + 2147483648 }\nfn main() {}"),
            "g",
        );
        assert!(
            body.contains(&"movabsq $2147483648, %rax".to_string()),
            "{body:#?}"
        );
        assert!(body.contains(&"addq %rdi, %rax".to_string()));
    }

    #[test]
    fn o1_fuses_compares_into_branches() {
        let source = "fn g(a: i64, b: i64) -> i64 { if a < b { 1 } else { 2 } }\nfn main() {}";
        let body = body_of(&asm_o1(source), "g");
        // Jump to the else branch when a < b is false: jge.
        let position = body.iter().position(|line| line == "cmpq -16(%rbp), %rax");
        let position = position.expect("a fused compare");
        assert_eq!(body[position + 1], "jge .L.else.0");
        assert!(
            !body.iter().any(|line| line.starts_with("set")),
            "{body:#?}"
        );
    }

    #[test]
    fn o1_and_or_become_jump_chains() {
        let source = "fn g(a: i64, b: i64) -> i64 {\n\
             if a < 1 && b > 2 { 1 } else { 2 }\n\
             }\n\
             fn h(a: i64, b: i64) -> i64 {\n\
             if a == 1 || !(b != 2) { 1 } else { 2 }\n\
             }\n\
             fn main() {}";
        let out = asm_o1(source);
        // &&: either side false jumps to the else branch.
        let g = body_of(&out, "g");
        let expected = [
            "cmpq $1, %rax",
            "jge .L.else.0",
            "cmpq $2, %rax",
            "jle .L.else.0",
        ];
        for line in expected {
            assert!(g.contains(&line.to_string()), "{line} missing in {g:#?}");
        }
        // ||: a true left side skips the right side; `!` flips the jump.
        let h = body_of(&out, "h");
        let expected = [
            "cmpq $1, %rax",
            "je .L.or_skip.2",
            "cmpq $2, %rax",
            // !(b != 2) is false exactly when b != 2.
            "jne .L.else.1",
            ".L.or_skip.2:",
        ];
        for line in expected {
            assert!(h.contains(&line.to_string()), "{line} missing in {h:#?}");
        }
        for body in [g, h] {
            assert!(
                !body
                    .iter()
                    .any(|line| line.starts_with("set") || line.starts_with("movzbq"))
            );
        }
    }

    #[test]
    fn struct_returns_take_a_hidden_pointer_in_rdi() {
        let out = asm("struct P { x: i64, y: i64 }\n\
             fn f(a: i64) -> P { P { x: a, y: 2 } }\n\
             fn main() -> i64 { f(1).y }");
        // The callee saves %rdi, and finds `a` one register later.
        assert!(out.contains("movq %rdi, -8(%rbp)        # hidden return pointer\n"));
        assert!(out.contains("movq %rsi, -16(%rbp)       # parameter a\n"));
        // It copies the result through the pointer and returns it.
        assert!(out.contains("movq -8(%rbp), %rdx        # hidden return pointer\n"));
        assert!(out.contains("movq %rdx, %rax\n"));
        // The caller passes its temp as the first word.
        assert!(out.contains("leaq -16(%rbp), %rax       # hidden return pointer\n"));
    }

    #[test]
    fn hidden_pointer_moves_the_sixth_argument_to_the_stack() {
        let out = asm("struct P { x: i64 }\n\
             fn f(a: i64, b: i64, c: i64, d: i64, e: i64, g: i64) -> P { P { x: g } }\n\
             fn main() -> i64 { f(1, 2, 3, 4, 5, 6).x }");
        assert!(out.contains("movq 16(%rbp), %rax        # parameter g\n"));
        assert!(out.contains("# argument 6\n"));
    }
}
