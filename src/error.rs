//! Compiler diagnostics.

use std::fmt;

use crate::span::{LineIndex, Span};

/// A diagnostic found while compiling, pointing at the source that caused
/// it. Most are errors, which stop compilation; warnings don't.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompileError {
    pub severity: Severity,
    pub message: String,
    pub span: Span,
    /// Secondary locations that explain the error, such as where an
    /// expected type was declared. Rendered after the main snippet.
    pub labels: Vec<Label>,
    /// Extra lines without a location, rendered as `= note: ...`.
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
}

/// A secondary location attached to an error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Label {
    pub kind: LabelKind,
    pub span: Span,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LabelKind {
    /// Background information: "note: expected because of this".
    Note,
    /// A suggested fix: "help: consider making this binding mutable".
    Help,
}

impl CompileError {
    pub fn new(message: impl Into<String>, span: Span) -> CompileError {
        CompileError {
            severity: Severity::Error,
            message: message.into(),
            span,
            labels: Vec::new(),
            notes: Vec::new(),
        }
    }

    /// A warning: rendered like an error, but compilation goes on.
    pub fn warning(message: impl Into<String>, span: Span) -> CompileError {
        let mut warning = CompileError::new(message, span);
        warning.severity = Severity::Warning;
        warning
    }

    /// Adds a `note:` pointing at `span`.
    pub fn with_note_at(mut self, span: Span, message: impl Into<String>) -> CompileError {
        self.labels.push(Label {
            kind: LabelKind::Note,
            span,
            message: message.into(),
        });
        self
    }

    /// Adds a `help:` pointing at `span`.
    pub fn with_help_at(mut self, span: Span, message: impl Into<String>) -> CompileError {
        self.labels.push(Label {
            kind: LabelKind::Help,
            span,
            message: message.into(),
        });
        self
    }

    /// Adds a `= note:` line with no location.
    pub fn with_note(mut self, message: impl Into<String>) -> CompileError {
        self.notes.push(message.into());
        self
    }

    /// Renders the error in the style of rustc:
    ///
    /// ```text
    /// error: mismatched types: expected `i64`, found `bool`
    ///  --> main.rs:2:5
    ///   |
    /// 2 |     true
    ///   |     ^^^^
    ///   |
    /// note: expected `i64` because of return type
    ///  --> main.rs:1:14
    ///   |
    /// 1 | fn main() -> i64 {
    ///   |              ---
    ///   = note: some extra explanation
    /// ```
    ///
    /// A warning starts with `warning:` instead of `error:`. The main
    /// location is underlined with `^`, labels with `-`. A span
    /// that runs past the end of its first line is underlined only up to the
    /// end of that line. An empty span still gets a single marker.
    pub fn render(&self, filename: &str, source: &str) -> String {
        let index = LineIndex::new(source);

        // Every snippet shares one gutter, as wide as the largest line
        // number shown.
        let mut widest_line = index.line_col(self.span.start).0;
        for label in &self.labels {
            let line = index.line_col(label.span.start).0;
            if line > widest_line {
                widest_line = line;
            }
        }
        let gutter = " ".repeat(widest_line.to_string().len());

        let mut out = String::new();
        let prefix = match self.severity {
            Severity::Error => "error",
            Severity::Warning => "warning",
        };
        out.push_str(&format!("{prefix}: {}\n", self.message));
        render_snippet(&mut out, &index, source, filename, &gutter, self.span, '^');

        if !self.labels.is_empty() {
            out.push_str(&format!("{gutter} |\n"));
        }
        for label in &self.labels {
            let prefix = match label.kind {
                LabelKind::Note => "note",
                LabelKind::Help => "help",
            };
            out.push_str(&format!("{prefix}: {}\n", label.message));
            render_snippet(&mut out, &index, source, filename, &gutter, label.span, '-');
        }
        for note in &self.notes {
            out.push_str(&format!("{gutter} = note: {note}\n"));
        }
        out
    }
}

/// Writes the location line and the underlined source line for `span`:
///
/// ```text
///  --> main.rs:2:13
///   |
/// 2 |     let x = @;
///   |             ^
/// ```
fn render_snippet(
    out: &mut String,
    index: &LineIndex,
    source: &str,
    filename: &str,
    gutter: &str,
    span: Span,
    marker: char,
) {
    let (line, column) = index.line_col(span.start);
    let line_text = index.line_text(line);
    let line_start = index.line_start(line);

    // Pad up to the start of the span. Tabs are kept as tabs so the
    // marker lines up however wide the terminal renders a tab.
    let start = span.start.min(source.len());
    let mut padding = String::new();
    for ch in source[line_start..start].chars() {
        if ch == '\t' {
            padding.push('\t');
        } else {
            padding.push(' ');
        }
    }

    let line_end = line_start + line_text.len();
    let underline_end = span.end.min(line_end);
    let mut width = 0;
    if underline_end > start {
        width = source[start..underline_end].chars().count();
    }
    if width == 0 {
        width = 1;
    }

    // Right-align the line number in the shared gutter.
    let line_number = format!("{line:>width$}", width = gutter.len());
    let underline = marker.to_string().repeat(width);
    out.push_str(&format!("{gutter}--> {filename}:{line}:{column}\n"));
    out.push_str(&format!("{gutter} |\n"));
    out.push_str(&format!("{line_number} | {line_text}\n"));
    out.push_str(&format!("{gutter} | {padding}{underline}\n"));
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
    fn renders_labels_and_notes() {
        let source = "fn f() -> i64 {\n    true\n}\n";
        let error = CompileError::new("mismatched types", Span::new(20, 24))
            .with_note_at(Span::new(10, 13), "expected because of this")
            .with_help_at(Span::new(3, 4), "a suggestion")
            .with_note("extra detail");
        let expected = "\
error: mismatched types
 --> f.rs:2:5
  |
2 |     true
  |     ^^^^
  |
note: expected because of this
 --> f.rs:1:11
  |
1 | fn f() -> i64 {
  |           ---
help: a suggestion
 --> f.rs:1:4
  |
1 | fn f() -> i64 {
  |    -
  = note: extra detail
";
        assert_eq!(error.render("f.rs", source), expected);
    }

    #[test]
    fn gutter_is_shared_by_all_snippets() {
        let source = "a\n".repeat(10) + "b";
        let error =
            CompileError::new("bad", Span::new(0, 1)).with_note_at(Span::new(20, 21), "here");
        let rendered = error.render("g.rs", &source);
        assert!(rendered.contains("\n 1 | a\n"));
        assert!(rendered.contains("\n11 | b\n"));
    }

    #[test]
    fn warnings_render_with_their_own_prefix() {
        let source = "fn main() -> i64 { 1 / 0 }";
        let warning =
            CompileError::warning("this operation will panic at runtime", Span::new(19, 24))
                .with_note("attempt to divide by zero");
        let expected = "\
warning: this operation will panic at runtime
 --> w.rs:1:20
  |
1 | fn main() -> i64 { 1 / 0 }
  |                    ^^^^^
  = note: attempt to divide by zero
";
        assert_eq!(warning.render("w.rs", source), expected);
    }

    #[test]
    fn empty_span_at_end_of_file_gets_one_caret() {
        let source = "let x";
        let error = CompileError::new("expected ';'", Span::new(5, 5));
        let rendered = error.render("e.rs", source);
        assert!(rendered.ends_with("1 | let x\n  |      ^\n"));
    }
}
