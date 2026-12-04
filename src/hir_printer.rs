//! Pretty-prints the HIR as an indented tree, for `ferrite --hir`.
//!
//! Same layout as `--ast` (see `ast_printer`), with each expression's type
//! after a colon and variables shown as their resolved local, `name#id`:
//!
//! ```text
//! Fn fib -> i64 [4:1]
//!   Param n#0: i64 [4:8]
//!   body: Block : i64 [4:23]
//!     tail: Binary + : i64 [8:9]
//!       Local n#0 : i64 [8:9]
//!       Int 1 : i64 [8:13]
//! ```
//!
//! Each function first lists its locals table: parameters, then every
//! `let`, in the order they were declared.

use crate::hir::StmtKind;
use crate::hir::{Block, ElseBranch, Expr, ExprKind, FnDef, Local, LocalId, Program, Stmt};
use crate::span::{LineIndex, Span};
use crate::types::Ty;

pub fn print_program(program: &Program, source: &str) -> String {
    let mut printer = Printer {
        program,
        struct_names: program.struct_names(),
        index: LineIndex::new(source),
        out: String::new(),
        depth: 0,
        locals: &[],
    };
    printer.program();
    printer.out
}

struct Printer<'a> {
    program: &'a Program,
    struct_names: Vec<String>,
    index: LineIndex<'a>,
    out: String,
    depth: usize,
    /// The locals of the function being printed.
    locals: &'a [Local],
}

impl<'a> Printer<'a> {
    fn line(&mut self, role: &str, label: &str, span: Span) {
        let (line, column) = self.index.line_col(span.start);
        for _ in 0..self.depth {
            self.out.push_str("  ");
        }
        self.out.push_str(role);
        self.out.push_str(label);
        self.out.push_str(&format!(" [{line}:{column}]\n"));
    }

    /// Writes an expression's line: its label followed by ` : type`.
    fn typed_line(&mut self, role: &str, label: &str, ty: Ty, span: Span) {
        let label = format!("{label} : {}", self.ty_name(ty));
        self.line(role, &label, span);
    }

    fn ty_name(&self, ty: Ty) -> String {
        ty.display(&self.struct_names).to_string()
    }

    /// `name#id`, e.g. `n#0`.
    fn local_name(&self, id: LocalId) -> String {
        format!("{}#{}", self.locals[id.0].name, id.0)
    }

    fn program(&mut self) {
        let program = self.program;
        let entry = &program.fns[program.main.0].name;
        self.line("", &format!("Program entry={entry}"), program.span);
        self.depth += 1;
        for def in &program.structs {
            self.line("", &format!("Struct {}", def.name), def.span);
            self.depth += 1;
            for field in &def.fields {
                let label = format!("Field {}: {}", field.name, self.ty_name(field.ty));
                self.line("", &label, field.span);
            }
            self.depth -= 1;
        }
        for def in &program.fns {
            self.function(def);
        }
        self.depth -= 1;
    }

    fn function(&mut self, def: &'a FnDef) {
        self.locals = &def.locals;
        let label = format!("Fn {} -> {}", def.name, self.ty_name(def.ret_ty));
        self.line("", &label, def.span);
        self.depth += 1;
        for (index, local) in def.locals.iter().enumerate() {
            let kind = if index < def.params.len() {
                "Param"
            } else {
                "Local"
            };
            let mutability = if local.mutable { "mut " } else { "" };
            let label = format!(
                "{kind} {mutability}{}: {}",
                self.local_name(LocalId(index)),
                self.ty_name(local.ty)
            );
            self.line("", &label, local.span);
        }
        self.block("body: ", &def.body);
        self.depth -= 1;
    }

    fn block(&mut self, role: &str, block: &Block) {
        self.typed_line(role, "Block", block.ty, block.span);
        self.depth += 1;
        for stmt in &block.stmts {
            self.stmt(stmt);
        }
        if let Some(tail) = &block.tail {
            self.expr("tail: ", tail);
        }
        self.depth -= 1;
    }

    fn stmt(&mut self, stmt: &Stmt) {
        match &stmt.kind {
            StmtKind::Let { local, init } => {
                let mutability = if self.locals[local.0].mutable {
                    "mut "
                } else {
                    ""
                };
                let label = format!("Let {mutability}{}", self.local_name(*local));
                self.line("", &label, stmt.span);
                self.depth += 1;
                self.expr("init: ", init);
                self.depth -= 1;
            }
            StmtKind::Expr {
                expr,
                has_semicolon,
            } => {
                let label = if *has_semicolon {
                    "ExprStmt"
                } else {
                    "ExprStmt (no semicolon)"
                };
                self.line("", label, stmt.span);
                self.depth += 1;
                self.expr("", expr);
                self.depth -= 1;
            }
        }
    }

