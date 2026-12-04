//! Parser: turns the token stream into an AST.
//!
//! Items and statements are parsed by plain recursive descent, one method
//! per grammar rule. Expressions use Pratt parsing (binding powers); see
//! `parse_expr_bp`.
//!
//! Operator precedence, from lowest to highest:
//!
//! ```text
//! =                     right-associative
//! ||                    left-associative
//! &&                    left-associative
//! == != < <= > >=       non-associative: `a < b < c` is an error
//! + -                   left-associative
//! * / %                 left-associative
//! - !    (unary)        prefix
//! f(...)  .field        postfix
//! ```
//!
//! Grammar, informally:
//!
//! ```text
//! program     = item* EOF
//! item        = fn_decl | struct_decl
//! fn_decl     = "fn" IDENT "(" params? ")" ("->" type)? block
//! params      = param ("," param)* ","?
//! param       = IDENT ":" type
//! struct_decl = "struct" IDENT "{" fields? "}"
//! fields      = field ("," field)* ","?
//! field       = IDENT ":" type
//! type        = IDENT | "(" ")"
//! block       = "{" stmt* expr? "}"
//! stmt        = "let" "mut"? IDENT (":" type)? "=" expr ";"
//!             | block_like_expr ";"?      -- if, while, loop, { ... }
//!             | expr ";"
//!             | ";"
//! ```
//!
//! Struct literals and conditions: in `if x { ... }`, the `{` could start
//! a struct literal `x { ... }` or the `if` body. As in Rust, struct
//! literals are not allowed directly in the condition of an `if` or
//! `while`, so this is always the body. Inside parentheses, a block, or call
//! arguments in a condition they are allowed again:
//! `if (P { x: 1 }).x > 0 { ... }` works. The `no_struct_literal` flag
//! threaded through expression parsing implements this.
//!
//! The parser stops at the first error.

use crate::ast::{BinaryOp, Block, ElseBranch, Expr, ExprKind, Field, FnDecl, Item, Name, Param};
use crate::ast::{Program, Stmt, StmtKind, StructDecl, Type, TypeKind, UnaryOp};
use crate::error::CompileError;
use crate::span::Span;
use crate::token::{MAX_INT_LITERAL, Token, TokenKind};

// Binding powers for Pratt parsing. Each infix operator has a left and a
// right binding power. While parsing with a minimum power `min_bp`, an
// operator is only taken if its left power is at least `min_bp`; its
// right-hand side is then parsed with `min_bp` set to the right power.
//
// Left power < right power makes an operator left-associative: in
// `a - b - c`, the right side of the first `-` is parsed with min_bp 10, so
// it stops before the second `-` (left power 9). Right power < left power
// makes it right-associative, as for `=`.
const ASSIGN_BP: (u8, u8) = (2, 1);
const OR_BP: (u8, u8) = (3, 4);
const AND_BP: (u8, u8) = (5, 6);
const COMPARISON_BP: (u8, u8) = (7, 8);
const ADDITIVE_BP: (u8, u8) = (9, 10);
const MULTIPLICATIVE_BP: (u8, u8) = (11, 12);
/// Right binding power of the prefix operators `-` and `!`.
const PREFIX_BP: u8 = 13;
/// Left binding power of the postfix operators: calls and field access.
const POSTFIX_BP: u8 = 14;

/// An operator that can appear between two expressions.
#[derive(Clone, Copy)]
enum InfixOp {
    Assign,
    Binary(BinaryOp),
}

impl InfixOp {
    fn from_token(kind: &TokenKind) -> Option<InfixOp> {
        let op = match kind {
            TokenKind::Eq => return Some(InfixOp::Assign),
            TokenKind::OrOr => BinaryOp::Or,
            TokenKind::AndAnd => BinaryOp::And,
            TokenKind::EqEq => BinaryOp::Eq,
            TokenKind::NotEq => BinaryOp::Ne,
            TokenKind::Lt => BinaryOp::Lt,
            TokenKind::Le => BinaryOp::Le,
            TokenKind::Gt => BinaryOp::Gt,
            TokenKind::Ge => BinaryOp::Ge,
            TokenKind::Plus => BinaryOp::Add,
            TokenKind::Minus => BinaryOp::Sub,
            TokenKind::Star => BinaryOp::Mul,
            TokenKind::Slash => BinaryOp::Div,
            TokenKind::Percent => BinaryOp::Rem,
            _ => return None,
        };
        Some(InfixOp::Binary(op))
    }

    fn binding_power(self) -> (u8, u8) {
        match self {
            InfixOp::Assign => ASSIGN_BP,
            InfixOp::Binary(op) => match op {
                BinaryOp::Or => OR_BP,
                BinaryOp::And => AND_BP,
                BinaryOp::Eq
                | BinaryOp::Ne
                | BinaryOp::Lt
                | BinaryOp::Le
                | BinaryOp::Gt
                | BinaryOp::Ge => COMPARISON_BP,
                BinaryOp::Add | BinaryOp::Sub => ADDITIVE_BP,
                BinaryOp::Mul | BinaryOp::Div | BinaryOp::Rem => MULTIPLICATIVE_BP,
            },
        }
    }

    fn is_comparison(self) -> bool {
        match self {
            InfixOp::Assign => false,
            InfixOp::Binary(op) => op.is_comparison(),
        }
    }
}

/// Parses a whole program. `tokens` must end with `Eof`, as the lexer's
/// output always does.
pub fn parse_program(tokens: &[Token]) -> Result<Program, CompileError> {
    let mut parser = Parser::new(tokens);
    parser.parse_program()
}

struct Parser<'t> {
    tokens: &'t [Token],
    /// Index of the next unread token.
    pos: usize,
}

impl<'t> Parser<'t> {
    fn new(tokens: &'t [Token]) -> Parser<'t> {
        let ends_with_eof = match tokens.last() {
            Some(token) => token.kind == TokenKind::Eof,
            None => false,
        };
        assert!(ends_with_eof, "token stream must end with Eof");
        Parser { tokens, pos: 0 }
    }

    // ---- Token helpers ------------------------------------------------

    /// The next unread token. Past the end, this keeps returning `Eof`.
    fn peek(&self) -> &'t Token {
        self.peek_nth(0)
    }

