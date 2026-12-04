//! Compiler diagnostics.

use std::fmt;

use crate::span::{LineIndex, Span};

/// An error found while compiling, pointing at the source that caused it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompileError {
    pub message: String,
    pub span: Span,
}

impl CompileError {
    pub fn new(message: impl Into<String>, span: Span) -> CompileError {
        CompileError {
            message: message.into(),
            span,
        }
    }

    /// Renders the error in the style of rustc:
    ///
    /// ```text
    /// error: unexpected character '@'
    ///  --> main.rs:2:13
    ///   |
    /// 2 |     let x = @;
    ///   |             ^
    /// ```
    ///
    /// A span that runs past the end of its first line is underlined only up
    /// to the end of that line. An empty span still gets a single `^`.
    pub fn render(&self, filename: &str, source: &str) -> String {
        let index = LineIndex::new(source);
        let (line, column) = index.line_col(self.span.start);
        let line_text = index.line_text(line);
        let line_start = index.line_start(line);

        // Pad up to the start of the span. Tabs are kept as tabs so the
        // caret lines up however wide the terminal renders a tab.
        let start = self.span.start.min(source.len());
        let mut padding = String::new();
        for ch in source[line_start..start].chars() {
            if ch == '\t' {
                padding.push('\t');
            } else {
                padding.push(' ');
            }
        }

        let line_end = line_start + line_text.len();
        let underline_end = self.span.end.min(line_end);
        let mut width = 0;
        if underline_end > start {
            width = source[start..underline_end].chars().count();
        }
        if width == 0 {
            width = 1;
        }

        let line_number = line.to_string();
        let gutter = " ".repeat(line_number.len());

        let mut out = String::new();
        out.push_str(&format!("error: {}\n", self.message));
        out.push_str(&format!("{gutter}--> {filename}:{line}:{column}\n"));
        out.push_str(&format!("{gutter} |\n"));
        out.push_str(&format!("{line_number} | {line_text}\n"));
        out.push_str(&format!("{gutter} | {padding}{}\n", "^".repeat(width)));
        out
    }
}

impl fmt::Display for CompileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for CompileError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_single_character_span() {
        let source = "fn main() {\n    let x = @;\n}\n";
        let error = CompileError::new("unexpected character '@'", Span::new(24, 25));
        let expected = "\
error: unexpected character '@'
 --> main.rs:2:13
  |
2 |     let x = @;
  |             ^
";
        assert_eq!(error.render("main.rs", source), expected);
    }

    #[test]
    fn renders_multi_character_span() {
        let source = "let n = 99999999999999999999;";
        let error = CompileError::new("too large", Span::new(8, 28));
        let rendered = error.render("big.rs", source);
        assert!(rendered.contains(" --> big.rs:1:9\n"));
        assert!(rendered.ends_with(&format!("  |         {}\n", "^".repeat(20))));
    }

    #[test]
    fn underline_stops_at_end_of_line() {
        let source = "/* open\nstill open";
        let error = CompileError::new("unterminated", Span::new(0, source.len()));
        let rendered = error.render("c.rs", source);
        assert!(rendered.ends_with("1 | /* open\n  | ^^^^^^^\n"));
    }

    #[test]
    fn gutter_widens_with_line_number() {
        let source = "\n".repeat(11) + "@";
        let error = CompileError::new("bad", Span::new(11, 12));
        let rendered = error.render("f.rs", &source);
        assert!(rendered.contains("  --> f.rs:12:1\n"));
        assert!(rendered.contains("12 | @\n"));
        assert!(rendered.ends_with("   | ^\n"));
    }

    #[test]
    fn empty_span_at_end_of_file_gets_one_caret() {
        let source = "let x";
        let error = CompileError::new("expected ';'", Span::new(5, 5));
        let rendered = error.render("e.rs", source);
        assert!(rendered.ends_with("1 | let x\n  |      ^\n"));
    }
}
