//! HIR: the typed tree produced by the type checker and consumed by code
//! generation.
//!
//! It has the same statement and expression shapes as the AST, with names
//! resolved and every expression annotated with its type:
//!
//! - Variables are `LocalId`s. Each `let` and each parameter gets a fresh
//!   one, so shadowing is just a new local.
//! - Calls refer to a `FnId`, field accesses to a field index, and struct
//!   literals to a `StructId`.
//!
//! Nothing is desugared yet.

use crate::ast::{BinaryOp, UnaryOp};
use crate::span::Span;
use crate::types::{StructId, Ty};

/// Index of a function in `Program::fns`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FnId(pub usize);

/// Index of a local in its function's `FnDef::locals`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LocalId(pub usize);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Program {
    /// Indexed by `StructId`.
    pub structs: Vec<StructDef>,
    /// Indexed by `FnId`.
    pub fns: Vec<FnDef>,
    /// The entry point. Its return value (`i64`, or `()` meaning 0) is the
    /// process exit status.
    pub main: FnId,
    pub span: Span,
}

impl Program {
    /// Struct names indexed by `StructId`, for `Ty::display`.
    pub fn struct_names(&self) -> Vec<String> {
        let mut names = Vec::new();
        for def in &self.structs {
            names.push(def.name.clone());
        }
        names
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StructDef {
    pub name: String,
    /// In declaration order. A field index refers to this list.
    pub fields: Vec<FieldDef>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldDef {
    pub name: String,
    pub ty: Ty,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FnDef {
    pub name: String,
    /// The parameters, in order. They are always the first locals:
    /// `params[i] == LocalId(i)`.
    pub params: Vec<LocalId>,
    pub ret_ty: Ty,
    /// Every local of the function, parameters included, indexed by
    /// `LocalId`.
    pub locals: Vec<Local>,
    pub body: Block,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Local {
    pub name: String,
    pub ty: Ty,
    pub mutable: bool,
    /// Where the name is bound: the parameter or `let` name.
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    pub stmts: Vec<Stmt>,
    pub tail: Option<Box<Expr>>,
    /// The tail's type, `()` without a tail, or `!` if any statement
    /// diverges.
    pub ty: Ty,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stmt {
    pub kind: StmtKind,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StmtKind {
    Let { local: LocalId, init: Expr },
    Expr { expr: Expr, has_semicolon: bool },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Expr {
    pub kind: ExprKind,
    pub ty: Ty,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExprKind {
    IntLit(i64),
    BoolLit(bool),
    UnitLit,
    Local(LocalId),
    Unary {
        op: UnaryOp,
        expr: Box<Expr>,
    },
    Binary {
        op: BinaryOp,
        lhs: Box<Expr>,
        rhs: Box<Expr>,
    },
    /// The target is a `Local`, or a chain of `Field`s rooted at one.
    Assign {
        target: Box<Expr>,
        value: Box<Expr>,
    },
    Call {
        func: FnId,
        args: Vec<Expr>,
    },
    /// The builtin `print(x)`: writes an `i64` in decimal, or a `bool` as
    /// `true` or `false`, then a newline, to stdout. Its type is `()`.
    Print(Box<Expr>),
    Field {
        base: Box<Expr>,
        /// Index into the base struct's `StructDef::fields`.
        index: usize,
    },
    StructLit {
        id: StructId,
        /// One value per field, in declaration order.
        fields: Vec<Expr>,
        /// The field indices in the order they were written in the source.
        /// Field values must be evaluated in this order, since they can
        /// have effects (assignments, `return`, `break`).
        eval_order: Vec<usize>,
    },
    If {
        cond: Box<Expr>,
        then_block: Block,
        else_branch: Option<ElseBranch>,
    },
    While {
        cond: Box<Expr>,
        body: Block,
    },
    Loop {
        body: Block,
    },
    Break,
    Return(Option<Box<Expr>>),
    Block(Block),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ElseBranch {
    Block(Block),
    /// `else if ...`: always an `ExprKind::If`.
    If(Box<Expr>),
}
