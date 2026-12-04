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
        // There is nothing to point at, so point at the end of the file.
        let end = program.span.end;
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
