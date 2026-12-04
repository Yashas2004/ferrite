//! Name resolution and type checking: AST -> HIR.
//!
//! Runs in two passes:
//!
//! 1. Collect declarations. Every struct and function signature is resolved
//!    up front, so bodies can refer to structs and functions declared later
//!    in the file. This pass also rejects duplicate names, unknown types,
//!    structs that contain themselves by value, and a missing or malformed
//!    `main`.
//! 2. Check each function body, resolving variables to locals and computing
//!    the type of every expression.
//!
//! Like the parser, the checker stops at the first error.

use std::collections::HashMap;

use crate::ast;
use crate::error::CompileError;
use crate::hir::{self, FnId};
use crate::span::Span;
use crate::types::{StructId, Ty};

/// Type-checks a parsed program and lowers it to HIR.
pub fn check_program(program: &ast::Program) -> Result<hir::Program, CompileError> {
    let decls = collect_declarations(program)?;
    check_recursive_structs(&decls)?;
    let main = check_main(&decls, program)?;

    let mut fns = Vec::new();
    for index in 0..decls.fns.len() {
        let checker = FnChecker::new(&decls, FnId(index));
        fns.push(checker.check()?);
    }

    Ok(hir::Program {
        structs: decls.structs,
        fns,
        main,
        span: program.span,
    })
}

// ---- Pass 1: declarations ---------------------------------------------

/// Everything known about the program's items before any body is checked.
struct Declarations<'a> {
    /// Indexed by `StructId`.
    structs: Vec<hir::StructDef>,
    /// The AST of each struct, indexed by `StructId`.
    struct_decls: Vec<&'a ast::StructDecl>,
    struct_ids: HashMap<String, StructId>,
    /// Struct names indexed by `StructId`, for printing types.
    struct_names: Vec<String>,
    /// Indexed by `FnId`.
    fns: Vec<FnSig<'a>>,
    fn_ids: HashMap<String, FnId>,
}

/// A function's resolved signature, plus its AST for the body and for
/// pointing errors at the declaration.
struct FnSig<'a> {
    decl: &'a ast::FnDecl,
    param_tys: Vec<Ty>,
    ret_ty: Ty,
}

impl Declarations<'_> {
    /// Resolves a type written in the source.
    fn resolve_type(&self, ty: &ast::Type) -> Result<Ty, CompileError> {
        match &ty.kind {
            ast::TypeKind::Unit => Ok(Ty::Unit),
            ast::TypeKind::Named(name) => match name.as_str() {
                "i64" => Ok(Ty::I64),
                "bool" => Ok(Ty::Bool),
                _ => match self.struct_ids.get(name) {
                    Some(id) => Ok(Ty::Struct(*id)),
                    None => Err(CompileError::new(
                        format!("cannot find type `{name}` in this scope"),
                        ty.span,
                    )),
                },
            },
        }
    }

    fn ty_name(&self, ty: Ty) -> String {
        ty.display(&self.struct_names).to_string()
    }
}

/// Pass 1: collects every struct and function and resolves their
/// signatures.
fn collect_declarations(program: &ast::Program) -> Result<Declarations<'_>, CompileError> {
    let mut decls = Declarations {
        structs: Vec::new(),
        struct_decls: Vec::new(),
        struct_ids: HashMap::new(),
        struct_names: Vec::new(),
        fns: Vec::new(),
        fn_ids: HashMap::new(),
    };

    // Struct names first, so field and parameter types can refer to any
    // struct regardless of declaration order. Fields are filled in below.
    for item in &program.items {
        let ast::Item::Struct(decl) = item else {
            continue;
        };
        let name = &decl.name;
        if name.text == "i64" || name.text == "bool" {
            return Err(CompileError::new(
                format!("`{}` is a built-in type and cannot be redefined", name.text),
                name.span,
            ));
        }
        if let Some(previous) = decls.struct_ids.get(&name.text) {
            let previous_span = decls.struct_decls[previous.0].name.span;
            return Err(duplicate_definition(name, previous_span));
        }
        let id = StructId(decls.structs.len());
        decls.struct_ids.insert(name.text.clone(), id);
        decls.struct_names.push(name.text.clone());
        decls.struct_decls.push(decl);
        decls.structs.push(hir::StructDef {
            name: name.text.clone(),
            fields: Vec::new(),
            span: decl.span,
        });
    }

    // Struct fields.
    for index in 0..decls.struct_decls.len() {
        let decl = decls.struct_decls[index];
        let mut fields: Vec<hir::FieldDef> = Vec::new();
        for field in &decl.fields {
            for (previous_index, previous) in fields.iter().enumerate() {
                if previous.name == field.name.text {
                    let previous_span = decl.fields[previous_index].name.span;
                    return Err(CompileError::new(
                        format!("field `{}` is already declared", field.name.text),
                        field.name.span,
                    )
                    .with_note_at(
                        previous_span,
                        format!("`{}` first declared here", field.name.text),
                    ));
                }
            }
            let ty = decls.resolve_type(&field.ty)?;
            fields.push(hir::FieldDef {
                name: field.name.text.clone(),
                ty,
                span: field.span,
            });
        }
        decls.structs[index].fields = fields;
    }

    // Function signatures.
    for item in &program.items {
        let ast::Item::Fn(decl) = item else {
            continue;
        };
        if decl.name.text == "print" {
            return Err(CompileError::new(
                "the name `print` is reserved for the builtin",
                decl.name.span,
            ));
        }
        if let Some(previous) = decls.fn_ids.get(&decl.name.text) {
            let previous_span = decls.fns[previous.0].decl.name.span;
            return Err(duplicate_definition(&decl.name, previous_span));
        }

        let mut param_tys = Vec::new();
        for (index, param) in decl.params.iter().enumerate() {
            for previous in &decl.params[..index] {
                if previous.name.text == param.name.text {
                    return Err(CompileError::new(
                        format!(
                            "identifier `{}` is bound more than once in this parameter list",
                            param.name.text
                        ),
                        param.name.span,
                    )
                    .with_note_at(previous.name.span, "first bound here"));
                }
            }
            param_tys.push(decls.resolve_type(&param.ty)?);
        }

        let ret_ty = match &decl.ret_ty {
            Some(ty) => decls.resolve_type(ty)?,
            None => Ty::Unit,
        };

        let id = FnId(decls.fns.len());
        decls.fn_ids.insert(decl.name.text.clone(), id);
        decls.fns.push(FnSig {
            decl,
            param_tys,
            ret_ty,
        });
    }

    Ok(decls)
}

fn duplicate_definition(name: &ast::Name, previous_span: Span) -> CompileError {
    CompileError::new(
        format!("the name `{}` is defined multiple times", name.text),
        name.span,
    )
    .with_note_at(
        previous_span,
        format!("previous definition of `{}` here", name.text),
    )
}

/// Checks that `main` exists, takes no parameters, and returns `i64` or
/// `()`. Its return value becomes the process exit status; `()` means 0.
fn check_main(decls: &Declarations, program: &ast::Program) -> Result<FnId, CompileError> {
    let Some(&id) = decls.fn_ids.get("main") else {
        // There is nothing to point at, so point just after the last item,
        // where a `main` could be added.
        let end = match program.items.last() {
            Some(ast::Item::Fn(decl)) => decl.span.end,
            Some(ast::Item::Struct(decl)) => decl.span.end,
            None => 0,
        };
        return Err(
            CompileError::new("`main` function not found", Span::new(end, end))
                .with_note("add `fn main() -> i64 { ... }`; its return value is the exit status"),
        );
    };

    let sig = &decls.fns[id.0];
    let decl = sig.decl;
    if !decl.params.is_empty() {
        let first = decl.params[0].span;
        let last = decl.params[decl.params.len() - 1].span;
        return Err(CompileError::new(
            "`main` function must not take parameters",
            Span::new(first.start, last.end),
        ));
    }
    if sig.ret_ty != Ty::I64 && sig.ret_ty != Ty::Unit {
        // A non-unit return type was necessarily written out.
        let span = match &decl.ret_ty {
            Some(ty) => ty.span,
            None => decl.name.span,
        };
        return Err(CompileError::new(
            format!(
                "`main` must return `i64` or `()`, found `{}`",
                decls.ty_name(sig.ret_ty)
            ),
            span,
        ));
    }
    Ok(id)
}