    /// The token `n` places after the next unread one.
    fn peek_nth(&self, n: usize) -> &'t Token {
        let index = self.pos + n;
        if index < self.tokens.len() {
            &self.tokens[index]
        } else {
            &self.tokens[self.tokens.len() - 1]
        }
    }

    fn peek_kind(&self) -> &'t TokenKind {
        &self.peek().kind
    }

    /// Is the next token of this kind? Only meaningful for kinds without a
    /// payload (everything except `Int` and `Ident`).
    fn at(&self, kind: &TokenKind) -> bool {
        self.peek_kind() == kind
    }

    /// Consumes and returns the next token. `Eof` is never consumed.
    fn advance(&mut self) -> &'t Token {
        let token = self.peek();
        if token.kind != TokenKind::Eof {
            self.pos += 1;
        }
        token
    }

    /// Consumes the next token if it is of this kind.
    fn eat(&mut self, kind: &TokenKind) -> Option<&'t Token> {
        if self.at(kind) {
            Some(self.advance())
        } else {
            None
        }
    }

    /// Consumes the next token, which must be of this kind.
    fn expect(&mut self, kind: &TokenKind) -> Result<&'t Token, CompileError> {
        if self.at(kind) {
            Ok(self.advance())
        } else {
            Err(self.error_expected(&format!("`{kind}`")))
        }
    }

    /// Consumes a `;` ending a statement.
    ///
    /// Unlike other errors, a missing `;` is reported just after the
    /// previous token, not at the next one, which is usually on the next
    /// line: that is where the `;` needs to go.
    fn expect_semicolon(&mut self) -> Result<&'t Token, CompileError> {
        match self.eat(&TokenKind::Semicolon) {
            Some(semicolon) => Ok(semicolon),
            None => Err(self.missing_semicolon()),
        }
    }

    fn missing_semicolon(&self) -> CompileError {
        let mut error = self.error_expected("`;`");
        error.span = self.after_previous_token();
        error
    }

    /// Consumes an identifier. `what` describes it for the error message,
    /// e.g. "function name".
    fn expect_name(&mut self, what: &str) -> Result<Name, CompileError> {
        let token = self.peek();
        match &token.kind {
            TokenKind::Ident(text) => {
                self.advance();
                Ok(Name {
                    text: text.clone(),
                    span: token.span,
                })
            }
            _ => Err(self.error_expected(what)),
        }
    }

    /// An empty span just after the last consumed token.
    fn after_previous_token(&self) -> Span {
        let end = if self.pos == 0 {
            0
        } else {
            self.tokens[self.pos - 1].span.end
        };
        Span::new(end, end)
    }

    /// Builds "expected X, found Y" for the next token.
    ///
    /// The error points at the unexpected token, except at end of file:
    /// there it points just after the last real token, so the message
    /// shows the line where the input stopped rather than an empty line.
    fn error_expected(&self, expected: &str) -> CompileError {
        let found = self.peek();
        if found.kind == TokenKind::Eof {
            return CompileError::new(
                format!("expected {expected}, found end of file"),
                self.after_previous_token(),
            );
        }
        CompileError::new(
            format!("expected {expected}, found `{}`", found.kind),
            found.span,
        )
    }

    /// Parses `item, item, ..., close`, allowing a trailing comma, and
    /// consumes the closing token. The opening token must already have been
    /// consumed. Returns the items and the closing token.
    fn parse_comma_separated<T>(
        &mut self,
        close: &TokenKind,
        parse_one: fn(&mut Self) -> Result<T, CompileError>,
    ) -> Result<(Vec<T>, &'t Token), CompileError> {
        let mut items = Vec::new();
        loop {
            if self.at(close) {
                break;
            }
            items.push(parse_one(self)?);
            if self.eat(&TokenKind::Comma).is_some() {
                continue;
            }
            if !self.at(close) {
                return Err(self.error_expected(&format!("`,` or `{close}`")));
            }
        }
        let close_token = self.expect(close)?;
        Ok((items, close_token))
    }

    // ---- Items --------------------------------------------------------

    fn parse_program(&mut self) -> Result<Program, CompileError> {
        let mut items = Vec::new();
        // TODO(error recovery): instead of returning on the first error,
        // record it and synchronize by skipping tokens up to the next `fn`
        // or `struct` at the top level (and to the next `;` or `}` inside a
        // block, in `parse_block`), so one run can report several errors.
        while !self.at(&TokenKind::Eof) {
            items.push(self.parse_item()?);
        }
        let end = self.peek().span.end;
        Ok(Program {
            items,
            span: Span::new(0, end),
        })
    }

    fn parse_item(&mut self) -> Result<Item, CompileError> {
        match self.peek_kind() {
            TokenKind::Fn => Ok(Item::Fn(self.parse_fn()?)),
            TokenKind::Struct => Ok(Item::Struct(self.parse_struct()?)),
            _ => Err(self.error_expected("`fn` or `struct`")),
        }
    }

    fn parse_fn(&mut self) -> Result<FnDecl, CompileError> {
        let fn_token = self.expect(&TokenKind::Fn)?;
        let name = self.expect_name("function name")?;
        self.expect(&TokenKind::LParen)?;
        let (params, _) = self.parse_comma_separated(&TokenKind::RParen, Self::parse_param)?;
        let mut ret_ty = None;
        if self.eat(&TokenKind::Arrow).is_some() {
            ret_ty = Some(self.parse_type()?);
        }
        let body = self.parse_block()?;
        let span = Span::new(fn_token.span.start, body.span.end);
        Ok(FnDecl {
            name,
            params,
            ret_ty,
            body,
            span,
        })
    }

    fn parse_param(&mut self) -> Result<Param, CompileError> {
        let name = self.expect_name("parameter name")?;
        self.expect(&TokenKind::Colon)?;
        let ty = self.parse_type()?;
        let span = Span::new(name.span.start, ty.span.end);
        Ok(Param { name, ty, span })
    }

    fn parse_struct(&mut self) -> Result<StructDecl, CompileError> {
        let struct_token = self.expect(&TokenKind::Struct)?;
        let name = self.expect_name("struct name")?;
        self.expect(&TokenKind::LBrace)?;
        let (fields, close) =
            self.parse_comma_separated(&TokenKind::RBrace, Self::parse_field_decl)?;
        let span = Span::new(struct_token.span.start, close.span.end);
        Ok(StructDecl { name, fields, span })
    }

    fn parse_field_decl(&mut self) -> Result<Field, CompileError> {
        let name = self.expect_name("field name")?;
        self.expect(&TokenKind::Colon)?;
        let ty = self.parse_type()?;
        let span = Span::new(name.span.start, ty.span.end);
        Ok(Field { name, ty, span })
    }

    fn parse_type(&mut self) -> Result<Type, CompileError> {
        let token = self.peek();
        match &token.kind {
            TokenKind::Ident(name) => {
                self.advance();
                Ok(Type {
                    kind: TypeKind::Named(name.clone()),
                    span: token.span,
                })
            }
            TokenKind::LParen => {
                let open = self.advance();
                let close = self.expect(&TokenKind::RParen)?;
                Ok(Type {
                    kind: TypeKind::Unit,
                    span: Span::new(open.span.start, close.span.end),
                })
            }
            _ => Err(self.error_expected("type")),
        }
    }

    // ---- Blocks and statements ----------------------------------------

    fn parse_block(&mut self) -> Result<Block, CompileError> {
        let open = self.expect(&TokenKind::LBrace)?;
        let mut stmts = Vec::new();
        let mut tail = None;

        loop {
            match self.peek_kind() {
                TokenKind::RBrace => break,
                TokenKind::Eof => return Err(self.error_expected("`}`")),
                TokenKind::Semicolon => {
                    // A stray `;` is an empty statement, as in Rust.
                    self.advance();
                }
                TokenKind::Let => {
                    stmts.push(self.parse_let()?);
                }
                TokenKind::Fn | TokenKind::Struct => {
                    return Err(CompileError::new(
                        format!(
                            "`{}` items are not allowed inside functions; move it to the top level",
                            self.peek_kind()
                        ),
                        self.peek().span,
                    ));
                }
                _ => {
                    // As in Rust, a statement that starts with a block-like
                    // expression (`if`, `while`, `loop`, `{`) ends right
                    // after its closing `}`, and needs no `;`. In
                    // `if c { a } else { b } - 1`, the `- 1` is a separate
                    // statement. So for those we parse only the block-like
                    // expression itself, with no operators after it.
                    let block_like = starts_block_like(self.peek_kind());
                    let expr = if block_like {
                        self.parse_primary(false)?
                    } else {
                        self.parse_expr()?
                    };
                    if let Some(semicolon) = self.eat(&TokenKind::Semicolon) {
                        let span = Span::new(expr.span.start, semicolon.span.end);
                        stmts.push(Stmt {
                            kind: StmtKind::Expr {
                                expr,
                                has_semicolon: true,
                            },
                            span,
                        });
                    } else if self.at(&TokenKind::RBrace) {
                        // The last expression without a `;` is the block's
                        // value.
                        tail = Some(Box::new(expr));
                        break;
                    } else if block_like {
                        let span = expr.span;
                        stmts.push(Stmt {
                            kind: StmtKind::Expr {
                                expr,
                                has_semicolon: false,
                            },
                            span,
                        });
                    } else {
                        return Err(self.missing_semicolon());
                    }
                }
            }
        }

        let close = self.expect(&TokenKind::RBrace)?;
        Ok(Block {
            stmts,
            tail,
            span: Span::new(open.span.start, close.span.end),
        })
    }

    fn parse_let(&mut self) -> Result<Stmt, CompileError> {
        let let_token = self.expect(&TokenKind::Let)?;
        let mutable = self.eat(&TokenKind::Mut).is_some();
        let name = self.expect_name("variable name")?;
        let mut ty = None;
        if self.eat(&TokenKind::Colon).is_some() {
            ty = Some(self.parse_type()?);
        }
        self.expect(&TokenKind::Eq)?;
        let init = self.parse_expr()?;
        let semicolon = self.expect_semicolon()?;
        Ok(Stmt {
            kind: StmtKind::Let {
                name,
                mutable,
                ty,
                init,
            },
            span: Span::new(let_token.span.start, semicolon.span.end),
        })
    }

    // ---- Expressions --------------------------------------------------

    /// Parses an expression in which struct literals are allowed.
    fn parse_expr(&mut self) -> Result<Expr, CompileError> {
        self.parse_expr_bp(0, false)
    }

    /// The condition of an `if` or `while`, where a `{` must start the body
    /// rather than a struct literal.
    fn parse_condition(&mut self) -> Result<Expr, CompileError> {
        self.parse_expr_bp(0, true)
    }

    /// Pratt parser: parses an expression whose operators all bind at
    /// least as tightly as `min_bp`. See the binding power constants at the
    /// top of this file.
    ///
    /// `no_struct_literal` is passed down to every operand, so it covers the
    /// whole condition (`if a == P { ... }` does not parse `P { ... }`).
    /// Delimited sub-expressions reset it: see `parse_paren`, `parse_block`
    /// and call arguments.
    fn parse_expr_bp(&mut self, min_bp: u8, no_struct_literal: bool) -> Result<Expr, CompileError> {
        let mut lhs = self.parse_prefix(no_struct_literal)?;
        // Set when `lhs` was just built from a comparison at this level,
        // to reject chains like `a < b < c`.
        let mut lhs_is_comparison = false;

        loop {
            let next = self.peek_kind();

            if *next == TokenKind::LParen || *next == TokenKind::Dot {
                if POSTFIX_BP < min_bp {
                    break;
                }
                lhs = self.parse_postfix(lhs)?;
                lhs_is_comparison = false;
                continue;
            }

            let op = match InfixOp::from_token(next) {
                Some(op) => op,
                None => break,
            };
            let (left_bp, right_bp) = op.binding_power();
            if left_bp < min_bp {
                break;
            }

            if lhs_is_comparison && op.is_comparison() {
                return Err(CompileError::new(
                    "comparison operators cannot be chained; \
                     use `&&` to combine them, e.g. `a < b && b < c`",
                    self.peek().span,
                ));
            }
            if let InfixOp::Assign = op {
                if !is_assignable(&lhs) {
                    return Err(CompileError::new(
                        "invalid left-hand side of assignment",
                        lhs.span,
                    ));
                }
            }

            self.advance(); // the operator
            let rhs = self.parse_expr_bp(right_bp, no_struct_literal)?;
            let span = Span::new(lhs.span.start, rhs.span.end);
            let kind = match op {
                InfixOp::Assign => ExprKind::Assign {
                    target: Box::new(lhs),
                    value: Box::new(rhs),
                },
                InfixOp::Binary(binary_op) => ExprKind::Binary {
                    op: binary_op,
                    lhs: Box::new(lhs),
                    rhs: Box::new(rhs),
                },
            };
            lhs = expr(kind, span);
            lhs_is_comparison = op.is_comparison();
        }

        Ok(lhs)
    }

    /// Parses a prefix operator and its operand, or else a primary
    /// expression.
    fn parse_prefix(&mut self, no_struct_literal: bool) -> Result<Expr, CompileError> {
        let op = match self.peek_kind() {
            TokenKind::Minus => UnaryOp::Neg,
            TokenKind::Bang => UnaryOp::Not,
            _ => return self.parse_primary(no_struct_literal),
        };
        let op_token = self.advance();

        if op == UnaryOp::Neg {
            if let Some(min) = self.try_fold_i64_min(op_token) {
                return Ok(min);
            }
        }

        let operand = self.parse_expr_bp(PREFIX_BP, no_struct_literal)?;
        let span = Span::new(op_token.span.start, operand.span.end);
        let kind = ExprKind::Unary {
            op,
            expr: Box::new(operand),
        };
        Ok(expr(kind, span))
    }

    /// `9223372036854775808` (2^63) does not fit in an i64, but
    /// `-9223372036854775808` does: it is `i64::MIN`. Right after a unary
    /// minus, if the operand is exactly that literal, fold the two into a
    /// single `i64::MIN` literal.
    ///
    /// The literal must be the minus's whole operand. In
    /// `-9223372036854775808.x` the operand is `9223372036854775808.x`, so
    /// we don't fold, and the literal is then reported as out of range.
    fn try_fold_i64_min(&mut self, minus: &Token) -> Option<Expr> {
        let is_two_to_the_63 = match self.peek_kind() {
            TokenKind::Int(value) => *value == MAX_INT_LITERAL,
            _ => false,
        };
        if !is_two_to_the_63 {
            return None;
        }
        let followed_by_postfix = match self.peek_nth(1).kind {
            TokenKind::LParen | TokenKind::Dot => true,
            _ => false,
        };
        if followed_by_postfix {
            return None;
        }
        let literal = self.advance();
        let span = Span::new(minus.span.start, literal.span.end);
        Some(expr(ExprKind::IntLit(i64::MIN), span))
    }

    /// Parses one postfix operator applied to `base`: a call `(args)` or a
    /// field access `.name`.
    fn parse_postfix(&mut self, base: Expr) -> Result<Expr, CompileError> {
        if self.eat(&TokenKind::Dot).is_some() {
            let field = self.expect_name("field name")?;
            let span = Span::new(base.span.start, field.span.end);
            let kind = ExprKind::Field {
                base: Box::new(base),
                field,
            };
            return Ok(expr(kind, span));
        }

        // Only named functions can be called: `f(x)`, not `(f)(x)` or a
        // method call `p.len()`.
        let callee = match base.kind {
            ExprKind::Ident(text) => Name {
                text,
                span: base.span,
            },
            ExprKind::Field { field, .. } => {
                return Err(CompileError::new(
                    "method calls are not supported",
                    field.span,
                ));
            }
            _ => {
                return Err(CompileError::new(
                    "only named functions can be called",
                    base.span,
                ));
            }
        };
        self.expect(&TokenKind::LParen)?;
        let (args, close) = self.parse_comma_separated(&TokenKind::RParen, Self::parse_expr)?;
        let span = Span::new(callee.span.start, close.span.end);
        Ok(expr(ExprKind::Call { callee, args }, span))
    }

    /// Parses an expression that needs no operators: literals, names,
    /// struct literals, parentheses, and the keyword-introduced expressions.
    fn parse_primary(&mut self, no_struct_literal: bool) -> Result<Expr, CompileError> {
        let token = self.peek();
        match &token.kind {
            TokenKind::Int(value) => {
                self.advance();
                // The lexer allows 2^63 so that `-9223372036854775808` can
                // be written; anywhere else it does not fit in an i64.
                if *value > i64::MAX as u64 {
                    return Err(CompileError::new(
                        "integer literal out of range for i64",
                        token.span,
                    ));
                }
                Ok(expr(ExprKind::IntLit(*value as i64), token.span))
            }
            TokenKind::True => {
                self.advance();
                Ok(expr(ExprKind::BoolLit(true), token.span))
            }
            TokenKind::False => {
                self.advance();
                Ok(expr(ExprKind::BoolLit(false), token.span))
            }
            TokenKind::Ident(text) => {
                self.advance();
                if self.at(&TokenKind::LBrace) && !no_struct_literal {
                    let name = Name {
                        text: text.clone(),
                        span: token.span,
                    };
                    return self.parse_struct_literal(name);
                }
                Ok(expr(ExprKind::Ident(text.clone()), token.span))
            }
            TokenKind::LParen => self.parse_paren(),
            TokenKind::LBrace => {
                let block = self.parse_block()?;
                let span = block.span;
                Ok(expr(ExprKind::Block(block), span))
            }
            TokenKind::If => self.parse_if(),
            TokenKind::While => self.parse_while(),
            TokenKind::Loop => self.parse_loop(),
            TokenKind::Break => {
                self.advance();
                Ok(expr(ExprKind::Break, token.span))
            }
            TokenKind::Return => self.parse_return(no_struct_literal),
            _ => Err(self.error_expected("expression")),
        }
    }

    /// `Name { field: value, ... }`. The name has already been consumed.
    fn parse_struct_literal(&mut self, name: Name) -> Result<Expr, CompileError> {
        self.expect(&TokenKind::LBrace)?;
        let (fields, close) =
            self.parse_comma_separated(&TokenKind::RBrace, Self::parse_field_init)?;
        let span = Span::new(name.span.start, close.span.end);
        Ok(expr(ExprKind::StructLit { name, fields }, span))
    }

    /// `field: value` inside a struct literal.
    fn parse_field_init(&mut self) -> Result<(Name, Expr), CompileError> {
        let name = self.expect_name("field name")?;
        self.expect(&TokenKind::Colon)?;
        let value = self.parse_expr()?;
        Ok((name, value))
    }

    /// `()` or `( expr )`. Struct literals are allowed inside the
    /// parentheses even within a condition. A parenthesized expression is returned as the
    /// inner expression, with its span widened to include the parentheses.
    fn parse_paren(&mut self) -> Result<Expr, CompileError> {
        let open = self.expect(&TokenKind::LParen)?;
        if let Some(close) = self.eat(&TokenKind::RParen) {
            let span = Span::new(open.span.start, close.span.end);
            return Ok(expr(ExprKind::UnitLit, span));
        }
        let mut inner = self.parse_expr()?;
        let close = self.expect(&TokenKind::RParen)?;
        inner.span = Span::new(open.span.start, close.span.end);
        Ok(inner)
    }

    /// `if cond { ... }`, optionally followed by `else { ... }` or
    /// `else if ...`.
    fn parse_if(&mut self) -> Result<Expr, CompileError> {
        let if_token = self.expect(&TokenKind::If)?;
        let cond = self.parse_condition()?;
        let then_block = self.parse_block()?;
        let mut end = then_block.span.end;

        let mut else_branch = None;
        if self.eat(&TokenKind::Else).is_some() {
            if self.at(&TokenKind::If) {
                let else_if = self.parse_if()?;
                end = else_if.span.end;
                else_branch = Some(ElseBranch::If(Box::new(else_if)));
            } else if self.at(&TokenKind::LBrace) {
                let else_block = self.parse_block()?;
                end = else_block.span.end;
                else_branch = Some(ElseBranch::Block(else_block));
            } else {
                return Err(self.error_expected("`{` or `if`"));
            }
        }

        let kind = ExprKind::If {
            cond: Box::new(cond),
            then_block,
            else_branch,
        };
        Ok(expr(kind, Span::new(if_token.span.start, end)))
    }

    fn parse_while(&mut self) -> Result<Expr, CompileError> {
        let while_token = self.expect(&TokenKind::While)?;
        let cond = self.parse_condition()?;
        let body = self.parse_block()?;
        let span = Span::new(while_token.span.start, body.span.end);
        let kind = ExprKind::While {
            cond: Box::new(cond),
            body,
        };
        Ok(expr(kind, span))
    }

    fn parse_loop(&mut self) -> Result<Expr, CompileError> {
        let loop_token = self.expect(&TokenKind::Loop)?;
        let body = self.parse_block()?;
        let span = Span::new(loop_token.span.start, body.span.end);
        Ok(expr(ExprKind::Loop { body }, span))
    }

    /// `return` or `return expr`. The value is optional, so we only parse
    /// one if the next token can start an expression.
    fn parse_return(&mut self, no_struct_literal: bool) -> Result<Expr, CompileError> {
        let return_token = self.expect(&TokenKind::Return)?;
        if !can_start_expr(self.peek_kind()) {
            return Ok(expr(ExprKind::Return(None), return_token.span));
        }
        let value = self.parse_expr_bp(0, no_struct_literal)?;
        let span = Span::new(return_token.span.start, value.span.end);
        Ok(expr(ExprKind::Return(Some(Box::new(value))), span))
    }
}