    fn expr(&mut self, role: &str, expr: &Expr) {
        let ty = expr.ty;
        let span = expr.span;
        match &expr.kind {
            ExprKind::IntLit(value) => self.typed_line(role, &format!("Int {value}"), ty, span),
            ExprKind::BoolLit(value) => self.typed_line(role, &format!("Bool {value}"), ty, span),
            ExprKind::UnitLit => self.typed_line(role, "Unit", ty, span),
            ExprKind::Local(id) => {
                let label = format!("Local {}", self.local_name(*id));
                self.typed_line(role, &label, ty, span);
            }
            ExprKind::Unary { op, expr: operand } => {
                self.typed_line(role, &format!("Unary {}", op.symbol()), ty, span);
                self.depth += 1;
                self.expr("", operand);
                self.depth -= 1;
            }
            ExprKind::Binary { op, lhs, rhs } => {
                self.typed_line(role, &format!("Binary {}", op.symbol()), ty, span);
                self.depth += 1;
                self.expr("", lhs);
                self.expr("", rhs);
                self.depth -= 1;
            }
            ExprKind::Assign { target, value } => {
                self.typed_line(role, "Assign", ty, span);
                self.depth += 1;
                self.expr("target: ", target);
                self.expr("value: ", value);
                self.depth -= 1;
            }
            ExprKind::Call { func, args } => {
                let name = &self.program.fns[func.0].name;
                self.typed_line(role, &format!("Call {name}"), ty, span);
                self.depth += 1;
                for arg in args {
                    self.expr("", arg);
                }
                self.depth -= 1;
            }
            ExprKind::Print(arg) => {
                self.typed_line(role, "Print", ty, span);
                self.depth += 1;
                self.expr("", arg);
                self.depth -= 1;
            }
            ExprKind::Field { base, index } => {
                let Ty::Struct(id) = base.ty else {
                    unreachable!("field access on a non-struct in HIR");
                };
                let field_name = &self.program.structs[id.0].fields[*index].name;
                let label = format!("Field {field_name}#{index}");
                self.typed_line(role, &label, ty, span);
                self.depth += 1;
                self.expr("", base);
                self.depth -= 1;
            }
            ExprKind::StructLit {
                id,
                fields,
                eval_order,
            } => {
                let def = &self.program.structs[id.0];
                let mut label = format!("StructLit {}", def.name);
                // Fields are stored in declaration order; mention the
                // source order only when it differs.
                let mut in_order = true;
                for (position, index) in eval_order.iter().enumerate() {
                    if position != *index {
                        in_order = false;
                    }
                }
                if !in_order {
                    let mut names = Vec::new();
                    for index in eval_order {
                        names.push(def.fields[*index].name.clone());
                    }
                    label.push_str(&format!(" (evaluated as {})", names.join(", ")));
                }
                self.typed_line(role, &label, ty, span);
                self.depth += 1;
                for (index, value) in fields.iter().enumerate() {
                    let field_role = format!("{}: ", def.fields[index].name);
                    self.expr(&field_role, value);
                }
                self.depth -= 1;
            }
            ExprKind::If {
                cond,
                then_block,
                else_branch,
            } => {
                self.typed_line(role, "If", ty, span);
                self.depth += 1;
                self.expr("cond: ", cond);
                self.block("then: ", then_block);
                match else_branch {
                    Some(ElseBranch::Block(block)) => self.block("else: ", block),
                    Some(ElseBranch::If(else_if)) => self.expr("else: ", else_if),
                    None => {}
                }
                self.depth -= 1;
            }
            ExprKind::While { cond, body } => {
                self.typed_line(role, "While", ty, span);
                self.depth += 1;
                self.expr("cond: ", cond);
                self.block("body: ", body);
                self.depth -= 1;
            }
            ExprKind::Loop { body } => {
                self.typed_line(role, "Loop", ty, span);
                self.depth += 1;
                self.block("body: ", body);
                self.depth -= 1;
            }
            ExprKind::Break => self.typed_line(role, "Break", ty, span),
            ExprKind::Return(value) => {
                self.typed_line(role, "Return", ty, span);
                if let Some(value) = value {
                    self.depth += 1;
                    self.expr("", value);
                    self.depth -= 1;
                }
            }
            ExprKind::Block(block) => self.block(role, block),
        }
    }
}