/// Rejects structs that contain themselves by value, directly
/// (`struct A { a: A }`) or through other structs
/// (`struct A { b: B } struct B { a: A }`). Such a struct would need
/// infinite size.
fn check_recursive_structs(decls: &Declarations) -> Result<(), CompileError> {
    let mut states = vec![VisitState::Unvisited; decls.structs.len()];
    let mut path = Vec::new();
    for index in 0..decls.structs.len() {
        if states[index] != VisitState::Unvisited {
            continue;
        }
        if let Some((id, field_index)) = find_cycle(decls, StructId(index), &mut states, &mut path)
        {
            let name = &decls.structs[id.0].name;
            let field = &decls.struct_decls[id.0].fields[field_index];
            return Err(CompileError::new(
                format!("recursive type `{name}` has infinite size"),
                field.span,
            )
            .with_note_at(
                decls.struct_decls[id.0].name.span,
                format!("`{name}` is declared here"),
            )
            .with_note(
                "a struct cannot contain itself by value, directly or through another struct",
            ));
        }
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum VisitState {
    Unvisited,
    /// On the current depth-first search path.
    InProgress,
    Done,
}

/// Depth-first search from `id` along struct-typed fields. `path` holds the
/// `(struct, field index)` edges taken to reach `id`.
///
/// When a field leads back to a struct on the current path, there is a
/// cycle. Returns the struct where the cycle starts and its field that
/// leads into the cycle: for `A { b: B } B { a: A }` searched from `A`,
/// that is `A` and its field `b`.
fn find_cycle(
    decls: &Declarations,
    id: StructId,
    states: &mut Vec<VisitState>,
    path: &mut Vec<(StructId, usize)>,
) -> Option<(StructId, usize)> {
    states[id.0] = VisitState::InProgress;
    let fields = &decls.structs[id.0].fields;
    for field_index in 0..fields.len() {
        let Ty::Struct(target) = fields[field_index].ty else {
            continue;
        };
        path.push((id, field_index));
        match states[target.0] {
            VisitState::InProgress => {
                // `target` is on the path: the cycle starts at its edge.
                for &(on_path, edge_field) in path.iter() {
                    if on_path == target {
                        return Some((on_path, edge_field));
                    }
                }
                unreachable!("a struct in progress is always on the path");
            }
            VisitState::Unvisited => {
                if let Some(cycle) = find_cycle(decls, target, states, path) {
                    return Some(cycle);
                }
            }
            VisitState::Done => {}
        }
        path.pop();
    }
    states[id.0] = VisitState::Done;
    None
}

// ---- Pass 2: function bodies ------------------------------------------

/// Checks one function body.
struct FnChecker<'d> {
    decls: &'d Declarations<'d>,
    sig: &'d FnSig<'d>,
    /// Every local declared so far, indexed by `LocalId`.
    locals: Vec<hir::Local>,
    /// Innermost scope last. Each maps a name to the local it currently
    /// refers to; a later `let` of the same name simply replaces the entry.
    scopes: Vec<HashMap<String, hir::LocalId>>,
    /// Enclosing loops, innermost last.
    loops: Vec<LoopContext>,
}

struct LoopContext {
    /// Does a `break` target this loop? A `loop` without one never
    /// finishes, so it has type `!`.
    has_break: bool,
}

impl<'d> FnChecker<'d> {
    fn new(decls: &'d Declarations<'d>, id: FnId) -> FnChecker<'d> {
        FnChecker {
            decls,
            sig: &decls.fns[id.0],
            locals: Vec::new(),
            scopes: Vec::new(),
            loops: Vec::new(),
        }
    }

    fn check(mut self) -> Result<hir::FnDef, CompileError> {
        let decl = self.sig.decl;

        // Parameters are the first locals, in their own scope around the
        // body, so a `let` in the body can shadow them.
        self.scopes.push(HashMap::new());
        let mut params = Vec::new();
        for (index, param) in decl.params.iter().enumerate() {
            let ty = self.sig.param_tys[index];
            params.push(self.declare_local(&param.name, ty, false));
        }

        let body = self.check_block(&decl.body)?;
        if !body.ty.fits(self.sig.ret_ty) {
            let error = match &body.tail {
                Some(tail) => self.mismatch(self.sig.ret_ty, tail),
                None => {
                    // No tail: point at the return type that promised a
                    // value.
                    let span = match &decl.ret_ty {
                        Some(ty) => ty.span,
                        None => decl.name.span,
                    };
                    CompileError::new(
                        format!(
                            "mismatched types: expected `{}`, found `()`",
                            self.ty_name(self.sig.ret_ty)
                        ),
                        span,
                    )
                    .with_note("the function body has no tail expression, so it evaluates to `()`")
                }
            };
            return Err(self.with_return_type_note(error));
        }
        self.scopes.pop();

        Ok(hir::FnDef {
            name: decl.name.text.clone(),
            params,
            ret_ty: self.sig.ret_ty,
            locals: self.locals,
            body,
            span: decl.span,
        })
    }

    // ---- Helpers ------------------------------------------------------

    fn ty_name(&self, ty: Ty) -> String {
        self.decls.ty_name(ty)
    }

    /// "mismatched types: expected `X`, found `Y`", underlining `found`.
    fn mismatch(&self, expected: Ty, found: &hir::Expr) -> CompileError {
        CompileError::new(
            format!(
                "mismatched types: expected `{}`, found `{}`",
                self.ty_name(expected),
                self.ty_name(found.ty)
            ),
            value_span(found),
        )
    }

    /// Adds a note explaining where the function's return type came from.
    fn with_return_type_note(&self, error: CompileError) -> CompileError {
        let decl = self.sig.decl;
        match &decl.ret_ty {
            Some(ty) => error.with_note_at(
                ty.span,
                format!(
                    "expected `{}` because of the return type",
                    self.ty_name(self.sig.ret_ty)
                ),
            ),
            None => error.with_note_at(
                decl.name.span,
                "expected `()` because the function has no return type",
            ),
        }
    }

    /// Fails unless `expr` has type `expected` (or `!`). `what` describes
    /// the operand for a `= note:`, e.g. "`+` needs `i64` operands".
    fn expect_operand(
        &self,
        expr: &hir::Expr,
        expected: Ty,
        what: &str,
    ) -> Result<(), CompileError> {
        if expr.ty.fits(expected) {
            Ok(())
        } else {
            Err(self.mismatch(expected, expr).with_note(what))
        }
    }

    fn declare_local(&mut self, name: &ast::Name, ty: Ty, mutable: bool) -> hir::LocalId {
        let id = hir::LocalId(self.locals.len());
        self.locals.push(hir::Local {
            name: name.text.clone(),
            ty,
            mutable,
            span: name.span,
        });
        let scope = self.scopes.last_mut().expect("there is always a scope");
        scope.insert(name.text.clone(), id);
        id
    }

    /// Finds the local a name refers to, searching from the innermost scope
    /// outwards.
    fn lookup_local(&self, name: &str) -> Option<hir::LocalId> {
        let mut index = self.scopes.len();
        while index > 0 {
            index -= 1;
            if let Some(id) = self.scopes[index].get(name) {
                return Some(*id);
            }
        }
        None
    }

    // ---- Blocks and statements ----------------------------------------

    fn check_block(&mut self, block: &ast::Block) -> Result<hir::Block, CompileError> {
        self.scopes.push(HashMap::new());
        let result = self.check_block_contents(block);
        self.scopes.pop();
        result
    }

    fn check_block_contents(&mut self, block: &ast::Block) -> Result<hir::Block, CompileError> {
        let mut stmts = Vec::new();
        // Does some statement never finish, such as `return x;`? Then the
        // block as a whole never produces a value either.
        let mut diverges = false;
        for stmt in &block.stmts {
            let checked = self.check_stmt(stmt)?;
            let stmt_ty = match &checked.kind {
                hir::StmtKind::Let { init, .. } => init.ty,
                hir::StmtKind::Expr { expr, .. } => expr.ty,
            };
            if stmt_ty == Ty::Never {
                diverges = true;
            }
            stmts.push(checked);
        }

        let mut tail = None;
        let mut ty = Ty::Unit;
        if let Some(tail_expr) = &block.tail {
            let checked = self.check_expr(tail_expr)?;
            ty = checked.ty;
            tail = Some(Box::new(checked));
        }
        if diverges {
            ty = Ty::Never;
        }

        Ok(hir::Block {
            stmts,
            tail,
            ty,
            span: block.span,
        })
    }

    fn check_stmt(&mut self, stmt: &ast::Stmt) -> Result<hir::Stmt, CompileError> {
        let kind = match &stmt.kind {
            ast::StmtKind::Let {
                name,
                mutable,
                ty,
                init,
            } => {
                // The initializer is checked before the name comes into
                // scope, so `let x = x + 1;` refers to the previous `x`.
                let init = self.check_expr(init)?;
                let local_ty = match ty {
                    Some(annotation) => {
                        let declared = self.decls.resolve_type(annotation)?;
                        if !init.ty.fits(declared) {
                            return Err(self.mismatch(declared, &init).with_note_at(
                                annotation.span,
                                "expected due to this type annotation",
                            ));
                        }
                        declared
                    }
                    None => init.ty,
                };
                let local = self.declare_local(name, local_ty, *mutable);
                hir::StmtKind::Let { local, init }
            }
            ast::StmtKind::Expr {
                expr,
                has_semicolon,
            } => {
                let expr = self.check_expr(expr)?;
                if !has_semicolon && !expr.ty.fits(Ty::Unit) {
                    return Err(self.mismatch(Ty::Unit, &expr).with_note(
                        "a block-like expression used as a statement must have type `()`; \
                         add a `;` after it to discard its value",
                    ));
                }
                hir::StmtKind::Expr {
                    expr,
                    has_semicolon: *has_semicolon,
                }
            }
        };
        Ok(hir::Stmt {
            kind,
            span: stmt.span,
        })
    }

    // ---- Expressions --------------------------------------------------

    fn check_expr(&mut self, expr: &ast::Expr) -> Result<hir::Expr, CompileError> {
        let span = expr.span;
        let (kind, ty) = match &expr.kind {
            ast::ExprKind::IntLit(value) => (hir::ExprKind::IntLit(*value), Ty::I64),
            ast::ExprKind::BoolLit(value) => (hir::ExprKind::BoolLit(*value), Ty::Bool),
            ast::ExprKind::UnitLit => (hir::ExprKind::UnitLit, Ty::Unit),
            ast::ExprKind::Ident(name) => match self.lookup_local(name) {
                Some(id) => (hir::ExprKind::Local(id), self.locals[id.0].ty),
                None => {
                    return Err(CompileError::new(
                        format!("cannot find value `{name}` in this scope"),
                        span,
                    ));
                }
            },
            ast::ExprKind::Unary { op, expr: operand } => self.check_unary(*op, operand, span)?,
            ast::ExprKind::Binary { op, lhs, rhs } => self.check_binary(*op, lhs, rhs, span)?,
            ast::ExprKind::Assign { target, value } => self.check_assign(target, value, span)?,
            ast::ExprKind::Call { callee, args } => self.check_call(callee, args, span)?,
            ast::ExprKind::Field { base, field } => self.check_field(base, field)?,
            ast::ExprKind::StructLit { name, fields } => self.check_struct_lit(name, fields)?,
            ast::ExprKind::If {
                cond,
                then_block,
                else_branch,
            } => self.check_if(cond, then_block, else_branch)?,
            ast::ExprKind::While { cond, body } => {
                let cond = self.check_condition(cond)?;
                self.loops.push(LoopContext { has_break: false });
                let body = self.check_block(body);
                self.loops.pop();
                let body = body?;
                self.expect_unit_body(&body, "`while`")?;
                let kind = hir::ExprKind::While {
                    cond: Box::new(cond),
                    body,
                };
                (kind, Ty::Unit)
            }
            ast::ExprKind::Loop { body } => {
                self.loops.push(LoopContext { has_break: false });
                let body = self.check_block(body);
                let context = self.loops.pop().expect("pushed above");
                let body = body?;
                self.expect_unit_body(&body, "`loop`")?;
                // Without a `break`, the loop can only be left by `return`,
                // so the expression itself never produces a value.
                let ty = if context.has_break {
                    Ty::Unit
                } else {
                    Ty::Never
                };
                (hir::ExprKind::Loop { body }, ty)
            }
            ast::ExprKind::Break => match self.loops.last_mut() {
                Some(context) => {
                    context.has_break = true;
                    (hir::ExprKind::Break, Ty::Never)
                }
                None => {
                    return Err(CompileError::new("`break` outside of a loop", span));
                }
            },
            ast::ExprKind::Return(value) => self.check_return(value.as_deref(), span)?,
            ast::ExprKind::Block(block) => {
                let block = self.check_block(block)?;
                let ty = block.ty;
                (hir::ExprKind::Block(block), ty)
            }
        };
        Ok(hir::Expr { kind, ty, span })
    }

    fn check_unary(
        &mut self,
        op: ast::UnaryOp,
        operand: &ast::Expr,
        span: Span,
    ) -> Result<(hir::ExprKind, Ty), CompileError> {
        let operand = self.check_expr(operand)?;
        let required = match op {
            ast::UnaryOp::Neg => Ty::I64,
            ast::UnaryOp::Not => Ty::Bool,
        };
        if !operand.ty.fits(required) {
            let mut error = CompileError::new(
                format!(
                    "cannot apply unary operator `{}` to type `{}`",
                    op.symbol(),
                    self.ty_name(operand.ty)
                ),
                span,
            );
            if op == ast::UnaryOp::Not && operand.ty == Ty::I64 {
                error = error.with_note("bitwise not is not supported yet");
            }
            return Err(error);
        }
        let kind = hir::ExprKind::Unary {
            op,
            expr: Box::new(operand),
        };
        Ok((kind, required))
    }

    fn check_binary(
        &mut self,
        op: ast::BinaryOp,
        lhs: &ast::Expr,
        rhs: &ast::Expr,
        span: Span,
    ) -> Result<(hir::ExprKind, Ty), CompileError> {
        use ast::BinaryOp::*;

        let lhs = self.check_expr(lhs)?;
        let rhs = self.check_expr(rhs)?;
        let symbol = op.symbol();

        let ty = match op {
            Add | Sub | Mul | Div | Rem => {
                let what = format!("`{symbol}` needs operands of type `i64`");
                self.expect_operand(&lhs, Ty::I64, &what)?;
                self.expect_operand(&rhs, Ty::I64, &what)?;
                Ty::I64
            }
            Lt | Le | Gt | Ge => {
                let what = format!("`{symbol}` needs operands of type `i64`");
                self.expect_operand(&lhs, Ty::I64, &what)?;
                self.expect_operand(&rhs, Ty::I64, &what)?;
                Ty::Bool
            }
            And | Or => {
                let what = format!("`{symbol}` needs operands of type `bool`");
                self.expect_operand(&lhs, Ty::Bool, &what)?;
                self.expect_operand(&rhs, Ty::Bool, &what)?;
                Ty::Bool
            }
            Eq | Ne => {
                // Both sides must have the same type, `i64` or `bool`. If
                // the left side is `!`, the right side decides.
                let operand_ty = if lhs.ty == Ty::Never { rhs.ty } else { lhs.ty };
                match operand_ty {
                    Ty::I64 | Ty::Bool | Ty::Never => {}
                    Ty::Unit | Ty::Struct(_) => {
                        return Err(CompileError::new(
                            format!(
                                "binary operation `{symbol}` cannot be applied to type `{}`",
                                self.ty_name(operand_ty)
                            ),
                            span,
                        )
                        .with_note("only `i64` and `bool` values can be compared"));
                    }
                }
                if !rhs.ty.fits(operand_ty) {
                    return Err(self.mismatch(operand_ty, &rhs).with_note_at(
                        value_span(&lhs),
                        format!(
                            "expected because the left side has type `{}`",
                            self.ty_name(operand_ty)
                        ),
                    ));
                }
                Ty::Bool
            }
        };

        let kind = hir::ExprKind::Binary {
            op,
            lhs: Box::new(lhs),
            rhs: Box::new(rhs),
        };
        Ok((kind, ty))
    }

    fn check_assign(
        &mut self,
        target: &ast::Expr,
        value: &ast::Expr,
        span: Span,
    ) -> Result<(hir::ExprKind, Ty), CompileError> {
        let target = self.check_expr(target)?;
        self.check_mutable(&target, span)?;
        let value = self.check_expr(value)?;
        if !value.ty.fits(target.ty) {
            return Err(self.mismatch(target.ty, &value).with_note_at(
                target.span,
                format!(
                    "expected because `{}` has type `{}`",
                    self.place_text(&target),
                    self.ty_name(target.ty)
                ),
            ));
        }
        let kind = hir::ExprKind::Assign {
            target: Box::new(target),
            value: Box::new(value),
        };
        // Assignment produces `()`, so `a = b = c` assigns `()` to `a`.
        Ok((kind, Ty::Unit))
    }

    fn check_call(
        &mut self,
        callee: &ast::Name,
        args: &[ast::Expr],
        span: Span,
    ) -> Result<(hir::ExprKind, Ty), CompileError> {
        if callee.text == "print" {
            return self.check_print(args, span);
        }
        let Some(&func) = self.decls.fn_ids.get(&callee.text) else {
            return Err(CompileError::new(
                format!("cannot find function `{}` in this scope", callee.text),
                callee.span,
            ));
        };
        let sig = &self.decls.fns[func.0];

        if args.len() != sig.param_tys.len() {
            return Err(CompileError::new(
                format!(
                    "this function takes {} but {} supplied",
                    count_noun(sig.param_tys.len(), "argument", "arguments"),
                    match args.len() {
                        1 => "1 argument was".to_string(),
                        n => format!("{n} arguments were"),
                    }
                ),
                span,
            )
            .with_note_at(sig.decl.name.span, "function defined here"));
        }

        let mut checked_args = Vec::new();
        for (index, arg) in args.iter().enumerate() {
            let checked = self.check_expr(arg)?;
            let param_ty = sig.param_tys[index];
            if !checked.ty.fits(param_ty) {
                return Err(self
                    .mismatch(param_ty, &checked)
                    .with_note_at(sig.decl.params[index].span, "parameter declared here"));
            }
            checked_args.push(checked);
        }

        let kind = hir::ExprKind::Call {
            func,
            args: checked_args,
        };
        Ok((kind, sig.ret_ty))
    }

    /// `print(x)`, the one builtin: `x` must be an `i64` or a `bool` (or
    /// `!`, in which case the print is never reached).
    fn check_print(
        &mut self,
        args: &[ast::Expr],
        span: Span,
    ) -> Result<(hir::ExprKind, Ty), CompileError> {
        if args.len() != 1 {
            return Err(CompileError::new(
                format!(
                    "this function takes 1 argument but {} supplied",
                    match args.len() {
                        1 => "1 argument was".to_string(),
                        n => format!("{n} arguments were"),
                    }
                ),
                span,
            )
            .with_note("`print` is a builtin: it takes one `i64` or `bool`"));
        }
        let arg = self.check_expr(&args[0])?;
        match arg.ty {
            Ty::I64 | Ty::Bool | Ty::Never => {}
            _ => {
                return Err(CompileError::new(
                    format!(
                        "mismatched types: expected `i64` or `bool`, found `{}`",
                        self.ty_name(arg.ty)
                    ),
                    value_span(&arg),
                )
                .with_note("`print` is a builtin: it takes one `i64` or `bool`"));
            }
        }
        Ok((hir::ExprKind::Print(Box::new(arg)), Ty::Unit))
    }

    fn check_field(
        &mut self,
        base: &ast::Expr,
        field: &ast::Name,
    ) -> Result<(hir::ExprKind, Ty), CompileError> {
        let base = self.check_expr(base)?;
        let no_field = || {
            CompileError::new(
                format!(
                    "no field `{}` on type `{}`",
                    field.text,
                    self.ty_name(base.ty)
                ),
                field.span,
            )
        };
        let Ty::Struct(id) = base.ty else {
            return Err(no_field());
        };
        let Some(index) = field_index(&self.decls.structs[id.0], &field.text) else {
            return Err(no_field());
        };
        let ty = self.decls.structs[id.0].fields[index].ty;
        let kind = hir::ExprKind::Field {
            base: Box::new(base),
            index,
        };
        Ok((kind, ty))
    }

    fn check_struct_lit(
        &mut self,
        name: &ast::Name,
        fields: &[(ast::Name, ast::Expr)],
    ) -> Result<(hir::ExprKind, Ty), CompileError> {
        let Some(&id) = self.decls.struct_ids.get(&name.text) else {
            return Err(CompileError::new(
                format!("cannot find struct `{}` in this scope", name.text),
                name.span,
            ));
        };
        let def = &self.decls.structs[id.0];

        // Values by field index, and where each field was first given.
        let mut values: Vec<Option<hir::Expr>> = Vec::new();
        let mut given_at: Vec<Option<Span>> = Vec::new();
        for _ in 0..def.fields.len() {
            values.push(None);
            given_at.push(None);
        }
        let mut eval_order = Vec::new();

        for (field_name, value) in fields {
            let Some(index) = field_index(def, &field_name.text) else {
                return Err(CompileError::new(
                    format!(
                        "struct `{}` has no field named `{}`",
                        def.name, field_name.text
                    ),
                    field_name.span,
                ));
            };
            if let Some(first) = given_at[index] {
                return Err(CompileError::new(
                    format!("field `{}` specified more than once", field_name.text),
                    field_name.span,
                )
                .with_note_at(first, format!("first use of `{}`", field_name.text)));
            }
            given_at[index] = Some(field_name.span);

            let checked = self.check_expr(value)?;
            let field_def = &def.fields[index];
            if !checked.ty.fits(field_def.ty) {
                return Err(self.mismatch(field_def.ty, &checked).with_note_at(
                    field_def.span,
                    format!("field `{}` declared here", field_def.name),
                ));
            }
            values[index] = Some(checked);
            eval_order.push(index);
        }

        let mut missing = Vec::new();
        let mut field_values = Vec::new();
        for (index, value) in values.into_iter().enumerate() {
            match value {
                Some(value) => field_values.push(value),
                None => missing.push(format!("`{}`", def.fields[index].name)),
            }
        }
        if !missing.is_empty() {
            let noun = if missing.len() == 1 {
                "field"
            } else {
                "fields"
            };
            return Err(CompileError::new(
                format!(
                    "missing {noun} {} in initializer of `{}`",
                    join_with_and(&missing),
                    def.name
                ),
                name.span,
            ));
        }

        let kind = hir::ExprKind::StructLit {
            id,
            fields: field_values,
            eval_order,
        };
        Ok((kind, Ty::Struct(id)))
    }

    fn check_condition(&mut self, cond: &ast::Expr) -> Result<hir::Expr, CompileError> {
        let cond = self.check_expr(cond)?;
        if !cond.ty.fits(Ty::Bool) {
            return Err(self
                .mismatch(Ty::Bool, &cond)
                .with_note("conditions must have type `bool`"));
        }
        Ok(cond)
    }

    fn check_if(
        &mut self,
        cond: &ast::Expr,
        then_block: &ast::Block,
        else_branch: &Option<ast::ElseBranch>,
    ) -> Result<(hir::ExprKind, Ty), CompileError> {
        let cond = self.check_condition(cond)?;
        let then_block = self.check_block(then_block)?;

        let (else_branch, ty) = match else_branch {
            None => {
                if !then_block.ty.fits(Ty::Unit) {
                    return Err(self.mismatch_in_block(Ty::Unit, &then_block).with_note(
                        "an `if` without an `else` has type `()`, so its block must too",
                    ));
                }
                (None, Ty::Unit)
            }
            Some(branch) => {
                let (checked, else_ty, else_value_span) = match branch {
                    ast::ElseBranch::Block(block) => {
                        let block = self.check_block(block)?;
                        let ty = block.ty;
                        let value = block_value_span(&block);
                        (hir::ElseBranch::Block(block), ty, value)
                    }
                    ast::ElseBranch::If(else_if) => {
                        let expr = self.check_expr(else_if)?;
                        let ty = expr.ty;
                        let value = expr.span;
                        (hir::ElseBranch::If(Box::new(expr)), ty, value)
                    }
                };
                // `!` unifies with anything: the `if` takes the type of the
                // branch that can actually produce a value.
                let ty = if then_block.ty == Ty::Never {
                    else_ty
                } else if else_ty.fits(then_block.ty) {
                    then_block.ty
                } else {
                    return Err(CompileError::new(
                        format!(
                            "mismatched types: expected `{}`, found `{}`",
                            self.ty_name(then_block.ty),
                            self.ty_name(else_ty)
                        ),
                        else_value_span,
                    )
                    .with_note_at(
                        block_value_span(&then_block),
                        format!(
                            "expected because the `if` branch has type `{}`",
                            self.ty_name(then_block.ty)
                        ),
                    ));
                };
                (Some(checked), ty)
            }
        };

        let kind = hir::ExprKind::If {
            cond: Box::new(cond),
            then_block,
            else_branch,
        };
        Ok((kind, ty))
    }

    fn check_return(
        &mut self,
        value: Option<&ast::Expr>,
        span: Span,
    ) -> Result<(hir::ExprKind, Ty), CompileError> {
        let ret_ty = self.sig.ret_ty;
        let value = match value {
            Some(value) => {
                let checked = self.check_expr(value)?;
                if !checked.ty.fits(ret_ty) {
                    return Err(self.with_return_type_note(self.mismatch(ret_ty, &checked)));
                }
                Some(Box::new(checked))
            }
            None => {
                if ret_ty != Ty::Unit {
                    let error = CompileError::new(
                        format!(
                            "mismatched types: expected `{}`, found `()`",
                            self.ty_name(ret_ty)
                        ),
                        span,
                    )
                    .with_note("a `return` without a value returns `()`");
                    return Err(self.with_return_type_note(error));
                }
                None
            }
        };
        Ok((hir::ExprKind::Return(value), Ty::Never))
    }

    /// Loop bodies must have type `()` (or `!`).
    fn expect_unit_body(&self, body: &hir::Block, what: &str) -> Result<(), CompileError> {
        if body.ty.fits(Ty::Unit) {
            Ok(())
        } else {
            Err(self
                .mismatch_in_block(Ty::Unit, body)
                .with_note(format!("the body of a {what} must have type `()`")))
        }
    }

    /// A mismatch for a block's value: underlines the tail expression if
    /// there is one, else the whole block.
    fn mismatch_in_block(&self, expected: Ty, block: &hir::Block) -> CompileError {
        CompileError::new(
            format!(
                "mismatched types: expected `{}`, found `{}`",
                self.ty_name(expected),
                self.ty_name(block.ty)
            ),
            block_value_span(block),
        )
    }

    /// Assignment needs the target's root local to be `mut`. For `p.x.y`
    /// the root is `p`: fields of an immutable binding are immutable too.
    fn check_mutable(&self, target: &hir::Expr, assign_span: Span) -> Result<(), CompileError> {
        let mut root = target;
        let id = loop {
            match &root.kind {
                hir::ExprKind::Local(id) => break *id,
                hir::ExprKind::Field { base, .. } => root = base,
                _ => unreachable!("the parser only allows locals and fields as targets"),
            }
        };
        let local = &self.locals[id.0];
        if local.mutable {
            return Ok(());
        }

        // Parameters are the first locals.
        if id.0 < self.sig.param_tys.len() {
            return Err(CompileError::new(
                format!("cannot assign to immutable argument `{}`", local.name),
                assign_span,
            )
            .with_help_at(
                local.span,
                format!(
                    "parameters cannot be `mut` yet; copy it into a local first: `let mut {0} = {0};`",
                    local.name
                ),
            ));
        }

        let message = match &target.kind {
            hir::ExprKind::Local(_) => {
                format!("cannot assign twice to immutable variable `{}`", local.name)
            }
            _ => format!(
                "cannot assign to `{}`, as `{}` is not declared as mutable",
                self.place_text(target),
                local.name
            ),
        };
        Err(CompileError::new(message, assign_span).with_help_at(
            local.span,
            format!("consider making this binding mutable: `mut {}`", local.name),
        ))
    }

    /// Renders an assignment target as source-like text: `p`, `p.x.y`.
    fn place_text(&self, target: &hir::Expr) -> String {
        match &target.kind {
            hir::ExprKind::Local(id) => self.locals[id.0].name.clone(),
            hir::ExprKind::Field { base, index } => {
                let Ty::Struct(id) = base.ty else {
                    unreachable!("field access on a non-struct passed type checking");
                };
                let field_name = &self.decls.structs[id.0].fields[*index].name;
                format!("{}.{}", self.place_text(base), field_name)
            }
            _ => unreachable!("the parser only allows locals and fields as targets"),
        }
    }
}