fn expr(kind: ExprKind, span: Span) -> Expr {
    Expr { kind, span }
}

/// Can this expression be assigned to? Only a variable or a chain of field
/// accesses rooted at a variable: `x`, `p.x`, `a.b.c`.
fn is_assignable(target: &Expr) -> bool {
    let mut current = target;
    loop {
        match &current.kind {
            ExprKind::Ident(_) => return true,
            ExprKind::Field { base, .. } => current = base,
            _ => return false,
        }
    }
}

/// Does this token start a block-like expression?
fn starts_block_like(kind: &TokenKind) -> bool {
    match kind {
        TokenKind::If | TokenKind::While | TokenKind::Loop | TokenKind::LBrace => true,
        _ => false,
    }
}

/// Can this token be the first token of an expression?
fn can_start_expr(kind: &TokenKind) -> bool {
    match kind {
        TokenKind::Int(_)
        | TokenKind::Ident(_)
        | TokenKind::True
        | TokenKind::False
        | TokenKind::LParen
        | TokenKind::LBrace
        | TokenKind::If
        | TokenKind::While
        | TokenKind::Loop
        | TokenKind::Break
        | TokenKind::Return
        | TokenKind::Minus
        | TokenKind::Bang => true,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer::tokenize;

    // ---- Helpers ------------------------------------------------------

    fn parse_ok(source: &str) -> Program {
        let tokens = tokenize(source).expect("lexing should succeed");
        match parse_program(&tokens) {
            Ok(program) => program,
            Err(err) => panic!("parse failed: {}", err.render("test.rs", source)),
        }
    }

    fn parse_err(source: &str) -> CompileError {
        let tokens = tokenize(source).expect("lexing should succeed");
        match parse_program(&tokens) {
            Ok(program) => panic!("expected a parse error, got {program:?}"),
            Err(err) => err,
        }
    }

    /// Parses a single expression, which must use up all the input.
    fn parse_expr_ok(source: &str) -> Expr {
        let tokens = tokenize(source).expect("lexing should succeed");
        let mut parser = Parser::new(&tokens);
        let result = parser.parse_expr();
        let expr = match result {
            Ok(expr) => expr,
            Err(err) => panic!("parse failed: {}", err.render("test.rs", source)),
        };
        assert!(
            parser.at(&TokenKind::Eof),
            "unparsed input after expression: {:?}",
            parser.peek()
        );
        expr
    }

    fn parse_expr_err(source: &str) -> CompileError {
        let tokens = tokenize(source).expect("lexing should succeed");
        let mut parser = Parser::new(&tokens);
        match parser.parse_expr() {
            Ok(expr) => panic!("expected a parse error, got {expr:?}"),
            Err(err) => err,
        }
    }

    /// Parses an expression and shows it as an S-expression.
    fn sexpr_of(source: &str) -> String {
        sexpr(&parse_expr_ok(source))
    }

    /// Parses `fn f() <block>` and shows the body as an S-expression.
    fn block_of(block_source: &str) -> String {
        let program = parse_ok(&format!("fn f() {block_source}"));
        match &program.items[0] {
            Item::Fn(decl) => sexpr_block(&decl.body),
            Item::Struct(_) => unreachable!(),
        }
    }

    /// A compact, fully parenthesized rendering of an expression, so tests
    /// can state the expected tree shape on one line.
    fn sexpr(expr: &Expr) -> String {
        match &expr.kind {
            ExprKind::IntLit(value) => value.to_string(),
            ExprKind::BoolLit(value) => value.to_string(),
            ExprKind::UnitLit => "()".to_string(),
            ExprKind::Ident(name) => name.clone(),
            ExprKind::Unary { op, expr } => format!("({} {})", op.symbol(), sexpr(expr)),
            ExprKind::Binary { op, lhs, rhs } => {
                format!("({} {} {})", op.symbol(), sexpr(lhs), sexpr(rhs))
            }
            ExprKind::Assign { target, value } => {
                format!("(= {} {})", sexpr(target), sexpr(value))
            }
            ExprKind::Call { callee, args } => {
                let mut out = format!("(call {}", callee.text);
                for arg in args {
                    out.push(' ');
                    out.push_str(&sexpr(arg));
                }
                out.push(')');
                out
            }
            ExprKind::Field { base, field } => format!("(. {} {})", sexpr(base), field.text),
            ExprKind::StructLit { name, fields } => {
                let mut out = format!("(struct {}", name.text);
                for (field_name, value) in fields {
                    out.push_str(&format!(" ({} {})", field_name.text, sexpr(value)));
                }
                out.push(')');
                out
            }
            ExprKind::If {
                cond,
                then_block,
                else_branch,
            } => {
                let mut out = format!("(if {} {}", sexpr(cond), sexpr_block(then_block));
                match else_branch {
                    Some(ElseBranch::Block(block)) => {
                        out.push(' ');
                        out.push_str(&sexpr_block(block));
                    }
                    Some(ElseBranch::If(else_if)) => {
                        out.push(' ');
                        out.push_str(&sexpr(else_if));
                    }
                    None => {}
                }
                out.push(')');
                out
            }
            ExprKind::While { cond, body } => {
                format!("(while {} {})", sexpr(cond), sexpr_block(body))
            }
            ExprKind::Loop { body } => format!("(loop {})", sexpr_block(body)),
            ExprKind::Break => "break".to_string(),
            ExprKind::Return(None) => "return".to_string(),
            ExprKind::Return(Some(value)) => format!("(return {})", sexpr(value)),
            ExprKind::Block(block) => sexpr_block(block),
        }
    }

    /// `{stmt; stmt; tail}`. A statement with a `;` is shown with one, a
    /// block-like statement without.
    fn sexpr_block(block: &Block) -> String {
        let mut parts = Vec::new();
        for stmt in &block.stmts {
            let part = match &stmt.kind {
                StmtKind::Let {
                    name,
                    mutable,
                    ty,
                    init,
                } => {
                    let mut text = String::from("(let ");
                    if *mutable {
                        text.push_str("mut ");
                    }
                    text.push_str(&name.text);
                    if let Some(ty) = ty {
                        match &ty.kind {
                            TypeKind::Named(type_name) => text.push_str(&format!(": {type_name}")),
                            TypeKind::Unit => text.push_str(": ()"),
                        }
                    }
                    text.push_str(&format!(" {});", sexpr(init)));
                    text
                }
                StmtKind::Expr {
                    expr,
                    has_semicolon: true,
                } => format!("{};", sexpr(expr)),
                StmtKind::Expr {
                    expr,
                    has_semicolon: false,
                } => sexpr(expr),
            };
            parts.push(part);
        }
        if let Some(tail) = &block.tail {
            parts.push(sexpr(tail));
        }
        format!("{{{}}}", parts.join(" "))
    }

    // ---- Precedence and associativity ---------------------------------

    #[test]
    fn multiplication_binds_tighter_than_addition() {
        assert_eq!(sexpr_of("1 + 2 * 3"), "(+ 1 (* 2 3))");
        assert_eq!(sexpr_of("1 * 2 + 3"), "(+ (* 1 2) 3)");
        assert_eq!(sexpr_of("a * b + c * d"), "(+ (* a b) (* c d))");
    }

    #[test]
    fn subtraction_is_left_associative() {
        assert_eq!(sexpr_of("a - b - c"), "(- (- a b) c)");
        assert_eq!(sexpr_of("a / b % c * d"), "(* (% (/ a b) c) d)");
    }

    #[test]
    fn assignment_is_right_associative() {
        assert_eq!(sexpr_of("a = b = c"), "(= a (= b c))");
    }

    #[test]
    fn assignment_has_lowest_precedence() {
        assert_eq!(sexpr_of("x = y || z"), "(= x (|| y z))");
        assert_eq!(sexpr_of("p.x = p.x + 1"), "(= (. p x) (+ (. p x) 1))");
    }

    #[test]
    fn unary_minus_binds_tighter_than_multiplication() {
        assert_eq!(sexpr_of("-a * b"), "(* (- a) b)");
        assert_eq!(sexpr_of("a * -b"), "(* a (- b))");
        assert_eq!(sexpr_of("--a"), "(- (- a))");
    }

    #[test]
    fn logical_operator_precedence() {
        assert_eq!(sexpr_of("!a && b || c"), "(|| (&& (! a) b) c)");
        assert_eq!(sexpr_of("a || b && c"), "(|| a (&& b c))");
        assert_eq!(sexpr_of("a || b || c"), "(|| (|| a b) c)");
    }

    #[test]
    fn comparison_sits_between_logic_and_arithmetic() {
        assert_eq!(sexpr_of("a + 1 < b * 2"), "(< (+ a 1) (* b 2))");
        assert_eq!(sexpr_of("a == b && c != d"), "(&& (== a b) (!= c d))");
        assert_eq!(sexpr_of("a <= b || a >= c"), "(|| (<= a b) (>= a c))");
    }

    #[test]
    fn postfix_binds_tightest() {
        assert_eq!(sexpr_of("f(x).y.z"), "(. (. (call f x) y) z)");
        assert_eq!(sexpr_of("-a.b"), "(- (. a b))");
        assert_eq!(sexpr_of("!f(x)"), "(! (call f x))");
    }

    #[test]
    fn parentheses_override_precedence() {
        assert_eq!(sexpr_of("(1 + 2) * 3"), "(* (+ 1 2) 3)");
        assert_eq!(sexpr_of("a - (b - c)"), "(- a (- b c))");
    }

    #[test]
    fn call_arguments() {
        assert_eq!(sexpr_of("f()"), "(call f)");
        assert_eq!(
            sexpr_of("f(1, a + b, g(c))"),
            "(call f 1 (+ a b) (call g c))"
        );
        assert_eq!(sexpr_of("f(1, 2,)"), "(call f 1 2)");
    }

    #[test]
    fn literals() {
        assert_eq!(sexpr_of("true"), "true");
        assert_eq!(sexpr_of("false"), "false");
        assert_eq!(sexpr_of("()"), "()");
        assert_eq!(sexpr_of("9223372036854775807"), "9223372036854775807");
    }

    #[test]
    fn spans_of_binary_and_paren_expressions() {
        let expr = parse_expr_ok("(a + b) * c");
        assert_eq!(expr.span, Span::new(0, 11));
        match &expr.kind {
            ExprKind::Binary { lhs, rhs, .. } => {
                // The parenthesized operand's span includes the parentheses.
                assert_eq!(lhs.span, Span::new(0, 7));
                assert_eq!(rhs.span, Span::new(10, 11));
            }
            other => panic!("expected a binary expression, got {other:?}"),
        }
    }

    // ---- Comparison chaining ------------------------------------------

    #[test]
    fn error_on_chained_comparison() {
        let err = parse_expr_err("a < b < c");
        assert!(
            err.message
                .starts_with("comparison operators cannot be chained")
        );
        assert!(err.message.contains("`a < b && b < c`"));
        // Points at the second operator.
        assert_eq!(err.span, Span::new(6, 7));
    }

    #[test]
    fn error_on_chained_mixed_comparisons() {
        let err = parse_expr_err("a == b != c");
        assert_eq!(err.span, Span::new(7, 9));
        let err = parse_expr_err("a < b + 1 >= c");
        assert_eq!(err.span, Span::new(10, 12));
    }

    #[test]
    fn comparisons_can_be_combined_with_logic_or_parentheses() {
        assert_eq!(sexpr_of("a < b && b < c"), "(&& (< a b) (< b c))");
        assert_eq!(sexpr_of("(a < b) == c"), "(== (< a b) c)");
        assert_eq!(sexpr_of("a == (b < c)"), "(== a (< b c))");
    }

    // ---- Assignment targets -------------------------------------------

    #[test]
    fn assignment_to_variables_and_fields() {
        assert_eq!(sexpr_of("x = 1"), "(= x 1)");
        assert_eq!(sexpr_of("a.b.c = 1"), "(= (. (. a b) c) 1)");
        assert_eq!(sexpr_of("(x) = 1"), "(= x 1)");
    }

    #[test]
    fn error_on_invalid_assignment_target() {
        let cases = ["1 = 2", "f(x) = 1", "-a = 1", "f().x = 1", "a + b = c"];
        for source in cases {
            let err = parse_expr_err(source);
            assert_eq!(
                err.message, "invalid left-hand side of assignment",
                "for {source:?}"
            );
        }
    }

    #[test]
    fn invalid_assignment_target_span_covers_target() {
        let err = parse_expr_err("a + b = c");
        assert_eq!(err.span, Span::new(0, 5));
    }

    // ---- i64::MIN -----------------------------------------------------

    #[test]
    fn negated_two_to_the_63_folds_to_i64_min() {
        let expr = parse_expr_ok("-9223372036854775808");
        assert_eq!(expr.kind, ExprKind::IntLit(i64::MIN));
        assert_eq!(expr.span, Span::new(0, 20));
    }

    #[test]
    fn i64_min_folding_allows_whitespace_and_operators() {
        assert_eq!(sexpr_of("- 9223372036854775808"), "-9223372036854775808");
        assert_eq!(
            sexpr_of("-9223372036854775808 * 2"),
            "(* -9223372036854775808 2)"
        );
        assert_eq!(
            sexpr_of("--9223372036854775808"),
            "(- -9223372036854775808)"
        );
        assert_eq!(
            sexpr_of("x - -9223372036854775808"),
            "(- x -9223372036854775808)"
        );
    }

    #[test]
    fn negating_small_literals_is_not_folded() {
        assert_eq!(sexpr_of("-5"), "(- 5)");
        assert_eq!(sexpr_of("-9223372036854775807"), "(- 9223372036854775807)");
    }

    #[test]
    fn error_on_two_to_the_63_without_minus() {
        let err = parse_expr_err("9223372036854775808");
        assert_eq!(err.message, "integer literal out of range for i64");
        assert_eq!(err.span, Span::new(0, 19));
    }

    #[test]
    fn error_on_two_to_the_63_not_directly_after_minus() {
        // Parenthesized: the minus's operand is the parenthesized expression.
        let err = parse_expr_err("-(9223372036854775808)");
        assert_eq!(err.message, "integer literal out of range for i64");
        assert_eq!(err.span, Span::new(2, 21));

        // Binary minus, not unary.
        let err = parse_expr_err("1 - 9223372036854775808");
        assert_eq!(err.span, Span::new(4, 23));

        // The minus's operand is the field access, not the literal.
        let err = parse_expr_err("-9223372036854775808.x");
        assert_eq!(err.span, Span::new(1, 20));
    }

    // ---- Struct literals and the condition restriction ----------------

    #[test]
    fn struct_literal() {
        assert_eq!(
            sexpr_of("Point { x: 1, y: a + b }"),
            "(struct Point (x 1) (y (+ a b)))"
        );
        assert_eq!(sexpr_of("P { x: 1, }"), "(struct P (x 1))");
        assert_eq!(sexpr_of("Empty {}"), "(struct Empty)");
        assert_eq!(
            sexpr_of("P { x: Q { y: 2 } }.x"),
            "(. (struct P (x (struct Q (y 2)))) x)"
        );
    }

    #[test]
    fn if_condition_is_not_a_struct_literal() {
        assert_eq!(sexpr_of("if x { 1 } else { 2 }"), "(if x {1} {2})");
    }

    #[test]
    fn while_condition_is_not_a_struct_literal() {
        assert_eq!(
            sexpr_of("while running { step(); }"),
            "(while running {(call step);})"
        );
    }

    #[test]
    fn restriction_applies_to_all_operands_of_the_condition() {
        assert_eq!(sexpr_of("if a == b { 1 }"), "(if (== a b) {1})");
        assert_eq!(sexpr_of("if !done { 1 }"), "(if (! done) {1})");
    }

    #[test]
    fn struct_literal_allowed_in_parentheses_inside_condition() {
        assert_eq!(
            sexpr_of("if (P { x: 1 }).x > 0 { }"),
            "(if (> (. (struct P (x 1)) x) 0) {})"
        );
    }

    #[test]
    fn struct_literal_allowed_in_call_arguments_inside_condition() {
        assert_eq!(
            sexpr_of("if check(P { x: 1 }) { }"),
            "(if (call check (struct P (x 1))) {})"
        );
    }

    #[test]
    fn struct_literal_allowed_in_blocks_inside_condition() {
        assert_eq!(
            sexpr_of("if { P { x: 1 } }.x > 0 { }"),
            "(if (> (. {(struct P (x 1))} x) 0) {})"
        );
    }

    #[test]
    fn unparenthesized_struct_literal_in_condition_is_an_error() {
        // `P` is the condition and `{ x: 1 }` the body, which fails at `:`.
        let err = parse_err("fn f() { if a == P { x: 1 } { } }");
        assert_eq!(err.message, "expected `;`, found `:`");
    }

    // ---- Control flow expressions -------------------------------------

    #[test]
    fn else_if_chain() {
        assert_eq!(
            sexpr_of("if a { 1 } else if b { 2 } else { 3 }"),
            "(if a {1} (if b {2} {3}))"
        );
    }

    #[test]
    fn if_as_an_operand() {
        assert_eq!(
            sexpr_of("1 + if c { 2 } else { 3 }"),
            "(+ 1 (if c {2} {3}))"
        );
    }

    #[test]
    fn loop_break_and_return() {
        assert_eq!(sexpr_of("loop { break; }"), "(loop {break;})");
        assert_eq!(block_of("{ return; }"), "{return;}");
        assert_eq!(block_of("{ return }"), "{return}");
        assert_eq!(block_of("{ return a + 1; }"), "{(return (+ a 1));}");
    }

    // ---- Blocks: tail expression vs statements ------------------------

    #[test]
    fn trailing_expression_is_the_tail() {
        let program = parse_ok("fn f() { 1 }");
        let Item::Fn(decl) = &program.items[0] else {
            panic!("expected a function");
        };
        assert!(decl.body.stmts.is_empty());
        assert!(decl.body.tail.is_some());
        assert_eq!(block_of("{ 1 }"), "{1}");
    }

    #[test]
    fn expression_with_semicolon_is_a_statement() {
        let program = parse_ok("fn f() { 1; }");
        let Item::Fn(decl) = &program.items[0] else {
            panic!("expected a function");
        };
        assert_eq!(decl.body.stmts.len(), 1);
        assert!(decl.body.tail.is_none());
        assert_eq!(block_of("{ 1; }"), "{1;}");
    }

    #[test]
    fn trailing_if_is_the_tail() {
        assert_eq!(block_of("{ if c { 1 } else { 2 } }"), "{(if c {1} {2})}");
        let program = parse_ok("fn f() { if c { 1 } else { 2 } }");
        let Item::Fn(decl) = &program.items[0] else {
            panic!("expected a function");
        };
        assert!(decl.body.stmts.is_empty());
        assert!(decl.body.tail.is_some());
    }

    #[test]
    fn block_like_statements_need_no_semicolon() {
        assert_eq!(
            block_of("{ if c { a(); } while x { } loop { break; } { } y }"),
            "{(if c {(call a);}) (while x {}) (loop {break;}) {} y}"
        );
        assert_eq!(
            block_of("{ if c { 1 } else { 2 }; 3 }"),
            "{(if c {1} {2}); 3}"
        );
    }

    #[test]
    fn block_like_statement_ends_at_its_closing_brace() {
        // As in Rust, `- 1` is a new expression, not a subtraction.
        assert_eq!(
            block_of("{ if c { 1 } else { 2 } - 1 }"),
            "{(if c {1} {2}) (- 1)}"
        );
    }

    #[test]
    fn let_statements() {
        assert_eq!(
            block_of("{ let x = 1; let mut y: i64 = x; let u: () = (); }"),
            "{(let x 1); (let mut y: i64 x); (let u: () ());}"
        );
    }

    #[test]
    fn stray_semicolons_are_ignored() {
        assert_eq!(block_of("{ ; 1; ; }"), "{1;}");
    }

    #[test]
    fn error_on_two_expressions_without_semicolon() {
        let err = parse_err("fn f() { 1 2 }");
        assert_eq!(err.message, "expected `;`, found `2`");
        assert_eq!(err.span, Span::new(10, 10));
    }

    #[test]
    fn error_on_parenthesized_if_without_semicolon() {
        // Only a statement that *starts* with `if` may omit the `;`.
        let err = parse_err("fn f() { (if c { 1 } else { 2 }) x }");
        assert_eq!(err.message, "expected `;`, found `x`");
    }

    // ---- Items --------------------------------------------------------

    #[test]
    fn function_declaration() {
        let program = parse_ok("fn add(a: i64, b: i64) -> i64 { a + b }");
        let Item::Fn(decl) = &program.items[0] else {
            panic!("expected a function");
        };
        assert_eq!(decl.name.text, "add");
        assert_eq!(decl.name.span, Span::new(3, 6));
        assert_eq!(decl.params.len(), 2);
        assert_eq!(decl.params[1].name.text, "b");
        assert_eq!(decl.params[1].ty.kind, TypeKind::Named("i64".to_string()));
        assert_eq!(decl.params[1].span, Span::new(15, 21));
        let ret_ty = decl.ret_ty.as_ref().unwrap();
        assert_eq!(ret_ty.kind, TypeKind::Named("i64".to_string()));
        assert_eq!(decl.span, Span::new(0, 39));
    }

    #[test]
    fn function_without_return_type_or_params() {
        let program = parse_ok("fn main() {}");
        let Item::Fn(decl) = &program.items[0] else {
            panic!("expected a function");
        };
        assert!(decl.params.is_empty());
        assert!(decl.ret_ty.is_none());
    }

    #[test]
    fn unit_return_type_and_trailing_comma_in_params() {
        let program = parse_ok("fn f(a: bool,) -> () {}");
        let Item::Fn(decl) = &program.items[0] else {
            panic!("expected a function");
        };
        assert_eq!(decl.params.len(), 1);
        assert_eq!(decl.ret_ty.as_ref().unwrap().kind, TypeKind::Unit);
    }

    #[test]
    fn struct_declaration() {
        let program = parse_ok("struct Point { x: i64, y: i64, }\nstruct Empty {}");
        assert_eq!(program.items.len(), 2);
        let Item::Struct(decl) = &program.items[0] else {
            panic!("expected a struct");
        };
        assert_eq!(decl.name.text, "Point");
        assert_eq!(decl.fields.len(), 2);
        assert_eq!(decl.fields[1].name.text, "y");
        assert_eq!(decl.span, Span::new(0, 32));
    }

    #[test]
    fn empty_program() {
        let program = parse_ok("// nothing here\n");
        assert!(program.items.is_empty());
    }

    #[test]
    fn error_on_item_inside_function() {
        let err = parse_err("fn f() { fn g() {} }");
        assert!(err.message.contains("not allowed inside functions"));
        assert_eq!(err.span, Span::new(9, 11));

        let err = parse_err("fn f() { struct S {} }");
        assert!(err.message.starts_with("`struct` items are not allowed"));
    }

    #[test]
    fn error_on_statement_at_top_level() {
        let err = parse_err("let x = 1;");
        assert_eq!(err.message, "expected `fn` or `struct`, found `let`");
        assert_eq!(err.span, Span::new(0, 3));
    }

    #[test]
    fn error_on_keyword_as_name() {
        let err = parse_err("fn loop() {}");
        assert_eq!(err.message, "expected function name, found `loop`");
    }

    #[test]
    fn error_on_method_call() {
        let err = parse_expr_err("p.len()");
        assert_eq!(err.message, "method calls are not supported");
        assert_eq!(err.span, Span::new(2, 5));
    }

    #[test]
    fn error_on_calling_a_non_name() {
        let err = parse_expr_err("(1 + 2)(3)");
        assert_eq!(err.message, "only named functions can be called");
    }

    // ---- Error messages and spans -------------------------------------

    #[test]
    fn error_on_missing_semicolon_points_after_previous_token() {
        let source = "fn main() {\n    let x = 1\n    let y = 2;\n}";
        let err = parse_err(source);
        assert_eq!(err.message, "expected `;`, found `let`");
        // Just after the `1`, where the `;` belongs.
        assert_eq!(err.span, Span::new(25, 25));
        assert!(err.render("m.rs", source).contains(" --> m.rs:2:14\n"));
    }

    #[test]
    fn error_on_missing_close_paren_in_call() {
        let err = parse_err("fn main() { f(1, 2; }");
        assert_eq!(err.message, "expected `,` or `)`, found `;`");
        assert_eq!(err.span, Span::new(18, 19));
    }

    #[test]
    fn error_on_missing_close_paren_in_grouping() {
        let err = parse_err("fn main() { (1 + 2; }");
        assert_eq!(err.message, "expected `)`, found `;`");
        assert_eq!(err.span, Span::new(18, 19));
    }

    #[test]
    fn error_on_eof_inside_block() {
        let err = parse_err("fn main() {\n    let x = 1;\n");
        assert_eq!(err.message, "expected `}`, found end of file");
        // Just after the last real token, the `;`.
        assert_eq!(err.span, Span::new(26, 26));
    }

    #[test]
    fn error_on_eof_in_expression() {
        let err = parse_err("fn main() { 1 +");
        assert_eq!(err.message, "expected expression, found end of file");
        assert_eq!(err.span, Span::new(15, 15));
    }

    #[test]
    fn error_on_eof_after_fn_keyword() {
        let err = parse_err("fn");
        assert_eq!(err.message, "expected function name, found end of file");
        assert_eq!(err.span, Span::new(2, 2));
    }

    #[test]
    fn error_on_missing_block_after_if_condition() {
        let err = parse_err("fn f() { if c 1 }");
        assert_eq!(err.message, "expected `{`, found `1`");
        assert_eq!(err.span, Span::new(14, 15));
    }

    #[test]
    fn error_on_else_without_block() {
        let err = parse_err("fn f() { if c { } else 1 }");
        assert_eq!(err.message, "expected `{` or `if`, found `1`");
    }

    #[test]
    fn error_on_let_without_initializer() {
        let err = parse_err("fn f() { let x; }");
        assert_eq!(err.message, "expected `=`, found `;`");
    }

    #[test]
    fn error_on_missing_type() {
        let err = parse_err("fn f(a: ) {}");
        assert_eq!(err.message, "expected type, found `)`");
    }

    // ---- Examples -----------------------------------------------------

    #[test]
    fn example_programs_parse() {
        let examples = [
            ("fib.rs", include_str!("../examples/fib.rs"), 2),
            ("factorial.rs", include_str!("../examples/factorial.rs"), 2),
            ("point.rs", include_str!("../examples/point.rs"), 3),
        ];
        for (name, source, item_count) in examples {
            let program = parse_ok(source);
            assert_eq!(program.items.len(), item_count, "in {name}");
        }
    }
}
