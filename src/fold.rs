//! Constant folding on the HIR, the first `-O1` pass.
//!
//! Rewrites, bottom-up and repeated until nothing changes:
//!
//! - Unary and binary operators on literals, computed with Rust's runtime
//!   semantics: `+ - *` and unary `-` wrap, `/` and `%` truncate toward
//!   zero, comparisons give a `bool`.
//! - A division or remainder that would panic (by zero, or `i64::MIN / -1`)
//!   is never folded: it must still panic at runtime. It gets a warning
//!   instead, as in rustc.
//! - `&&` and `||` whose left side is a literal.
//! - `if true` / `if false`, replaced by the branch that runs, but only if
//!   that branch has the same type as the `if`. (`if true { return 1; }`
//!   has type `()` while its block has type `!`; such cases are left
//!   alone.)
//! - A block with no statements, replaced by its tail.
//! - `x + 0`, `0 + x`, `x - 0`, `x * 1`, `1 * x` become `x`, and `x * 0`,
//!   `0 * x` become `0`, when `x` is pure (see `is_pure`).
//!
//! Every replacement has the type of the expression it replaces, so the
//! rest of the compiler sees a well-typed program.

use crate::ast::{BinaryOp, UnaryOp};
use crate::error::CompileError;
use crate::hir::{Block, ElseBranch, Expr, ExprKind, Program, StmtKind};
use crate::span::Span;
use crate::types::Ty;

/// Folds every function in `program`, and returns the warnings found.
pub fn fold_program(program: &mut Program) -> Vec<CompileError> {
    let mut folder = Folder {
        changed: false,
        warnings: Vec::new(),
    };
    for def in &mut program.fns {
        loop {
            folder.changed = false;
            folder.block(&mut def.body);
            if !folder.changed {
                break;
            }
        }
    }
    folder.warnings
}

/// Can evaluating `expr` be skipped, or done once instead of not at all,
/// without changing what the program does? True if it has no effects, always
/// finishes, and can't panic: no calls, assignments, `break`, `return`,
/// loops, or division that might panic.
pub fn is_pure(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::IntLit(_) | ExprKind::BoolLit(_) | ExprKind::UnitLit | ExprKind::Local(_) => true,
        ExprKind::Unary { expr: operand, .. } => is_pure(operand),
        ExprKind::Binary { op, lhs, rhs } => {
            if (*op == BinaryOp::Div || *op == BinaryOp::Rem) && !is_safe_divisor(rhs) {
                return false;
            }
            is_pure(lhs) && is_pure(rhs)
        }
        ExprKind::Field { base, .. } => is_pure(base),
        ExprKind::StructLit { fields, .. } => {
            for field in fields {
                if !is_pure(field) {
                    return false;
                }
            }
            true
        }
        ExprKind::If {
            cond,
            then_block,
            else_branch,
        } => {
            let else_is_pure = match else_branch {
                None => true,
                Some(ElseBranch::Block(block)) => is_pure_block(block),
                Some(ElseBranch::If(else_if)) => is_pure(else_if),
            };
            is_pure(cond) && is_pure_block(then_block) && else_is_pure
        }
        ExprKind::Block(block) => is_pure_block(block),
        // A loop might not finish.
        ExprKind::While { .. } | ExprKind::Loop { .. } => false,
        // Printing is an effect: never folded or dropped.
        ExprKind::Print(_) => false,
        ExprKind::Call { .. } | ExprKind::Assign { .. } | ExprKind::Break | ExprKind::Return(_) => {
            false
        }
    }
}

/// A block is pure if all its parts are. A `let` only writes a local that
/// is new, which nothing outside the block can see.
fn is_pure_block(block: &Block) -> bool {
    for stmt in &block.stmts {
        let expr = match &stmt.kind {
            StmtKind::Let { init, .. } => init,
            StmtKind::Expr { expr, .. } => expr,
        };
        if !is_pure(expr) {
            return false;
        }
    }
    match &block.tail {
        Some(tail) => is_pure(tail),
        None => true,
    }
}

/// A divisor that can never make `/` or `%` panic: a literal other than 0
/// and -1.
fn is_safe_divisor(divisor: &Expr) -> bool {
    match divisor.kind {
        ExprKind::IntLit(value) => value != 0 && value != -1,
        _ => false,
    }
}

