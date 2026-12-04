//! Pretty-prints an AST as an indented tree, for `ferrite --ast`.
//!
//! One node per line, children indented two spaces, each line ending with
//! the node's `[line:column]`. When a child plays a specific role in its
//! parent (an `if` condition, a block's tail expression, ...), the role is
//! written before it, as in `cond: Binary < [5:8]`.
//!
//! ```text
//! Fn fib [1:1]
//!   Param n: i64 [1:8]
//!   ReturnType i64 [1:19]
//!   body: Block [1:23]
//!     tail: Ident n [2:5]
//! ```

use crate::ast::{Block, ElseBranch, Expr, ExprKind, Item, Program, Stmt, StmtKind};
use crate::ast::{Type, TypeKind};
use crate::span::{LineIndex, Span};

/// Renders `program` as a tree. `source` is the text it was parsed from,
/// used to turn spans into line and column numbers.
pub fn print_program(program: &Program, source: &str) -> String {
    let mut printer = Printer {
        index: LineIndex::new(source),
        out: String::new(),
        depth: 0,
    };
    printer.program(program);
    printer.out
}

struct Printer<'a> {
    index: LineIndex<'a>,
    out: String,
    /// Current indentation level, in steps of two spaces.
    depth: usize,
}

impl Printer<'_> {
    /// Writes one line: indentation, `role`, `label`, then the position of
    /// the start of `span`.
    fn line(&mut self, role: &str, label: &str, span: Span) {
        let (line, column) = self.index.line_col(span.start);
        for _ in 0..self.depth {
            self.out.push_str("  ");
        }
        self.out.push_str(role);
        self.out.push_str(label);
        self.out.push_str(&format!(" [{line}:{column}]\n"));
    }

    fn indent(&mut self) {
        self.depth += 1;
    }

    fn dedent(&mut self) {
        self.depth -= 1;
    }

    fn program(&mut self, program: &Program) {
        self.line("", "Program", program.span);
        self.indent();
        for item in &program.items {
            self.item(item);
        }
        self.dedent();
    }

    fn item(&mut self, item: &Item) {
        match item {
            Item::Fn(decl) => {
                self.line("", &format!("Fn {}", decl.name.text), decl.span);
                self.indent();
                for param in &decl.params {
                    let label = format!("Param {}: {}", param.name.text, type_text(&param.ty));
                    self.line("", &label, param.span);
                }
                if let Some(ret_ty) = &decl.ret_ty {
                    let label = format!("ReturnType {}", type_text(ret_ty));
                    self.line("", &label, ret_ty.span);
                }
                self.block("body: ", &decl.body);
                self.dedent();
            }
            Item::Struct(decl) => {
                self.line("", &format!("Struct {}", decl.name.text), decl.span);
                self.indent();
                for field in &decl.fields {
                    let label = format!("Field {}: {}", field.name.text, type_text(&field.ty));
                    self.line("", &label, field.span);
                }
                self.dedent();
            }
        }
    }

    fn block(&mut self, role: &str, block: &Block) {
        self.line(role, "Block", block.span);
        self.indent();
        for stmt in &block.stmts {
            self.stmt(stmt);
        }
        if let Some(tail) = &block.tail {
            self.expr("tail: ", tail);
        }
        self.dedent();
    }

    fn stmt(&mut self, stmt: &Stmt) {
        match &stmt.kind {
            StmtKind::Let {
                name,
                mutable,
                ty,
                init,
            } => {
                let mut label = String::from("Let ");
                if *mutable {
                    label.push_str("mut ");
                }
                label.push_str(&name.text);
                if let Some(ty) = ty {
                    label.push_str(": ");
                    label.push_str(&type_text(ty));
                }
                self.line("", &label, stmt.span);
                self.indent();
                self.expr("init: ", init);
                self.dedent();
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
                self.indent();
                self.expr("", expr);
                self.dedent();
            }
        }
    }

    fn expr(&mut self, role: &str, expr: &Expr) {
        match &expr.kind {
            ExprKind::IntLit(value) => {
                self.line(role, &format!("Int {value}"), expr.span);
            }
            ExprKind::BoolLit(value) => {
                self.line(role, &format!("Bool {value}"), expr.span);
            }
            ExprKind::UnitLit => {
                self.line(role, "Unit", expr.span);
            }
            ExprKind::Ident(name) => {
                self.line(role, &format!("Ident {name}"), expr.span);
            }
            ExprKind::Unary { op, expr: operand } => {
                self.line(role, &format!("Unary {}", op.symbol()), expr.span);
                self.indent();
                self.expr("", operand);
                self.dedent();
            }
            ExprKind::Binary { op, lhs, rhs } => {
                self.line(role, &format!("Binary {}", op.symbol()), expr.span);
                self.indent();
                self.expr("", lhs);
                self.expr("", rhs);
                self.dedent();
            }
            ExprKind::Assign { target, value } => {
                self.line(role, "Assign", expr.span);
                self.indent();
                self.expr("target: ", target);
                self.expr("value: ", value);
                self.dedent();
            }
            ExprKind::Call { callee, args } => {
                self.line(role, &format!("Call {}", callee.text), expr.span);
                self.indent();
                for arg in args {
                    self.expr("", arg);
                }
                self.dedent();
            }
            ExprKind::Field { base, field } => {
                self.line(role, &format!("FieldAccess {}", field.text), expr.span);
                self.indent();
                self.expr("", base);
                self.dedent();
            }
            ExprKind::StructLit { name, fields } => {
                self.line(role, &format!("StructLit {}", name.text), expr.span);
                self.indent();
                for (field_name, value) in fields {
                    let field_role = format!("{}: ", field_name.text);
                    self.expr(&field_role, value);
                }
                self.dedent();
            }
            ExprKind::If {
                cond,
                then_block,
                else_branch,
            } => {
                self.line(role, "If", expr.span);
                self.indent();
                self.expr("cond: ", cond);
                self.block("then: ", then_block);
                match else_branch {
                    Some(ElseBranch::Block(block)) => self.block("else: ", block),
                    Some(ElseBranch::If(else_if)) => self.expr("else: ", else_if),
                    None => {}
                }
                self.dedent();
            }
            ExprKind::While { cond, body } => {
                self.line(role, "While", expr.span);
                self.indent();
                self.expr("cond: ", cond);
                self.block("body: ", body);
                self.dedent();
            }
            ExprKind::Loop { body } => {
                self.line(role, "Loop", expr.span);
                self.indent();
                self.block("body: ", body);
                self.dedent();
            }
            ExprKind::Break => {
                self.line(role, "Break", expr.span);
            }
            ExprKind::Return(value) => {
                self.line(role, "Return", expr.span);
                if let Some(value) = value {
                    self.indent();
                    self.expr("", value);
                    self.dedent();
                }
            }
            ExprKind::Block(block) => {
                self.block(role, block);
            }
        }
    }
}

fn type_text(ty: &Type) -> String {
    match &ty.kind {
        TypeKind::Named(name) => name.clone(),
        TypeKind::Unit => String::from("()"),
    }
}
