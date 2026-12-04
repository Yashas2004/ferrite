//! Parser: turns the token stream into an AST.
//!
//! Items and statements are parsed by plain recursive descent, one method
//! per grammar rule. Expressions use Pratt parsing (binding powers); see
//! `parse_expr_bp`.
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
//! The parser stops at the first error.

use crate::ast::{Block, ElseBranch, Expr, ExprKind, Field, FnDecl, Item, Name, Param, Program};
use crate::ast::{Stmt, StmtKind, StructDecl, Type, TypeKind};
use crate::error::CompileError;
use crate::span::Span;
use crate::token::{Token, TokenKind};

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
                        self.parse_primary()?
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

    fn parse_expr(&mut self) -> Result<Expr, CompileError> {
        self.parse_primary()
    }

    /// Parses an expression that needs no operators: literals, names,
    /// parentheses, and the keyword-introduced expressions.
    fn parse_primary(&mut self) -> Result<Expr, CompileError> {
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
            TokenKind::Ident(name) => {
                self.advance();
                Ok(expr(ExprKind::Ident(name.clone()), token.span))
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
            TokenKind::Return => self.parse_return(),
            _ => Err(self.error_expected("expression")),
        }
    }

    /// `()` or `( expr )`. A parenthesized expression is returned as the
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
    fn parse_return(&mut self) -> Result<Expr, CompileError> {
        let return_token = self.expect(&TokenKind::Return)?;
        if !can_start_expr(self.peek_kind()) {
            return Ok(expr(ExprKind::Return(None), return_token.span));
        }
        let value = self.parse_expr()?;
        let span = Span::new(return_token.span.start, value.span.end);
        Ok(expr(ExprKind::Return(Some(Box::new(value))), span))
    }

    /// The condition of an `if` or `while`.
    fn parse_condition(&mut self) -> Result<Expr, CompileError> {
        self.parse_expr()
    }
}

fn expr(kind: ExprKind, span: Span) -> Expr {
    Expr { kind, span }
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