/// If `lhs op rhs` panics, the panic message.
pub fn division_panic(op: BinaryOp, lhs: i64, rhs: i64) -> Option<&'static str> {
    let divide = op == BinaryOp::Div;
    if rhs == 0 {
        if divide {
            return Some("attempt to divide by zero");
        }
        return Some("attempt to calculate the remainder with a divisor of zero");
    }
    if lhs == i64::MIN && rhs == -1 {
        if divide {
            return Some("attempt to divide with overflow");
        }
        return Some("attempt to calculate the remainder with overflow");
    }
    None
}

struct Folder {
    /// Did this pass change anything?
    changed: bool,
    warnings: Vec<CompileError>,
}

impl Folder {
    fn block(&mut self, block: &mut Block) {
        for stmt in &mut block.stmts {
            match &mut stmt.kind {
                StmtKind::Let { init, .. } => self.expr(init),
                StmtKind::Expr { expr, .. } => self.expr(expr),
            }
        }
        if let Some(tail) = &mut block.tail {
            self.expr(tail);
        }
    }

    /// Folds the children of `expr`, then `expr` itself.
    fn expr(&mut self, expr: &mut Expr) {
        match &mut expr.kind {
            ExprKind::IntLit(_)
            | ExprKind::BoolLit(_)
            | ExprKind::UnitLit
            | ExprKind::Local(_)
            | ExprKind::Break
            | ExprKind::Return(None) => {}
            ExprKind::Unary { expr: operand, .. } => self.expr(operand),
            ExprKind::Binary { lhs, rhs, .. } => {
                self.expr(lhs);
                self.expr(rhs);
            }
            // The target is a place (a local or fields of one): nothing in
            // it can be folded.
            ExprKind::Assign { value, .. } => self.expr(value),
            ExprKind::Call { args, .. } => {
                for arg in args {
                    self.expr(arg);
                }
            }
            ExprKind::Print(arg) => self.expr(arg),
            ExprKind::Field { base, .. } => self.expr(base),
            ExprKind::StructLit { fields, .. } => {
                for field in fields {
                    self.expr(field);
                }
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
            ExprKind::Return(Some(value)) => self.expr(value),
            ExprKind::Block(block) => self.block(block),
        }

        if let Some(folded) = self.fold(expr) {
            assert_eq!(folded.ty, expr.ty, "folding must keep the type");
            *expr = folded;
            self.changed = true;
        }
    }

    /// The simpler expression `expr` can be replaced with, if any. May take
    /// parts out of `expr`, which is then thrown away.
    fn fold(&mut self, expr: &mut Expr) -> Option<Expr> {
        let span = expr.span;
        let ty = expr.ty;
        match &mut expr.kind {
            ExprKind::Unary { op, expr: operand } => match (*op, &operand.kind) {
                (UnaryOp::Neg, ExprKind::IntLit(value)) => Some(int(value.wrapping_neg(), span)),
                (UnaryOp::Not, ExprKind::BoolLit(value)) => Some(boolean(!*value, span)),
                _ => None,
            },
            ExprKind::Binary { op, lhs, rhs } => self.fold_binary(*op, lhs, rhs, span),
            ExprKind::If {
                cond,
                then_block,
                else_branch,
            } => {
                let ExprKind::BoolLit(taken) = cond.kind else {
                    return None;
                };
                let branch_ty = if taken {
                    then_block.ty
                } else {
                    match else_branch {
                        None => Ty::Unit,
                        Some(ElseBranch::Block(block)) => block.ty,
                        Some(ElseBranch::If(else_if)) => else_if.ty,
                    }
                };
                if branch_ty != ty {
                    return None;
                }
                let branch = if taken {
                    block_expr(take_block(then_block))
                } else {
                    match else_branch.take() {
                        None => Expr {
                            kind: ExprKind::UnitLit,
                            ty: Ty::Unit,
                            span,
                        },
                        Some(ElseBranch::Block(block)) => block_expr(block),
                        Some(ElseBranch::If(else_if)) => *else_if,
                    }
                };
                Some(branch)
            }
            // A block with nothing but a tail is its tail, and an empty
            // block is `()`. (Locals are already resolved, so dropping the
            // scope changes nothing.)
            ExprKind::Block(block) if block.stmts.is_empty() => match &mut block.tail {
                Some(tail) if tail.ty == ty => Some(take(tail)),
                None if ty == Ty::Unit => Some(Expr {
                    kind: ExprKind::UnitLit,
                    ty,
                    span,
                }),
                _ => None,
            },
            _ => None,
        }
    }

    fn fold_binary(
        &mut self,
        op: BinaryOp,
        lhs: &mut Expr,
        rhs: &mut Expr,
        span: Span,
    ) -> Option<Expr> {
        // `&&` and `||` with a literal on the left: the left side decides
        // whether the right side runs at all.
        if op == BinaryOp::And || op == BinaryOp::Or {
            let ExprKind::BoolLit(left) = lhs.kind else {
                return None;
            };
            let right_decides = (op == BinaryOp::And) == left;
            if !right_decides {
                // false && _ is false, true || _ is true.
                return Some(boolean(left, span));
            }
            if rhs.ty != Ty::Bool {
                // The right side diverges; keep the `bool` type.
                return None;
            }
            return Some(take(rhs));
        }

        if let (ExprKind::IntLit(a), ExprKind::IntLit(b)) = (&lhs.kind, &rhs.kind) {
            return self.fold_ints(op, *a, *b, span);
        }
        if let (ExprKind::BoolLit(a), ExprKind::BoolLit(b)) = (&lhs.kind, &rhs.kind) {
            return match op {
                BinaryOp::Eq => Some(boolean(a == b, span)),
                BinaryOp::Ne => Some(boolean(a != b, span)),
                _ => None,
            };
        }
        fold_identity(op, lhs, rhs, span)
    }

    fn fold_ints(&mut self, op: BinaryOp, a: i64, b: i64, span: Span) -> Option<Expr> {
        let value = match op {
            BinaryOp::Add => a.wrapping_add(b),
            BinaryOp::Sub => a.wrapping_sub(b),
            BinaryOp::Mul => a.wrapping_mul(b),
            BinaryOp::Div | BinaryOp::Rem => {
                if let Some(message) = division_panic(op, a, b) {
                    self.warn_panic(span, message);
                    return None;
                }
                // Rust's `/` and `%` on i64 truncate toward zero, like idiv.
                if op == BinaryOp::Div { a / b } else { a % b }
            }
            BinaryOp::Eq => return Some(boolean(a == b, span)),
            BinaryOp::Ne => return Some(boolean(a != b, span)),
            BinaryOp::Lt => return Some(boolean(a < b, span)),
            BinaryOp::Le => return Some(boolean(a <= b, span)),
            BinaryOp::Gt => return Some(boolean(a > b, span)),
            BinaryOp::Ge => return Some(boolean(a >= b, span)),
            BinaryOp::And | BinaryOp::Or => unreachable!("typeck: && and || take bools"),
        };
        Some(int(value, span))
    }

    /// Warns about an operation that always panics. The pass revisits the
    /// same expression until nothing changes, so each warns only once.
    fn warn_panic(&mut self, span: Span, message: &str) {
        for warning in &self.warnings {
            if warning.span == span {
                return;
            }
        }
        self.warnings.push(panic_warning(span, message));
    }
}

/// The warning for an operation at `span` that always panics with
/// `message`. The TAC folder (`cfg.rs`) gives the same one.
pub fn panic_warning(span: Span, message: &str) -> CompileError {
    CompileError::warning("this operation will panic at runtime", span).with_note(message)
}

/// `x + 0`, `x * 1`, `x * 0` and friends, for a pure `x`.
fn fold_identity(op: BinaryOp, lhs: &mut Expr, rhs: &mut Expr, span: Span) -> Option<Expr> {
    let left = literal(lhs);
    let right = literal(rhs);
    match op {
        BinaryOp::Add | BinaryOp::Sub if right == Some(0) && is_pure(lhs) => Some(take(lhs)),
        BinaryOp::Add if left == Some(0) && is_pure(rhs) => Some(take(rhs)),
        BinaryOp::Mul if right == Some(1) && is_pure(lhs) => Some(take(lhs)),
        BinaryOp::Mul if left == Some(1) && is_pure(rhs) => Some(take(rhs)),
        BinaryOp::Mul if (left == Some(0) || right == Some(0)) && is_pure(lhs) && is_pure(rhs) => {
            Some(int(0, span))
        }
        _ => None,
    }
}

fn literal(expr: &Expr) -> Option<i64> {
    match expr.kind {
        ExprKind::IntLit(value) => Some(value),
        _ => None,
    }
}

fn int(value: i64, span: Span) -> Expr {
    Expr {
        kind: ExprKind::IntLit(value),
        ty: Ty::I64,
        span,
    }
}

fn boolean(value: bool, span: Span) -> Expr {
    Expr {
        kind: ExprKind::BoolLit(value),
        ty: Ty::Bool,
        span,
    }
}

fn block_expr(block: Block) -> Expr {
    Expr {
        ty: block.ty,
        span: block.span,
        kind: ExprKind::Block(block),
    }
}

/// Moves `expr` out, leaving a `()` literal in its place.
fn take(expr: &mut Expr) -> Expr {
    let placeholder = Expr {
        kind: ExprKind::UnitLit,
        ty: Ty::Unit,
        span: expr.span,
    };
    std::mem::replace(expr, placeholder)
}

/// Moves `block` out, leaving an empty block in its place.
fn take_block(block: &mut Block) -> Block {
    let placeholder = Block {
        stmts: Vec::new(),
        tail: None,
        ty: Ty::Unit,
        span: block.span,
    };
    std::mem::replace(block, placeholder)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer::tokenize;
    use crate::parser::parse_program;
    use crate::typeck::check_program;

    /// Type-checks and folds `source`, returning the program and warnings.
    fn fold_source(source: &str) -> (Program, Vec<CompileError>) {
        let tokens = tokenize(source).unwrap();
        let mut program = check_program(&parse_program(&tokens).unwrap()).unwrap();
        let warnings = fold_program(&mut program);
        (program, warnings)
    }

    /// The folded tail of `body` in a function returning `ty`, with a
    /// local `x: i64` and a local `b: bool` in scope.
    fn fold_tail(ty: &str, body: &str) -> Expr {
        let source = format!(
            "fn f() -> i64 {{ 7 }}\n\
             fn g() -> {ty} {{ let x = 5; let b = true; {body} }}\n\
             fn main() {{}}"
        );
        let (program, warnings) = fold_source(&source);
        assert!(warnings.is_empty(), "unexpected warnings for {body}");
        *program.fns[1].body.tail.clone().expect("g has a tail")
    }

    fn folds_to_int(body: &str, expected: i64) {
        let tail = fold_tail("i64", body);
        assert_eq!(tail.kind, ExprKind::IntLit(expected), "{body}");
    }

    fn folds_to_bool(body: &str, expected: bool) {
        let tail = fold_tail("bool", body);
        assert_eq!(tail.kind, ExprKind::BoolLit(expected), "{body}");
    }

    fn is_local(expr: &Expr) -> bool {
        matches!(expr.kind, ExprKind::Local(_))
    }

    #[test]
    fn arithmetic_wraps_like_rust_release_builds() {
        folds_to_int("9223372036854775807 + 1", i64::MIN);
        folds_to_int("-9223372036854775808 - 1", i64::MAX);
        folds_to_int("4611686018427387904 * 4", 0);
        folds_to_int("-(-9223372036854775808)", i64::MIN);
        folds_to_int("2 + 3 * 4", 14);
    }

    #[test]
    fn division_truncates_toward_zero() {
        folds_to_int("-7 / 2", -3);
        folds_to_int("-7 % 2", -1);
        folds_to_int("7 % -2", 1);
        folds_to_int("-9223372036854775808 / 1", i64::MIN);
    }

    #[test]
    fn comparisons_and_not() {
        folds_to_bool("1 < 2", true);
        folds_to_bool("2 <= 1", false);
        folds_to_bool("3 > 3", false);
        folds_to_bool("3 >= 3", true);
        folds_to_bool("4 == 4", true);
        folds_to_bool("4 != 4", false);
        folds_to_bool("true == false", false);
        folds_to_bool("!true", false);
        folds_to_bool("!(1 > 2)", true);
    }

    #[test]
    fn panicking_division_is_not_folded_but_warned_about() {
        let cases = [
            ("1 / 0", "attempt to divide by zero"),
            (
                "1 % 0",
                "attempt to calculate the remainder with a divisor of zero",
            ),
            (
                "-9223372036854775808 / -1",
                "attempt to divide with overflow",
            ),
            (
                "-9223372036854775808 % -1",
                "attempt to calculate the remainder with overflow",
            ),
            // Folding the divisor first exposes the zero.
            ("10 / (3 - 3)", "attempt to divide by zero"),
        ];
        for (body, message) in cases {
            let source = format!("fn main() -> i64 {{ {body} }}");
            let (program, warnings) = fold_source(&source);
            let tail = program.fns[0].body.tail.clone().unwrap();
            assert!(
                matches!(tail.kind, ExprKind::Binary { .. }),
                "{body} was folded"
            );
            assert_eq!(
                warnings.len(),
                1,
                "{body}: one warning, even after several passes"
            );
            assert_eq!(warnings[0].message, "this operation will panic at runtime");
            assert_eq!(warnings[0].notes, vec![message.to_string()]);
        }
    }

    #[test]
    fn short_circuit_with_a_literal_left_side() {
        folds_to_bool("false && f() > 0", false);
        folds_to_bool("true || f() > 0", true);
        // The right side is what's left; it still runs.
        let tail = fold_tail("bool", "true && f() > 0");
        assert!(matches!(
            tail.kind,
            ExprKind::Binary {
                op: BinaryOp::Gt,
                ..
            }
        ));
        let tail = fold_tail("bool", "false || b");
        assert!(is_local(&tail));
        // A non-literal left side is left alone.
        let tail = fold_tail("bool", "b && true");
        assert!(matches!(
            tail.kind,
            ExprKind::Binary {
                op: BinaryOp::And,
                ..
            }
        ));
    }

    #[test]
    fn if_with_a_literal_condition_becomes_the_taken_branch() {
        folds_to_int("if true { 1 } else { 2 }", 1);
        folds_to_int("if 1 > 2 { 1 } else if false { 2 } else { 3 }", 3);
        assert!(is_local(&fold_tail("i64", "if false { 1 } else { x }")));
        // `if false { ... }` without else is just `()`.
        let tail = fold_tail("()", "if false { f(); }");
        assert_eq!(tail.kind, ExprKind::UnitLit);
    }

    #[test]
    fn if_is_not_folded_when_the_type_would_change() {
        // The `if` has type `()`, the block `{ return 1; }` has type `!`.
        let (program, _) = fold_source("fn main() -> i64 { if true { return 1; } 2 }");
        let StmtKind::Expr { expr, .. } = &program.fns[0].body.stmts[0].kind else {
            panic!("expected an expression statement");
        };
        assert!(matches!(expr.kind, ExprKind::If { .. }));
        // But `if false { return 1; }` becomes `()`, whose type matches.
        let (program, _) = fold_source("fn main() -> i64 { if false { return 1; } 2 }");
        let StmtKind::Expr { expr, .. } = &program.fns[0].body.stmts[0].kind else {
            panic!("expected an expression statement");
        };
        assert_eq!(expr.kind, ExprKind::UnitLit);
    }

    #[test]
    fn identities_on_pure_operands() {
        assert!(is_local(&fold_tail("i64", "x + 0")));
        assert!(is_local(&fold_tail("i64", "0 + x")));
        assert!(is_local(&fold_tail("i64", "x - 0")));
        assert!(is_local(&fold_tail("i64", "x * 1")));
        assert!(is_local(&fold_tail("i64", "1 * x")));
        folds_to_int("x * 0", 0);
        folds_to_int("0 * (x + x * 2)", 0);
        folds_to_int("(x / 3) * 0", 0);
    }

    #[test]
    fn identities_never_drop_effects() {
        // A call must still happen.
        for body in ["f() * 0", "0 * f()", "f() + 0", "f() * 1"] {
            let tail = fold_tail("i64", body);
            assert!(
                matches!(tail.kind, ExprKind::Binary { .. }),
                "{body} was folded"
            );
        }
        // So must a division that might panic.
        let tail = fold_tail("i64", "(10 / x) * 0");
        assert!(matches!(tail.kind, ExprKind::Binary { .. }));
        // `0 - x` is not `x`, and `x - x` is not folded at all.
        assert!(matches!(
            fold_tail("i64", "0 - x").kind,
            ExprKind::Binary { .. }
        ));
    }

    #[test]
    fn purity() {
        let (program, _) = fold_source(
            "fn f() -> i64 { 1 }\n\
             fn main() {\n\
                 let mut x = 1;\n\
                 x + 2;\n\
                 { let y = x; y * 3 };\n\
                 x / 3;\n\
                 x / 0;\n\
                 x / -1;\n\
                 f();\n\
                 x = 2;\n\
                 if x > 0 { 1 } else { 2 };\n\
                 if x > 0 { f() } else { 2 };\n\
                 while false {}\n\
             }",
        );
        let expected = [true, true, true, false, false, false, false, true, false];
        let stmts = &program.fns[1].body.stmts;
        // Skip `let mut x = 1;`.
        for (index, pure) in expected.iter().enumerate() {
            let StmtKind::Expr { expr, .. } = &stmts[index + 1].kind else {
                panic!("expected an expression statement");
            };
            assert_eq!(is_pure(expr), *pure, "statement {}", index + 2);
        }
        // The tail, `while false {}`: loops count as impure.
        let tail = program.fns[1].body.tail.as_ref().unwrap();
        assert!(!is_pure(tail));
    }

    #[test]
    fn folds_until_nothing_changes() {
        folds_to_int(
            "if (2 * 3 == 6) && !(1 > 2) { (x * 0 + 4) * (1 + 0) } else { f() }",
            4,
        );
    }
}
