//! Abstract syntax tree.
//!
//! Every node carries the `Span` of the source text it came from, so later
//! phases (type checking, code generation) can point errors at exactly the
//! right place. Names also carry their own span, separate from the span of
//! the node that contains them, so that "unknown field `z`" can underline
//! just the `z`.

use crate::span::Span;

/// A whole source file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Program {
    pub items: Vec<Item>,
    pub span: Span,
}

/// A top-level declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Item {
    Fn(FnDecl),
    Struct(StructDecl),
}

impl Item {
    pub fn span(&self) -> Span {
        match self {
            Item::Fn(decl) => decl.span,
            Item::Struct(decl) => decl.span,
        }
    }
}

/// An identifier together with where it appears.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Name {
    pub text: String,
    pub span: Span,
}

/// `fn name(params) -> ret_ty { body }`
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FnDecl {
    pub name: Name,
    pub params: Vec<Param>,
    /// `None` when there is no `-> Type`; the function then returns `()`.
    pub ret_ty: Option<Type>,
    pub body: Block,
    pub span: Span,
}

/// `name: ty` in a function's parameter list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Param {
    pub name: Name,
    pub ty: Type,
    pub span: Span,
}

/// `struct Name { fields }`
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StructDecl {
    pub name: Name,
    pub fields: Vec<Field>,
    pub span: Span,
}

/// `name: ty` in a struct declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Field {
    pub name: Name,
    pub ty: Type,
    pub span: Span,
}

/// A type as written in the source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Type {
    pub kind: TypeKind,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TypeKind {
    /// `i64`, `bool`, or a struct name. The type checker resolves which.
    Named(String),
    /// `()`
    Unit,
}

/// `{ stmts; tail }`
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    pub stmts: Vec<Stmt>,
    /// The final expression without a trailing `;`, which is the value of
    /// the block. `None` means the block's value is `()`.
    pub tail: Option<Box<Expr>>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stmt {
    pub kind: StmtKind,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StmtKind {
    /// `let [mut] name [: ty] = init;`
    Let {
        name: Name,
        mutable: bool,
        ty: Option<Type>,
        init: Expr,
    },
    /// An expression used as a statement. `has_semicolon` is false only for
    /// block-like expressions (`if`, `while`, `loop`, `{}`) that are not the
    /// last thing in their block, e.g. the `while` in `{ while c {} x }`.
    Expr { expr: Expr, has_semicolon: bool },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Expr {
    pub kind: ExprKind,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExprKind {
    IntLit(i64),
    BoolLit(bool),
    /// `()`
    UnitLit,
    /// A variable reference.
    Ident(String),
    Unary {
        op: UnaryOp,
        expr: Box<Expr>,
    },
    Binary {
        op: BinaryOp,
        lhs: Box<Expr>,
        rhs: Box<Expr>,
    },
    /// `target = value`. The parser guarantees `target` is a variable or a
    /// chain of field accesses rooted at a variable (`a`, `a.b.c`).
    Assign {
        target: Box<Expr>,
        value: Box<Expr>,
    },
    /// `callee(args)`. Only named functions can be called.
    Call {
        callee: Name,
        args: Vec<Expr>,
    },
    /// `base.field`
    Field {
        base: Box<Expr>,
        field: Name,
    },
    /// `Name { field: value, ... }`
    StructLit {
        name: Name,
        fields: Vec<(Name, Expr)>,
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

/// What follows `else`: either a plain block or another `if`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ElseBranch {
    Block(Block),
    /// `else if ...`. The boxed expression is always an `ExprKind::If`.
    If(Box<Expr>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnaryOp {
    /// `-`
    Neg,
    /// `!`
    Not,
}

impl UnaryOp {
    pub fn symbol(self) -> &'static str {
        match self {
            UnaryOp::Neg => "-",
            UnaryOp::Not => "!",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinaryOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
}

impl BinaryOp {
    pub fn symbol(self) -> &'static str {
        match self {
            BinaryOp::Add => "+",
            BinaryOp::Sub => "-",
            BinaryOp::Mul => "*",
            BinaryOp::Div => "/",
            BinaryOp::Rem => "%",
            BinaryOp::Eq => "==",
            BinaryOp::Ne => "!=",
            BinaryOp::Lt => "<",
            BinaryOp::Le => "<=",
            BinaryOp::Gt => ">",
            BinaryOp::Ge => ">=",
            BinaryOp::And => "&&",
            BinaryOp::Or => "||",
        }
    }

    /// Comparisons are non-associative: `a < b < c` is an error.
    pub fn is_comparison(self) -> bool {
        match self {
            BinaryOp::Eq
            | BinaryOp::Ne
            | BinaryOp::Lt
            | BinaryOp::Le
            | BinaryOp::Gt
            | BinaryOp::Ge => true,
            _ => false,
        }
    }
}
