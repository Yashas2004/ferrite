//! Source locations.
//!
//! A `Span` is a half-open byte range `start..end` into the source text.
//! Byte offsets are cheap to store and compare; line and column numbers are
//! only computed when we need to show something to a human.

/// A half-open byte range `start..end` into the source text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    pub start: usize,
    pub end: usize,
}

impl Span {
    pub fn new(start: usize, end: usize) -> Span {
        Span { start, end }
    }
}

/// Maps byte offsets to 1-based line and column numbers.
///
/// Building the index scans the source once; each lookup is then a binary
/// search over line start offsets, so printing many tokens stays cheap.
pub struct LineIndex<'a> {
    source: &'a str,
    /// Byte offset of the first character of each line.
    line_starts: Vec<usize>,
}

impl<'a> LineIndex<'a> {
    pub fn new(source: &'a str) -> LineIndex<'a> {
        let mut line_starts = vec![0];
        let bytes = source.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'\n' {
                line_starts.push(i + 1);
            }
            i += 1;
        }
        LineIndex {
            source,
            line_starts,
        }
    }

    /// Returns the 1-based `(line, column)` of a byte offset.
    ///
    /// Columns count characters, not bytes, so a multi-byte character
    /// earlier on the line still counts as one column. Offsets past the end
    /// of the source are clamped to the end.
    pub fn line_col(&self, offset: usize) -> (usize, usize) {
        let offset = offset.min(self.source.len());
        let line_idx = match self.line_starts.binary_search(&offset) {
            Ok(idx) => idx,
            Err(idx) => idx - 1,
        };
        let line_start = self.line_starts[line_idx];
        let column = self.source[line_start..offset].chars().count() + 1;
        (line_idx + 1, column)
    }

    /// Byte offset where the given 1-based line starts.
    pub fn line_start(&self, line: usize) -> usize {
        self.line_starts[line - 1]
    }

    /// Text of the given 1-based line, without its line terminator.
    pub fn line_text(&self, line: usize) -> &'a str {
        let start = self.line_starts[line - 1];
        let end = if line < self.line_starts.len() {
            // Exclude the '\n' that starts the next line.
            self.line_starts[line] - 1
        } else {
            self.source.len()
        };
        let text = &self.source[start..end];
        text.strip_suffix('\r').unwrap_or(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_col_on_first_line() {
        let index = LineIndex::new("let x = 1;");
        assert_eq!(index.line_col(0), (1, 1));
        assert_eq!(index.line_col(4), (1, 5));
    }

    #[test]
    fn line_col_across_lines() {
        let source = "fn a\nfn b\n\nfn c";
        let index = LineIndex::new(source);
        assert_eq!(index.line_col(5), (2, 1)); // 'f' of "fn b"
        assert_eq!(index.line_col(4), (1, 5)); // the '\n' ending line 1
        assert_eq!(index.line_col(10), (3, 1)); // empty line
        assert_eq!(index.line_col(14), (4, 4)); // 'c'
    }

    #[test]
    fn line_col_counts_characters_not_bytes() {
        // 'é' is two bytes in UTF-8.
        let index = LineIndex::new("é x");
        assert_eq!(index.line_col(3), (1, 3));
    }

    #[test]
    fn line_col_clamps_past_end() {
        let index = LineIndex::new("ab\n");
        assert_eq!(index.line_col(3), (2, 1));
        assert_eq!(index.line_col(100), (2, 1));
    }

    #[test]
    fn line_text_strips_terminators() {
        let index = LineIndex::new("one\r\ntwo\nthree");
        assert_eq!(index.line_text(1), "one");
        assert_eq!(index.line_text(2), "two");
        assert_eq!(index.line_text(3), "three");
        assert_eq!(index.line_start(3), 9);
    }
}
