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