/// The span that best shows an expression's value: for a block, its tail
/// (recursively); otherwise the expression itself.
fn value_span(expr: &hir::Expr) -> Span {
    match &expr.kind {
        hir::ExprKind::Block(block) => block_value_span(block),
        _ => expr.span,
    }
}

fn block_value_span(block: &hir::Block) -> Span {
    match &block.tail {
        Some(tail) => value_span(tail),
        None => block.span,
    }
}

fn field_index(def: &hir::StructDef, name: &str) -> Option<usize> {
    for (index, field) in def.fields.iter().enumerate() {
        if field.name == name {
            return Some(index);
        }
    }
    None
}

/// "1 argument", "2 arguments".
fn count_noun(count: usize, singular: &str, plural: &str) -> String {
    if count == 1 {
        format!("{count} {singular}")
    } else {
        format!("{count} {plural}")
    }
}

/// "`a`", "`a` and `b`", "`a`, `b` and `c`".
fn join_with_and(items: &[String]) -> String {
    let mut out = String::new();
    for (index, item) in items.iter().enumerate() {
        if index > 0 {
            if index == items.len() - 1 {
                out.push_str(" and ");
            } else {
                out.push_str(", ");
            }
        }
        out.push_str(item);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::LabelKind;
    use crate::lexer::tokenize;
    use crate::parser::parse_program;

    // ---- Helpers ------------------------------------------------------

    fn check(source: &str) -> Result<hir::Program, CompileError> {
        let tokens = tokenize(source).expect("lexing should succeed");
        let program = match parse_program(&tokens) {
            Ok(program) => program,
            Err(err) => panic!("parse failed: {}", err.render("test.rs", source)),
        };
        check_program(&program)
    }

    fn check_ok(source: &str) -> hir::Program {
        match check(source) {
            Ok(program) => program,
            Err(err) => panic!("type check failed:\n{}", err.render("test.rs", source)),
        }
    }

    fn check_err(source: &str) -> CompileError {
        match check(source) {
            Ok(_) => panic!("expected a type error in:\n{source}"),
            Err(err) => err,
        }
    }

    /// The span of the `n`th (0-based) occurrence of `needle` in `source`.
    fn span_of_nth(source: &str, needle: &str, n: usize) -> Span {
        let mut from = 0;
        let mut count = 0;
        loop {
            let found = match source[from..].find(needle) {
                Some(offset) => from + offset,
                None => panic!("{needle:?} occurs fewer than {} times", n + 1),
            };
            if count == n {
                return Span::new(found, found + needle.len());
            }
            count += 1;
            from = found + needle.len();
        }
    }

    fn span_of(source: &str, needle: &str) -> Span {
        span_of_nth(source, needle, 0)
    }

    /// The first `len` bytes of the first occurrence of `context`. For
    /// pointing at a short token that also occurs elsewhere, using the text
    /// around it: `span_in(src, "c;", 1)` is the `c` followed by `;`.
    fn span_in(source: &str, context: &str, len: usize) -> Span {
        let span = span_of(source, context);
        Span::new(span.start, span.start + len)
    }

    /// Definitions available to `type_of` and `body_err`.
    const PRELUDE: &str = "\
struct P { x: i64, y: i64 }
fn main() {}
fn two(a: i64, b: bool) -> i64 { a }
";

    /// Type-checks `expr` inside a function with parameters `c: bool`,
    /// `n: i64` and `p: P`, and a mutable local `m: i64`. Returns the
    /// expression's type as text.
    fn type_of(expr: &str) -> String {
        let source = format!(
            "{PRELUDE}fn probe(c: bool, n: i64, p: P) {{ let mut m = 0; let result = {expr}; }}"
        );
        let program = check_ok(&source);
        let probe = program.fns.last().unwrap();
        let result = probe.locals.last().unwrap();
        assert_eq!(result.name, "result");
        result.ty.display(&program.struct_names()).to_string()
    }

    /// Type-checks a function body that must fail, in the same context as
    /// `type_of`. Returns the error and the full source, for span checks.
    fn body_err(body: &str) -> (CompileError, String) {
        let source =
            format!("{PRELUDE}fn probe(c: bool, n: i64, p: P) {{ let mut m = 0; {body} }}");
        (check_err(&source), source)
    }

    fn label_spans(err: &CompileError) -> Vec<Span> {
        let mut spans = Vec::new();
        for label in &err.labels {
            spans.push(label.span);
        }
        spans
    }

    // ---- Pass 1: declarations -----------------------------------------

    #[test]
    fn duplicate_struct_names() {
        let source = "struct P {}\nstruct P {}\nfn main() {}";
        let err = check_err(source);
        assert_eq!(err.message, "the name `P` is defined multiple times");
        assert_eq!(err.span, span_of_nth(source, "P", 1));
        assert_eq!(label_spans(&err), vec![span_of(source, "P")]);
    }

    #[test]
    fn duplicate_fn_names() {
        let source = "fn f() {}\nfn f() {}\nfn main() {}";
        let err = check_err(source);
        assert_eq!(err.message, "the name `f` is defined multiple times");
        assert_eq!(err.span, Span::new(13, 14));
    }

    #[test]
    fn print_takes_an_i64_or_a_bool_and_returns_unit() {
        let program = check_ok("fn main() { print(1); print(true); let u: () = print(-5 * 2); u }");
        let main = &program.fns[0];
        let hir::StmtKind::Expr { expr, .. } = &main.body.stmts[0].kind else {
            panic!("expected an expression statement");
        };
        let hir::ExprKind::Print(arg) = &expr.kind else {
            panic!("expected a print, got {:?}", expr.kind);
        };
        assert_eq!(arg.ty, Ty::I64);
        assert_eq!(expr.ty, Ty::Unit);
        // An argument of type `!` is accepted: the print is never reached.
        check_ok("fn f() -> i64 { print(return 1); 2 }\nfn main() {}");
    }

    #[test]
    fn print_rejects_other_types() {
        let err = check_err("struct P { x: i64 }\nfn main() { print(P { x: 1 }) }");
        assert_eq!(
            err.message,
            "mismatched types: expected `i64` or `bool`, found `P`"
        );
        assert_eq!(err.span, Span::new(38, 48));
        let err = check_err("fn main() { print(()) }");
        assert_eq!(
            err.message,
            "mismatched types: expected `i64` or `bool`, found `()`"
        );
    }

    #[test]
    fn print_takes_exactly_one_argument() {
        let err = check_err("fn main() { print() }");
        assert_eq!(
            err.message,
            "this function takes 1 argument but 0 arguments were supplied"
        );
        let err = check_err("fn main() { print(1, 2) }");
        assert_eq!(
            err.message,
            "this function takes 1 argument but 2 arguments were supplied"
        );
        assert_eq!(err.span, Span::new(12, 23));
    }

    #[test]
    fn print_is_reserved() {
        let err = check_err("fn print(x: i64) {}\nfn main() {}");
        assert_eq!(err.message, "the name `print` is reserved for the builtin");
        assert_eq!(err.span, Span::new(3, 8));
        // Locals and struct names live in other namespaces.
        check_ok("struct print { x: i64 }\nfn main() { let print = 1; print(print) }");
    }

    #[test]
    fn struct_and_fn_may_share_a_name() {
        // Types and values live in separate namespaces, as in Rust.
        check_ok("struct f { x: i64 }\nfn f() -> f { f { x: 1 } }\nfn main() {}");
    }

    #[test]
    fn duplicate_field_names() {
        let source = "struct P { x: i64, x: bool }\nfn main() {}";
        let err = check_err(source);
        assert_eq!(err.message, "field `x` is already declared");
        assert_eq!(err.span, span_of_nth(source, "x", 1));
        assert_eq!(label_spans(&err), vec![span_of(source, "x")]);
    }

    #[test]
    fn duplicate_param_names() {
        let source = "fn f(a: i64, a: bool) {}\nfn main() {}";
        let err = check_err(source);
        assert_eq!(
            err.message,
            "identifier `a` is bound more than once in this parameter list"
        );
        assert_eq!(err.span, span_of_nth(source, "a", 1));
    }

    #[test]
    fn unknown_types() {
        let cases = [
            "struct P { q: Q }\nfn main() {}",
            "fn f(a: Q) {}\nfn main() {}",
            "fn f() -> Q { f() }\nfn main() {}",
            "fn main() { let a: Q = 1; }",
        ];
        for source in cases {
            let err = check_err(source);
            assert_eq!(
                err.message, "cannot find type `Q` in this scope",
                "{source}"
            );
            assert_eq!(err.span, span_of(source, "Q"), "{source}");
        }
    }

    #[test]
    fn builtin_type_names_cannot_be_structs() {
        let err = check_err("struct i64 {}\nfn main() {}");
        assert_eq!(
            err.message,
            "`i64` is a built-in type and cannot be redefined"
        );
    }

    #[test]
    fn items_can_be_used_before_their_declaration() {
        check_ok(
            "fn main() -> i64 { make().x }\n\
             fn make() -> P { P { x: 1 } }\n\
             struct P { x: i64 }",
        );
    }

    #[test]
    fn nested_structs_by_value_are_fine() {
        check_ok(
            "struct Point { x: i64, y: i64 }\n\
             struct Rect { a: Point, b: Point }\n\
             fn main() {}",
        );
    }

    #[test]
    fn struct_containing_itself() {
        let source = "struct A { x: i64, a: A }\nfn main() {}";
        let err = check_err(source);
        assert_eq!(err.message, "recursive type `A` has infinite size");
        assert_eq!(err.span, span_of(source, "a: A"));
    }

    #[test]
    fn mutually_recursive_structs() {
        let source = "struct A { b: B }\nstruct B { a: A }\nfn main() {}";
        let err = check_err(source);
        assert_eq!(err.message, "recursive type `A` has infinite size");
        assert_eq!(err.span, span_of(source, "b: B"));
    }

    #[test]
    fn recursion_is_reported_where_the_cycle_starts() {
        // `C` refers to the cycle but is not part of it.
        let source = "struct C { a: A }\nstruct A { b: B }\nstruct B { c: Q, a: A }\nstruct Q {}\nfn main() {}";
        let err = check_err(source);
        assert_eq!(err.message, "recursive type `A` has infinite size");
        assert_eq!(err.span, span_of(source, "b: B"));
    }

    #[test]
    fn main_is_required() {
        let err = check_err("fn f() {}");
        assert_eq!(err.message, "`main` function not found");
    }

    #[test]
    fn main_must_not_take_parameters() {
        let source = "fn main(a: i64, b: i64) {}";
        let err = check_err(source);
        assert_eq!(err.message, "`main` function must not take parameters");
        assert_eq!(err.span, span_of(source, "a: i64, b: i64"));
    }

    #[test]
    fn main_must_return_i64_or_unit() {
        check_ok("fn main() -> i64 { 0 }");
        check_ok("fn main() {}");
        check_ok("fn main() -> () {}");
        let source = "fn main() -> bool { true }";
        let err = check_err(source);
        assert_eq!(
            err.message,
            "`main` must return `i64` or `()`, found `bool`"
        );
        assert_eq!(err.span, span_of(source, "bool"));
        let err = check_err("struct S {}\nfn main() -> S { S {} }");
        assert_eq!(err.message, "`main` must return `i64` or `()`, found `S`");
    }

    // ---- Literals, variables, operators -------------------------------

    #[test]
    fn literal_types() {
        assert_eq!(type_of("1"), "i64");
        assert_eq!(type_of("true"), "bool");
        assert_eq!(type_of("()"), "()");
        assert_eq!(type_of("P { x: 1, y: 2 }"), "P");
    }

    #[test]
    fn unknown_variable() {
        let (err, source) = body_err("let a = zz + 1;");
        assert_eq!(err.message, "cannot find value `zz` in this scope");
        assert_eq!(err.span, span_of(&source, "zz"));
    }

    #[test]
    fn unary_operators() {
        assert_eq!(type_of("-n"), "i64");
        assert_eq!(type_of("!c"), "bool");
        assert_eq!(type_of("-9223372036854775808"), "i64");
    }

    #[test]
    fn unary_minus_needs_i64() {
        let (err, source) = body_err("let a = -c;");
        assert_eq!(
            err.message,
            "cannot apply unary operator `-` to type `bool`"
        );
        assert_eq!(err.span, span_of(&source, "-c"));
    }

    #[test]
    fn unary_not_needs_bool() {
        let (err, source) = body_err("let a = !n;");
        assert_eq!(err.message, "cannot apply unary operator `!` to type `i64`");
        assert_eq!(err.span, span_of(&source, "!n"));
        assert_eq!(err.notes, vec!["bitwise not is not supported yet"]);

        let (err, _) = body_err("let a = !p;");
        assert_eq!(err.message, "cannot apply unary operator `!` to type `P`");
        assert!(err.notes.is_empty());
    }

    #[test]
    fn arithmetic() {
        for op in ["+", "-", "*", "/", "%"] {
            assert_eq!(type_of(&format!("n {op} 2")), "i64");
        }
        let (err, source) = body_err("let a = n + c;");
        assert_eq!(
            err.message,
            "mismatched types: expected `i64`, found `bool`"
        );
        assert_eq!(err.span, span_in(&source, "c;", 1));
        assert_eq!(err.notes, vec!["`+` needs operands of type `i64`"]);

        let (err, source) = body_err("let a = true * n;");
        assert_eq!(err.span, span_of(&source, "true"));
    }

    #[test]
    fn ordering_comparisons() {
        for op in ["<", "<=", ">", ">="] {
            assert_eq!(type_of(&format!("n {op} 2")), "bool");
        }
        let (err, source) = body_err("let a = c < true;");
        assert_eq!(
            err.message,
            "mismatched types: expected `i64`, found `bool`"
        );
        assert_eq!(err.span, span_in(&source, "c <", 1));
    }

    #[test]
    fn equality() {
        assert_eq!(type_of("n == 2"), "bool");
        assert_eq!(type_of("c != false"), "bool");
        assert_eq!(type_of("(n < 2) == c"), "bool");
    }

    #[test]
    fn equality_needs_same_types() {
        let (err, source) = body_err("let a = n == true;");
        assert_eq!(
            err.message,
            "mismatched types: expected `i64`, found `bool`"
        );
        assert_eq!(err.span, span_of(&source, "true"));
        assert_eq!(label_spans(&err), vec![span_in(&source, "n ==", 1)]);
    }

    #[test]
    fn equality_rejects_structs_and_unit() {
        let (err, source) = body_err("let a = p == p;");
        assert_eq!(
            err.message,
            "binary operation `==` cannot be applied to type `P`"
        );
        assert_eq!(err.span, span_of(&source, "p == p"));

        let (err, _) = body_err("let a = () != ();");
        assert_eq!(
            err.message,
            "binary operation `!=` cannot be applied to type `()`"
        );
    }

    #[test]
    fn logical_operators() {
        assert_eq!(type_of("c && !c || n < 1"), "bool");
        let (err, source) = body_err("let a = c && n;");
        assert_eq!(
            err.message,
            "mismatched types: expected `bool`, found `i64`"
        );
        assert_eq!(err.span, span_in(&source, "n;", 1));
    }

    // ---- let and scopes -----------------------------------------------

    #[test]
    fn let_infers_type_from_initializer() {
        let program = check_ok("fn main() { let a = 1 < 2; let b = a; }");
        let locals = &program.fns[0].locals;
        assert_eq!(locals[0].ty, Ty::Bool);
        assert_eq!(locals[1].ty, Ty::Bool);
    }

    #[test]
    fn let_annotation_must_match() {
        check_ok("fn main() { let a: i64 = 1; let b: bool = true; let u: () = (); }");
        let source = "fn main() { let a: i64 = true; }";
        let err = check_err(source);
        assert_eq!(
            err.message,
            "mismatched types: expected `i64`, found `bool`"
        );
        assert_eq!(err.span, span_of(source, "true"));
        assert_eq!(label_spans(&err), vec![span_of(source, "i64")]);
        assert_eq!(
            err.labels[0].message,
            "expected due to this type annotation"
        );
    }

    #[test]
    fn let_name_is_in_scope_only_after_its_initializer() {
        let source = "fn main() { let x = x + 1; }";
        let err = check_err(source);
        assert_eq!(err.message, "cannot find value `x` in this scope");
        assert_eq!(err.span, span_of_nth(source, "x", 1));

        // With an earlier `x`, the initializer refers to it.
        let program = check_ok("fn main() { let x = 1; let x = x == 1; }");
        let fn_def = &program.fns[0];
        assert_eq!(fn_def.locals.len(), 2);
        assert_eq!(fn_def.locals[0].ty, Ty::I64);
        assert_eq!(fn_def.locals[1].ty, Ty::Bool);
        // The second `let`'s initializer uses local 0.
        let hir::StmtKind::Let { init, .. } = &fn_def.body.stmts[1].kind else {
            panic!("expected a let");
        };
        let hir::ExprKind::Binary { lhs, .. } = &init.kind else {
            panic!("expected a comparison");
        };
        assert_eq!(lhs.kind, hir::ExprKind::Local(hir::LocalId(0)));
    }

    #[test]
    fn shadowing_creates_a_new_local() {
        assert_eq!(type_of("{ let x = 1; let x = x == 1; x }"), "bool");
    }

    #[test]
    fn block_locals_do_not_leak() {
        let source = "fn main() -> i64 { { let y = 1; } y }";
        let err = check_err(source);
        assert_eq!(err.message, "cannot find value `y` in this scope");
        assert_eq!(err.span, span_of_nth(source, "y", 1));
    }

    #[test]
    fn inner_shadowing_ends_with_the_block() {
        // Inside the block `x` is a bool; after it, the outer i64 again.
        assert_eq!(type_of("{ let x = 1; { let x = true; } x }"), "i64");
    }

    #[test]
    fn parameters_are_locals_and_can_be_shadowed() {
        let program = check_ok("fn f(a: i64, b: bool) -> bool { let a = b; a }\nfn main() {}");
        let fn_def = &program.fns[0];
        assert_eq!(fn_def.params, vec![hir::LocalId(0), hir::LocalId(1)]);
        assert_eq!(fn_def.locals[2].name, "a");
        assert_eq!(fn_def.locals[2].ty, Ty::Bool);
    }

    // ---- Assignment and mutability ------------------------------------

    #[test]
    fn assignment_to_mutable_local() {
        assert_eq!(type_of("m = 5"), "()");
        check_ok("fn main() { let mut x = 1; x = x + 1; }");
    }

    #[test]
    fn assignment_to_immutable_local() {
        let source = "fn main() {\n    let x = 1;\n    x = 2;\n}";
        let err = check_err(source);
        assert_eq!(err.message, "cannot assign twice to immutable variable `x`");
        assert_eq!(err.span, span_of(source, "x = 2"));
        assert_eq!(err.labels.len(), 1);
        assert_eq!(err.labels[0].kind, LabelKind::Help);
        assert_eq!(err.labels[0].span, span_of(source, "x"));
        assert_eq!(
            err.labels[0].message,
            "consider making this binding mutable: `mut x`"
        );
    }

    #[test]
    fn assignment_to_parameter() {
        let source = "fn f(a: i64) { a = 1; }\nfn main() {}";
        let err = check_err(source);
        assert_eq!(err.message, "cannot assign to immutable argument `a`");
        assert_eq!(err.span, span_of(source, "a = 1"));
    }

    #[test]
    fn assignment_through_fields_needs_mutable_root() {
        let source = "struct P { x: i64 }\nfn main() { let p = P { x: 0 }; p.x = 1; }";
        let err = check_err(source);
        assert_eq!(
            err.message,
            "cannot assign to `p.x`, as `p` is not declared as mutable"
        );
        assert_eq!(err.span, span_of(source, "p.x = 1"));
        assert_eq!(label_spans(&err), vec![span_in(source, "p =", 1)]);

        check_ok("struct P { x: i64 }\nfn main() { let mut p = P { x: 0 }; p.x = 1; }");
        check_ok(
            "struct I { v: i64 }\nstruct O { i: I }\n\
             fn main() { let mut o = O { i: I { v: 0 } }; o.i.v = 1; o.i = I { v: 2 }; }",
        );
    }

    #[test]
    fn assignment_value_must_match_target() {
        let (err, source) = body_err("m = true;");
        assert_eq!(
            err.message,
            "mismatched types: expected `i64`, found `bool`"
        );
        assert_eq!(err.span, span_of(&source, "true"));
        assert_eq!(err.labels[0].message, "expected because `m` has type `i64`");
    }

    #[test]
    fn chained_assignment_is_a_type_error() {
        let source = "fn main() { let mut a = 1; let mut b = 2; a = b = 3; }";
        let err = check_err(source);
        assert_eq!(err.message, "mismatched types: expected `i64`, found `()`");
        assert_eq!(err.span, span_of(source, "b = 3"));
    }

    // ---- Calls --------------------------------------------------------

    #[test]
    fn call_returns_the_declared_type() {
        assert_eq!(type_of("two(1, true)"), "i64");
    }

    #[test]
    fn call_to_unknown_function() {
        let (err, source) = body_err("nope(1);");
        assert_eq!(err.message, "cannot find function `nope` in this scope");
        assert_eq!(err.span, span_of(&source, "nope"));
    }

    #[test]
    fn call_with_wrong_arity() {
        let (err, source) = body_err("two(1);");
        assert_eq!(
            err.message,
            "this function takes 2 arguments but 1 argument was supplied"
        );
        assert_eq!(err.span, span_of(&source, "two(1)"));
        assert_eq!(label_spans(&err), vec![span_of(&source, "two")]);

        let source = "fn f(a: i64) {}\nfn main() { f(1, 2); }";
        assert_eq!(
            check_err(source).message,
            "this function takes 1 argument but 2 arguments were supplied"
        );
        let source = "fn f() {}\nfn main() { f(1); }";
        assert_eq!(
            check_err(source).message,
            "this function takes 0 arguments but 1 argument was supplied"
        );
    }

    #[test]
    fn call_argument_types() {
        let (err, source) = body_err("two(c, true);");
        assert_eq!(
            err.message,
            "mismatched types: expected `i64`, found `bool`"
        );
        assert_eq!(err.span, span_in(&source, "c, true", 1));
        assert_eq!(label_spans(&err), vec![span_of(&source, "a: i64")]);
        assert_eq!(err.labels[0].message, "parameter declared here");
    }

    // ---- Structs ------------------------------------------------------

    #[test]
    fn struct_literal_fields_are_reordered_to_declaration_order() {
        let program =
            check_ok("struct P { x: i64, y: bool }\nfn main() { let p = P { y: true, x: 1 }; }");
        let hir::StmtKind::Let { init, .. } = &program.fns[0].body.stmts[0].kind else {
            panic!("expected a let");
        };
        let hir::ExprKind::StructLit {
            fields, eval_order, ..
        } = &init.kind
        else {
            panic!("expected a struct literal");
        };
        assert_eq!(fields[0].kind, hir::ExprKind::IntLit(1));
        assert_eq!(fields[1].kind, hir::ExprKind::BoolLit(true));
        assert_eq!(eval_order, &vec![1, 0]);
    }

    #[test]
    fn struct_literal_unknown_struct() {
        let (err, source) = body_err("let q = Q { x: 1 };");
        assert_eq!(err.message, "cannot find struct `Q` in this scope");
        assert_eq!(err.span, span_of(&source, "Q"));
    }

    #[test]
    fn struct_literal_unknown_field() {
        let (err, source) = body_err("let q = P { x: 1, z: 2, y: 3 };");
        assert_eq!(err.message, "struct `P` has no field named `z`");
        assert_eq!(err.span, span_of(&source, "z"));
    }

    #[test]
    fn struct_literal_duplicate_field() {
        let (err, source) = body_err("let q = P { x: 1, x: 2, y: 3 };");
        assert_eq!(err.message, "field `x` specified more than once");
        assert_eq!(err.span, span_in(&source, "x: 2", 1));
        assert_eq!(label_spans(&err), vec![span_in(&source, "x: 1", 1)]);
    }

    #[test]
    fn struct_literal_missing_fields() {
        let (err, source) = body_err("let q = P { x: 1 };");
        assert_eq!(err.message, "missing field `y` in initializer of `P`");
        assert_eq!(err.span, span_in(&source, "P { x: 1 }", 1));

        let (err, _) = body_err("let q = P {};");
        assert_eq!(
            err.message,
            "missing fields `x` and `y` in initializer of `P`"
        );

        let err =
            check_err("struct T { a: i64, b: i64, c: i64 }\nfn main() { let t = T { b: 1 }; }");
        assert_eq!(
            err.message,
            "missing fields `a` and `c` in initializer of `T`"
        );
        let err = check_err("struct T { a: i64, b: i64, c: i64 }\nfn main() { let t = T {}; }");
        assert_eq!(
            err.message,
            "missing fields `a`, `b` and `c` in initializer of `T`"
        );
    }

    #[test]
    fn struct_literal_field_types() {
        let (err, source) = body_err("let q = P { x: 1, y: c };");
        assert_eq!(
            err.message,
            "mismatched types: expected `i64`, found `bool`"
        );
        assert_eq!(err.span, span_in(&source, "c }", 1));
        assert_eq!(label_spans(&err), vec![span_of(&source, "y: i64")]);
    }

    #[test]
    fn field_access() {
        assert_eq!(type_of("p.x"), "i64");
        let program = check_ok(
            "struct I { v: bool }\nstruct O { n: i64, i: I }\n\
             fn main() { let o = O { n: 1, i: I { v: true } }; let v = o.i.v; }",
        );
        assert_eq!(program.fns[0].locals[1].ty, Ty::Bool);
    }

    #[test]
    fn field_access_on_non_struct() {
        let (err, source) = body_err("let a = n.x;");
        assert_eq!(err.message, "no field `x` on type `i64`");
        assert_eq!(err.span, span_in(&source, "x;", 1));
    }

    #[test]
    fn field_access_to_unknown_field() {
        let (err, source) = body_err("let a = p.z;");
        assert_eq!(err.message, "no field `z` on type `P`");
        assert_eq!(err.span, span_of(&source, "z"));
    }

    // ---- if, while, loop, break, return -------------------------------

    #[test]
    fn if_condition_must_be_bool() {
        let (err, source) = body_err("if n { }");
        assert_eq!(
            err.message,
            "mismatched types: expected `bool`, found `i64`"
        );
        assert_eq!(err.span, span_in(&source, "n {", 1));
    }

    #[test]
    fn if_without_else_must_be_unit() {
        assert_eq!(type_of("if c { m = 1; }"), "()");
        let (err, source) = body_err("let a = if c { 1 };");
        assert_eq!(err.message, "mismatched types: expected `()`, found `i64`");
        assert_eq!(err.span, span_in(&source, "1 }", 1));
    }

    #[test]
    fn if_else_branches_must_agree() {
        assert_eq!(type_of("if c { 1 } else { 2 }"), "i64");
        assert_eq!(type_of("if c { 1 } else if !c { 2 } else { 3 }"), "i64");
        let (err, source) = body_err("let a = if c { 1 } else { false };");
        assert_eq!(
            err.message,
            "mismatched types: expected `i64`, found `bool`"
        );
        assert_eq!(err.span, span_of(&source, "false"));
        assert_eq!(label_spans(&err), vec![span_in(&source, "1 }", 1)]);
    }

    #[test]
    fn never_unifies_with_the_other_branch() {
        assert_eq!(type_of("if c { return; } else { 2 }"), "i64");
        assert_eq!(type_of("if c { 2 } else { return; }"), "i64");
        assert_eq!(type_of("if c { return; } else { loop {} }"), "!");
        check_ok("fn f(c: bool) -> i64 { if c { return 1; } else { 2 } }\nfn main() {}");
    }

    #[test]
    fn while_loop() {
        assert_eq!(type_of("while c { m = m + 1; }"), "()");
        let (err, _) = body_err("while n { }");
        assert_eq!(
            err.message,
            "mismatched types: expected `bool`, found `i64`"
        );
        let (err, source) = body_err("while c { 1 }");
        assert_eq!(err.message, "mismatched types: expected `()`, found `i64`");
        assert_eq!(err.span, span_in(&source, "1 }", 1));
    }

    #[test]
    fn loop_type_depends_on_break() {
        assert_eq!(type_of("loop { break; }"), "()");
        assert_eq!(type_of("loop { if c { break; } }"), "()");
        assert_eq!(type_of("loop { }"), "!");
        assert_eq!(type_of("loop { return; }"), "!");
    }

    #[test]
    fn break_targets_the_innermost_loop() {
        // The inner loop has a break; the outer one does not.
        assert_eq!(type_of("loop { loop { break; } }"), "!");
        assert_eq!(type_of("loop { while c { break; } }"), "!");
        assert_eq!(type_of("loop { loop { } break; }"), "()");
    }

    #[test]
    fn loop_body_must_be_unit() {
        let (err, _) = body_err("loop { 1 }");
        assert_eq!(err.message, "mismatched types: expected `()`, found `i64`");
    }

    #[test]
    fn break_outside_of_a_loop() {
        let (err, source) = body_err("if c { break; }");
        assert_eq!(err.message, "`break` outside of a loop");
        assert_eq!(err.span, span_of(&source, "break"));
        check_ok("fn main() { while true { break; } }");
    }

    #[test]
    fn break_and_return_have_type_never() {
        assert_eq!(type_of("loop { let b = break; }"), "()");
        let program = check_ok("fn main() { loop { let b = break; } }");
        assert_eq!(program.fns[0].locals[0].ty, Ty::Never);
        assert_eq!(type_of("return"), "!");
    }

    #[test]
    fn return_value_must_match() {
        check_ok("fn f() -> i64 { return 1; }\nfn main() {}");
        let source = "fn f() -> i64 { return true; }\nfn main() {}";
        let err = check_err(source);
        assert_eq!(
            err.message,
            "mismatched types: expected `i64`, found `bool`"
        );
        assert_eq!(err.span, span_of(source, "true"));
        assert_eq!(label_spans(&err), vec![span_of(source, "i64")]);
        assert_eq!(
            err.labels[0].message,
            "expected `i64` because of the return type"
        );
    }

    #[test]
    fn return_with_value_in_unit_fn() {
        let source = "fn f() { return 1; }\nfn main() {}";
        let err = check_err(source);
        assert_eq!(err.message, "mismatched types: expected `()`, found `i64`");
        assert_eq!(label_spans(&err), vec![span_in(source, "f()", 1)]);
    }

    #[test]
    fn bare_return_needs_unit_fn() {
        check_ok("fn f() { return; }\nfn main() {}");
        let source = "fn f() -> i64 { return; }\nfn main() {}";
        let err = check_err(source);
        assert_eq!(err.message, "mismatched types: expected `i64`, found `()`");
        assert_eq!(err.span, span_of(source, "return"));
    }

    // ---- Blocks and function bodies -----------------------------------

    #[test]
    fn block_type_is_tail_type_or_unit() {
        assert_eq!(type_of("{ 1 }"), "i64");
        assert_eq!(type_of("{ 1; }"), "()");
        assert_eq!(type_of("{ }"), "()");
    }

    #[test]
    fn block_with_diverging_statement_is_never() {
        assert_eq!(type_of("{ return; }"), "!");
        assert_eq!(type_of("{ m = 1; return; }"), "!");
        assert_eq!(type_of("{ let z = return; }"), "!");
        assert_eq!(type_of("{ loop {} }"), "!");
    }

    #[test]
    fn divergence_satisfies_return_types() {
        check_ok("fn f() -> i64 { return 1; }\nfn main() {}");
        check_ok("fn f() -> i64 { loop {} }\nfn main() {}");
        check_ok("fn f() -> bool { loop { return true; } }\nfn main() {}");
        check_ok("fn f(c: bool) -> i64 { if c { return 1; } else { return 2; } }\nfn main() {}");
    }

    #[test]
    fn loop_with_break_does_not_satisfy_return_type() {
        let source = "fn f() -> i64 { loop { break; } }\nfn main() {}";
        let err = check_err(source);
        assert_eq!(err.message, "mismatched types: expected `i64`, found `()`");
        assert_eq!(err.span, span_of(source, "loop { break; }"));
        assert_eq!(label_spans(&err), vec![span_of(source, "i64")]);
    }

    #[test]
    fn fn_body_must_match_return_type() {
        let source = "fn f() -> i64 { true }\nfn main() {}";
        let err = check_err(source);
        assert_eq!(
            err.message,
            "mismatched types: expected `i64`, found `bool`"
        );
        assert_eq!(err.span, span_of(source, "true"));
        assert_eq!(label_spans(&err), vec![span_of(source, "i64")]);
    }

    #[test]
    fn fn_body_without_tail() {
        let source = "fn f() -> i64 { 1; }\nfn main() {}";
        let err = check_err(source);
        assert_eq!(err.message, "mismatched types: expected `i64`, found `()`");
        assert_eq!(err.span, span_of(source, "i64"));
        assert_eq!(
            err.notes,
            vec!["the function body has no tail expression, so it evaluates to `()`"]
        );
    }

    #[test]
    fn unit_fn_with_value_tail() {
        let source = "fn f() { 1 }\nfn main() {}";
        let err = check_err(source);
        assert_eq!(err.message, "mismatched types: expected `()`, found `i64`");
        assert_eq!(err.span, span_of(source, "1"));
    }

    #[test]
    fn block_like_statement_without_semicolon_must_be_unit() {
        check_ok("fn main() { if true { } let a = 1; }");
        check_ok("fn main() { if true { 1 } else { 2 }; let a = 1; }");
        let source = "fn main() -> i64 { if true { 1 } else { 2 } 3 }";
        let err = check_err(source);
        assert_eq!(err.message, "mismatched types: expected `()`, found `i64`");
        assert_eq!(err.span, span_of(source, "if true { 1 } else { 2 }"));
    }

    // ---- HIR shape ----------------------------------------------------

    #[test]
    fn calls_and_fields_are_resolved() {
        let program = check_ok(
            "struct P { a: i64, b: i64 }\n\
             fn get(p: P) -> i64 { p.b }\n\
             fn main() -> i64 { get(P { a: 1, b: 2 }) }",
        );
        assert_eq!(program.main, FnId(1));
        let hir::ExprKind::Field { index, .. } = &program.fns[0].body.tail.as_ref().unwrap().kind
        else {
            panic!("expected a field access");
        };
        assert_eq!(*index, 1);
        let hir::ExprKind::Call { func, .. } = &program.fns[1].body.tail.as_ref().unwrap().kind
        else {
            panic!("expected a call");
        };
        assert_eq!(*func, FnId(0));
    }

    #[test]
    fn example_programs_type_check() {
        let examples = [
            include_str!("../examples/fib.rs"),
            include_str!("../examples/factorial.rs"),
            include_str!("../examples/point.rs"),
            include_str!("../examples/gcd.rs"),
            include_str!("../examples/primes.rs"),
            include_str!("../examples/rect.rs"),
        ];
        for source in examples {
            check_ok(source);
        }
    }
}
