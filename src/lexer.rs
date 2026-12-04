//! Hand-written lexer.
//!
//! The lexer walks the source one byte at a time. Every token in the
//! language is ASCII, so working on bytes is simple and fast; the only place
//! we need to care about UTF-8 is when reporting a non-ASCII character that
//! is not allowed (and inside comments, which may contain anything).

use crate::error::CompileError;
use crate::span::Span;
use crate::token::{Token, TokenKind};

/// Splits `source` into tokens. The returned list always ends with `Eof`.
pub fn tokenize(source: &str) -> Result<Vec<Token>, CompileError> {
    let mut lexer = Lexer::new(source);
    lexer.run()
}

struct Lexer<'a> {
    source: &'a str,
    bytes: &'a [u8],
    /// Byte offset of the next unread byte.
    pos: usize,
}

impl<'a> Lexer<'a> {
    fn new(source: &'a str) -> Lexer<'a> {
        Lexer {
            source,
            bytes: source.as_bytes(),
            pos: 0,
        }
    }

    fn run(&mut self) -> Result<Vec<Token>, CompileError> {
        let mut tokens = Vec::new();
        loop {
            self.skip_whitespace_and_comments()?;
            if self.pos >= self.bytes.len() {
                let eof_span = Span::new(self.pos, self.pos);
                tokens.push(Token::new(TokenKind::Eof, eof_span));
                return Ok(tokens);
            }
            let token = self.next_token()?;
            tokens.push(token);
        }
    }

    /// The byte at the current position, if any.
    fn peek(&self) -> Option<u8> {
        self.peek_at(0)
    }

    /// The byte `offset` bytes past the current position, if any.
    fn peek_at(&self, offset: usize) -> Option<u8> {
        self.bytes.get(self.pos + offset).copied()
    }

    fn skip_whitespace_and_comments(&mut self) -> Result<(), CompileError> {
        while let Some(byte) = self.peek() {
            if byte.is_ascii_whitespace() {
                self.pos += 1;
            } else if byte == b'/' && self.peek_at(1) == Some(b'/') {
                self.skip_line_comment();
            } else if byte == b'/' && self.peek_at(1) == Some(b'*') {
                self.skip_block_comment()?;
            } else {
                break;
            }
        }
        Ok(())
    }

    /// Skips a `//` comment up to (not including) the end of the line.
    fn skip_line_comment(&mut self) {
        while let Some(byte) = self.peek() {
            if byte == b'\n' {
                break;
            }
            self.pos += 1;
        }
    }

    /// Skips a `/* ... */` comment. Block comments nest, as in Rust, so
    /// `/* a /* b */ c */` is a single comment.
    ///
    /// Stepping through the comment byte by byte is safe even for non-ASCII
    /// text: UTF-8 continuation bytes never look like `/` or `*`.
    fn skip_block_comment(&mut self) -> Result<(), CompileError> {
        let start = self.pos;
        self.pos += 2; // the opening "/*"
        let mut depth = 1;
        while depth > 0 {
            match (self.peek(), self.peek_at(1)) {
                (None, _) => {
                    // Point at the opening "/*" that was never closed.
                    return Err(CompileError::new(
                        "unterminated block comment",
                        Span::new(start, start + 2),
                    ));
                }
                (Some(b'/'), Some(b'*')) => {
                    depth += 1;
                    self.pos += 2;
                }
                (Some(b'*'), Some(b'/')) => {
                    depth -= 1;
                    self.pos += 2;
                }
                _ => {
                    self.pos += 1;
                }
            }
        }
        Ok(())
    }

    /// Lexes one token starting at the current position. The caller has
    /// already skipped whitespace and checked that input remains.
    fn next_token(&mut self) -> Result<Token, CompileError> {
        let start = self.pos;
        let byte = self.bytes[start];

        if byte.is_ascii_digit() {
            return self.lex_integer();
        }
        if byte.is_ascii_alphabetic() || byte == b'_' {
            return Ok(self.lex_identifier_or_keyword());
        }

        // Operators and punctuation. Where a two-character operator shares
        // its first character with a one-character one (`->` and `-`), the
        // longer match is tried first.
        let next = self.peek_at(1);
        let (kind, length) = match byte {
            b'+' => (TokenKind::Plus, 1),
            b'-' if next == Some(b'>') => (TokenKind::Arrow, 2),
            b'-' => (TokenKind::Minus, 1),
            b'*' => (TokenKind::Star, 1),
            b'/' => (TokenKind::Slash, 1),
            b'%' => (TokenKind::Percent, 1),
            b'=' if next == Some(b'=') => (TokenKind::EqEq, 2),
            b'=' => (TokenKind::Eq, 1),
            b'!' if next == Some(b'=') => (TokenKind::NotEq, 2),
            b'!' => (TokenKind::Bang, 1),
            b'<' if next == Some(b'=') => (TokenKind::Le, 2),
            b'<' => (TokenKind::Lt, 1),
            b'>' if next == Some(b'=') => (TokenKind::Ge, 2),
            b'>' => (TokenKind::Gt, 1),
            b'&' if next == Some(b'&') => (TokenKind::AndAnd, 2),
            b'|' if next == Some(b'|') => (TokenKind::OrOr, 2),
            b'.' => (TokenKind::Dot, 1),
            b',' => (TokenKind::Comma, 1),
            b':' => (TokenKind::Colon, 1),
            b';' => (TokenKind::Semicolon, 1),
            b'(' => (TokenKind::LParen, 1),
            b')' => (TokenKind::RParen, 1),
            b'{' => (TokenKind::LBrace, 1),
            b'}' => (TokenKind::RBrace, 1),
            b'[' => (TokenKind::LBracket, 1),
            b']' => (TokenKind::RBracket, 1),
            b'&' => {
                return Err(CompileError::new(
                    "unexpected character '&' (did you mean '&&'?)",
                    Span::new(start, start + 1),
                ));
            }
            b'|' => {
                return Err(CompileError::new(
                    "unexpected character '|' (did you mean '||'?)",
                    Span::new(start, start + 1),
                ));
            }
            _ => return Err(self.unexpected_character(start)),
        };

        self.pos += length;
        Ok(Token::new(kind, Span::new(start, self.pos)))
    }

    /// Builds the error for a character that cannot start any token. The
    /// span covers the whole character, which may be several bytes long.
    fn unexpected_character(&self, start: usize) -> CompileError {
        let ch = self.source[start..]
            .chars()
            .next()
            .expect("caller checked that input remains");
        let span = Span::new(start, start + ch.len_utf8());
        CompileError::new(
            format!("unexpected character '{}'", ch.escape_debug()),
            span,
        )
    }

    /// Lexes a decimal integer literal into an `i64`.
    fn lex_integer(&mut self) -> Result<Token, CompileError> {
        let start = self.pos;
        let mut value: i64 = 0;
        let mut overflowed = false;

        while let Some(byte) = self.peek() {
            if !byte.is_ascii_digit() {
                break;
            }
            let digit = (byte - b'0') as i64;
            // Keep consuming digits after an overflow so the error span
            // covers the whole literal.
            if !overflowed {
                match value.checked_mul(10) {
                    Some(shifted) => match shifted.checked_add(digit) {
                        Some(next_value) => value = next_value,
                        None => overflowed = true,
                    },
                    None => overflowed = true,
                }
            }
            self.pos += 1;
        }

        // Reject things like `123abc` rather than splitting them into a
        // number followed by an identifier.
        if let Some(byte) = self.peek() {
            if byte.is_ascii_alphabetic() || byte == b'_' {
                let suffix_start = self.pos;
                self.skip_identifier_chars();
                let suffix = &self.source[suffix_start..self.pos];
                return Err(CompileError::new(
                    format!("invalid suffix `{suffix}` for integer literal"),
                    Span::new(suffix_start, self.pos),
                ));
            }
        }

        let span = Span::new(start, self.pos);
        if overflowed {
            return Err(CompileError::new(
                format!(
                    "integer literal is too large for i64 (maximum is {})",
                    i64::MAX
                ),
                span,
            ));
        }
        Ok(Token::new(TokenKind::Int(value), span))
    }

    fn lex_identifier_or_keyword(&mut self) -> Token {
        let start = self.pos;
        self.skip_identifier_chars();
        let word = &self.source[start..self.pos];
        let kind = match TokenKind::keyword(word) {
            Some(keyword) => keyword,
            None => TokenKind::Ident(word.to_string()),
        };
        Token::new(kind, Span::new(start, self.pos))
    }

    /// Advances past `[A-Za-z0-9_]*`.
    fn skip_identifier_chars(&mut self) {
        while let Some(byte) = self.peek() {
            if byte.is_ascii_alphanumeric() || byte == b'_' {
                self.pos += 1;
            } else {
                break;
            }
        }
    }
}
