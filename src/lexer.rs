//! Hand-written lexer.
//!
//! The lexer walks the source one byte at a time. Every token in the
//! language is ASCII, so working on bytes is simple and fast; the only place
//! we need to care about UTF-8 is when reporting a non-ASCII character that
//! is not allowed (and inside comments, which may contain anything).

use crate::error::CompileError;
use crate::span::Span;
use crate::token::{MAX_INT_LITERAL, Token, TokenKind};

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

    /// Lexes a decimal integer literal.
    ///
    /// Values up to `MAX_INT_LITERAL` (2^63) are accepted. That is one more
    /// than `i64::MAX`, so that `-9223372036854775808` can be written; the
    /// parser decides whether a literal actually fits in an `i64`.
    fn lex_integer(&mut self) -> Result<Token, CompileError> {
        let start = self.pos;
        let mut value: u64 = 0;
        let mut overflowed = false;

        while let Some(byte) = self.peek() {
            if !byte.is_ascii_digit() {
                break;
            }
            let digit = (byte - b'0') as u64;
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
                if value > MAX_INT_LITERAL {
                    overflowed = true;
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
                "integer literal is too large for i64",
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::token::TokenKind::*;

    /// Lexes `source` and returns just the token kinds, including `Eof`.
    fn kinds(source: &str) -> Vec<TokenKind> {
        let tokens = tokenize(source).expect("lexing should succeed");
        let mut result = Vec::new();
        for token in tokens {
            result.push(token.kind);
        }
        result
    }

    /// Lexes `source` and returns `(kind, start, end)` for every token.
    fn spans(source: &str) -> Vec<(TokenKind, usize, usize)> {
        let tokens = tokenize(source).expect("lexing should succeed");
        let mut result = Vec::new();
        for token in tokens {
            result.push((token.kind, token.span.start, token.span.end));
        }
        result
    }

    /// Lexes `source`, expecting an error, and returns it.
    fn lex_error(source: &str) -> CompileError {
        match tokenize(source) {
            Ok(tokens) => panic!("expected an error, got {tokens:?}"),
            Err(err) => err,
        }
    }

    fn ident(name: &str) -> TokenKind {
        Ident(name.to_string())
    }

    // ---- Basics -------------------------------------------------------

    #[test]
    fn empty_input_is_just_eof() {
        assert_eq!(kinds(""), vec![Eof]);
    }

    #[test]
    fn whitespace_only_is_just_eof() {
        assert_eq!(kinds("  \t\n\r\n  "), vec![Eof]);
    }

    // ---- Every token kind ---------------------------------------------

    #[test]
    fn keywords() {
        assert_eq!(
            kinds("fn let mut if else while loop break return struct true false"),
            vec![
                Fn, Let, Mut, If, Else, While, Loop, Break, Return, Struct, True, False, Eof
            ]
        );
    }

    #[test]
    fn type_names_are_identifiers() {
        assert_eq!(kinds("i64 bool"), vec![ident("i64"), ident("bool"), Eof]);
    }

    #[test]
    fn identifiers() {
        assert_eq!(
            kinds("x foo_bar _private Point2 _"),
            vec![
                ident("x"),
                ident("foo_bar"),
                ident("_private"),
                ident("Point2"),
                ident("_"),
                Eof
            ]
        );
    }

    #[test]
    fn identifiers_that_start_with_keywords() {
        assert_eq!(
            kinds("fnord letter iffy loops returned structure trueish"),
            vec![
                ident("fnord"),
                ident("letter"),
                ident("iffy"),
                ident("loops"),
                ident("returned"),
                ident("structure"),
                ident("trueish"),
                Eof
            ]
        );
    }

    #[test]
    fn keywords_are_case_sensitive() {
        assert_eq!(kinds("Fn LET"), vec![ident("Fn"), ident("LET"), Eof]);
    }

    #[test]
    fn integer_literals() {
        assert_eq!(
            kinds("0 7 42 007 9223372036854775807"),
            vec![Int(0), Int(7), Int(42), Int(7), Int(i64::MAX as u64), Eof]
        );
    }

    #[test]
    fn negative_number_is_minus_then_literal() {
        assert_eq!(kinds("-5"), vec![Minus, Int(5), Eof]);
    }

    #[test]
    fn all_operators() {
        assert_eq!(
            kinds("+ - * / % == != < <= > >= && || ! = -> . , : ;"),
            vec![
                Plus, Minus, Star, Slash, Percent, EqEq, NotEq, Lt, Le, Gt, Ge, AndAnd, OrOr, Bang,
                Eq, Arrow, Dot, Comma, Colon, Semicolon, Eof
            ]
        );
    }

    #[test]
    fn all_brackets() {
        assert_eq!(
            kinds("( ) { } [ ]"),
            vec![LParen, RParen, LBrace, RBrace, LBracket, RBracket, Eof]
        );
    }

    #[test]
    fn tokens_without_spaces() {
        assert_eq!(
            kinds("p.x+q.y*2"),
            vec![
                ident("p"),
                Dot,
                ident("x"),
                Plus,
                ident("q"),
                Dot,
                ident("y"),
                Star,
                Int(2),
                Eof
            ]
        );
    }

    #[test]
    fn small_function() {
        assert_eq!(
            kinds("fn add(a: i64, b: i64) -> i64 { return a + b; }"),
            vec![
                Fn,
                ident("add"),
                LParen,
                ident("a"),
                Colon,
                ident("i64"),
                Comma,
                ident("b"),
                Colon,
                ident("i64"),
                RParen,
                Arrow,
                ident("i64"),
                LBrace,
                Return,
                ident("a"),
                Plus,
                ident("b"),
                Semicolon,
                RBrace,
                Eof
            ]
        );
    }

    // ---- Multi-character vs single-character operators ----------------

    #[test]
    fn arrow_vs_minus() {
        assert_eq!(kinds("->"), vec![Arrow, Eof]);
        assert_eq!(kinds("- >"), vec![Minus, Gt, Eof]);
        assert_eq!(kinds("a-b"), vec![ident("a"), Minus, ident("b"), Eof]);
        assert_eq!(kinds("-->"), vec![Minus, Arrow, Eof]);
    }

    #[test]
    fn eqeq_vs_eq() {
        assert_eq!(kinds("=="), vec![EqEq, Eof]);
        assert_eq!(kinds("= ="), vec![Eq, Eq, Eof]);
        assert_eq!(kinds("==="), vec![EqEq, Eq, Eof]);
        assert_eq!(kinds("x=-1"), vec![ident("x"), Eq, Minus, Int(1), Eof]);
    }

    #[test]
    fn noteq_vs_bang() {
        assert_eq!(kinds("!="), vec![NotEq, Eof]);
        assert_eq!(kinds("! ="), vec![Bang, Eq, Eof]);
        assert_eq!(kinds("!!x"), vec![Bang, Bang, ident("x"), Eof]);
        assert_eq!(kinds("!=="), vec![NotEq, Eq, Eof]);
    }

    #[test]
    fn le_vs_lt() {
        assert_eq!(kinds("<="), vec![Le, Eof]);
        assert_eq!(kinds("< ="), vec![Lt, Eq, Eof]);
        assert_eq!(kinds("<=="), vec![Le, Eq, Eof]);
        assert_eq!(kinds("a<b"), vec![ident("a"), Lt, ident("b"), Eof]);
    }

    #[test]
    fn ge_vs_gt() {
        assert_eq!(kinds(">="), vec![Ge, Eof]);
        assert_eq!(kinds("> ="), vec![Gt, Eq, Eof]);
        assert_eq!(kinds(">>"), vec![Gt, Gt, Eof]);
    }

    #[test]
    fn double_logical_operators() {
        assert_eq!(kinds("&&||"), vec![AndAnd, OrOr, Eof]);
        assert_eq!(kinds("&&&&"), vec![AndAnd, AndAnd, Eof]);
    }

    #[test]
    fn slash_is_division_when_not_a_comment() {
        assert_eq!(kinds("a / b"), vec![ident("a"), Slash, ident("b"), Eof]);
        assert_eq!(kinds("a/b"), vec![ident("a"), Slash, ident("b"), Eof]);
    }

    // ---- Comments -----------------------------------------------------

    #[test]
    fn line_comment() {
        assert_eq!(
            kinds("a // ignored == -> @\nb"),
            vec![ident("a"), ident("b"), Eof]
        );
    }

    #[test]
    fn line_comment_at_end_of_file_without_newline() {
        assert_eq!(kinds("a // trailing"), vec![ident("a"), Eof]);
        assert_eq!(kinds("//"), vec![Eof]);
    }

    #[test]
    fn line_comment_containing_block_comment_opener() {
        assert_eq!(kinds("// /* not a block\nx"), vec![ident("x"), Eof]);
    }

    #[test]
    fn block_comment() {
        assert_eq!(
            kinds("a /* ignored */ b"),
            vec![ident("a"), ident("b"), Eof]
        );
        assert_eq!(kinds("/**/x"), vec![ident("x"), Eof]);
        assert_eq!(kinds("/***/x"), vec![ident("x"), Eof]);
    }

    #[test]
    fn block_comment_spanning_lines() {
        assert_eq!(
            kinds("a /* line one\n line two\n */ b"),
            vec![ident("a"), ident("b"), Eof]
        );
    }

    #[test]
    fn nested_block_comments() {
        assert_eq!(
            kinds("a /* outer /* inner */ still outer */ b"),
            vec![ident("a"), ident("b"), Eof]
        );
        assert_eq!(
            kinds("/* 1 /* 2 /* 3 */ 2 */ 1 */ x"),
            vec![ident("x"), Eof]
        );
    }

    #[test]
    fn block_comment_containing_line_comment_marker() {
        assert_eq!(kinds("/* // */ x"), vec![ident("x"), Eof]);
    }

    #[test]
    fn comment_between_tokens_without_spaces() {
        assert_eq!(
            kinds("a/*x*/+/*y*/b"),
            vec![ident("a"), Plus, ident("b"), Eof]
        );
    }

    #[test]
    fn comments_may_contain_non_ascii_text() {
        assert_eq!(
            kinds("// héllo wörld ✓\n/* ünïcode → */ x"),
            vec![ident("x"), Eof]
        );
    }

    // ---- Errors -------------------------------------------------------

    #[test]
    fn error_on_unknown_character() {
        let err = lex_error("let x = @;");
        assert_eq!(err.message, "unexpected character '@'");
        assert_eq!(err.span, Span::new(8, 9));

        let err = lex_error("a $ b");
        assert_eq!(err.message, "unexpected character '$'");
        assert_eq!(err.span, Span::new(2, 3));
    }

    #[test]
    fn error_on_non_ascii_character_covers_all_its_bytes() {
        // 'é' is two bytes; the span must cover both.
        let err = lex_error("x é");
        assert_eq!(err.message, "unexpected character 'é'");
        assert_eq!(err.span, Span::new(2, 4));
    }

    #[test]
    fn error_on_control_character_is_escaped() {
        let err = lex_error("a\u{7}b");
        assert_eq!(err.message, "unexpected character '\\u{7}'");
        assert_eq!(err.span, Span::new(1, 2));
    }

    #[test]
    fn error_on_single_ampersand_and_pipe() {
        let err = lex_error("a & b");
        assert!(err.message.contains("did you mean '&&'?"));
        assert_eq!(err.span, Span::new(2, 3));

        let err = lex_error("a | b");
        assert!(err.message.contains("did you mean '||'?"));
        assert_eq!(err.span, Span::new(2, 3));
    }

    #[test]
    fn error_on_unterminated_block_comment() {
        let err = lex_error("x /* never closed");
        assert_eq!(err.message, "unterminated block comment");
        assert_eq!(err.span, Span::new(2, 4));
    }

    #[test]
    fn error_on_unterminated_nested_block_comment() {
        // The inner comment is closed but the outer one is not.
        let err = lex_error("/* outer /* inner */");
        assert_eq!(err.message, "unterminated block comment");
        assert_eq!(err.span, Span::new(0, 2));
    }

    #[test]
    fn error_on_block_comment_with_only_star_at_end() {
        let err = lex_error("/* almost *");
        assert_eq!(err.message, "unterminated block comment");
    }

    #[test]
    fn two_to_the_63_is_accepted_for_i64_min() {
        // i64::MAX + 1 is only valid after a unary minus; the parser checks
        // that, so the lexer lets it through.
        assert_eq!(
            kinds("-9223372036854775808"),
            vec![Minus, Int(MAX_INT_LITERAL), Eof]
        );
    }

    #[test]
    fn error_on_integer_overflow() {
        // 2^63 + 1: too large even for i64::MIN.
        let err = lex_error("let x = 9223372036854775809;");
        assert_eq!(err.message, "integer literal is too large for i64");
        assert_eq!(err.span, Span::new(8, 27));
    }

    #[test]
    fn error_on_integer_overflowing_u64() {
        // u64::MAX + 1, which overflows the accumulator itself.
        let err = lex_error("18446744073709551616");
        assert_eq!(err.message, "integer literal is too large for i64");
        assert_eq!(err.span, Span::new(0, 20));
    }

    #[test]
    fn error_on_very_long_integer_covers_whole_literal() {
        let err = lex_error("123456789012345678901234567890");
        assert_eq!(err.span, Span::new(0, 30));
    }

    #[test]
    fn error_on_integer_with_letter_suffix() {
        let err = lex_error("x = 123abc;");
        assert_eq!(err.message, "invalid suffix `abc` for integer literal");
        assert_eq!(err.span, Span::new(7, 10));
    }

    #[test]
    fn errors_inside_comments_are_ignored() {
        assert_eq!(kinds("/* @ $ & 99999999999999999999 */"), vec![Eof]);
    }

    // ---- Spans --------------------------------------------------------

    #[test]
    fn spans_of_simple_tokens() {
        assert_eq!(
            spans("fn main() -> i64 {}"),
            vec![
                (Fn, 0, 2),
                (ident("main"), 3, 7),
                (LParen, 7, 8),
                (RParen, 8, 9),
                (Arrow, 10, 12),
                (ident("i64"), 13, 16),
                (LBrace, 17, 18),
                (RBrace, 18, 19),
                (Eof, 19, 19),
            ]
        );
    }

    #[test]
    fn spans_of_two_character_operators() {
        assert_eq!(
            spans("a<=b==c"),
            vec![
                (ident("a"), 0, 1),
                (Le, 1, 3),
                (ident("b"), 3, 4),
                (EqEq, 4, 6),
                (ident("c"), 6, 7),
                (Eof, 7, 7),
            ]
        );
    }

    #[test]
    fn spans_of_integer_literals() {
        assert_eq!(
            spans("  12345 0"),
            vec![(Int(12345), 2, 7), (Int(0), 8, 9), (Eof, 9, 9)]
        );
    }

    #[test]
    fn spans_skip_comments_and_newlines() {
        assert_eq!(
            spans("x // c\n/* d */ y"),
            vec![(ident("x"), 0, 1), (ident("y"), 15, 16), (Eof, 16, 16)]
        );
    }

    #[test]
    fn spans_are_byte_offsets_after_non_ascii_comment() {
        // "é" is two bytes, so `x` starts at byte 9 even though it is the
        // ninth character (index 8).
        assert_eq!(spans("/* é */ x"), vec![(ident("x"), 9, 10), (Eof, 10, 10)]);
    }

    #[test]
    fn eof_span_is_at_end_after_trailing_whitespace() {
        let tokens = tokenize("a  \n").unwrap();
        assert_eq!(tokens.last().unwrap().span, Span::new(4, 4));
    }

    #[test]
    fn every_span_slices_back_to_its_token_text() {
        let source = "struct Point { x: i64 }\nlet mut p = q.x >= 10 || !done;";
        let tokens = tokenize(source).unwrap();
        for token in &tokens {
            let text = &source[token.span.start..token.span.end];
            if token.kind == Eof {
                assert_eq!(text, "");
            } else {
                assert_eq!(text, token.kind.to_string());
            }
        }
    }
}
