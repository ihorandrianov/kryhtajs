//! Positions in source text.

/// A byte offset into one source text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct BytePos(pub u32);

/// The bytes from `start` up to but not including `end` of one source text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Span {
    pub start: BytePos,
    pub end: BytePos,
}

impl Span {
    pub fn new(start: BytePos, end: BytePos) -> Self {
        debug_assert!(start <= end, "span {start:?}..{end:?} runs backwards");
        Self { start, end }
    }

    /// The span from the start of `self` to the end of `last`.
    pub fn to(self, last: Span) -> Self {
        Self::new(self.start, last.end)
    }

    /// The text this span covers. `source` must be the text it came from.
    pub fn text(self, source: &str) -> &str {
        &source[self.start.0 as usize..self.end.0 as usize]
    }
}

/// A line and a column, both counted from 1. The column counts characters, so
/// it matches what an editor shows for text that is not ASCII.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LineCol {
    pub line: u32,
    pub column: u32,
}

impl LineCol {
    /// Finds `pos` in `source` by reading the text before it.
    pub fn of(source: &str, pos: BytePos) -> Self {
        let before = &source[..pos.0 as usize];
        let line_start = before.rfind('\n').map_or(0, |newline| newline + 1);
        let count = |n: usize| u32::try_from(n + 1).unwrap_or(u32::MAX);
        Self {
            line: count(before.matches('\n').count()),
            column: count(before[line_start..].chars().count()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(source: &str, pos: u32) -> (u32, u32) {
        let LineCol { line, column } = LineCol::of(source, BytePos(pos));
        (line, column)
    }

    #[test]
    fn lines_and_columns_count_from_one() {
        let source = "ab\ncd\n";
        assert_eq!(at(source, 0), (1, 1));
        assert_eq!(at(source, 1), (1, 2));
        assert_eq!(at(source, 2), (1, 3), "the newline ends its line");
        assert_eq!(at(source, 3), (2, 1));
        assert_eq!(at(source, 6), (3, 1), "the end of the text is a position");
    }

    #[test]
    fn a_column_counts_characters_not_bytes() {
        assert_eq!(at("\u{e9}\u{1f980}x", 6), (1, 3));
    }

    #[test]
    fn a_span_covers_its_text() {
        let first = Span::new(BytePos(0), BytePos(2));
        let last = Span::new(BytePos(5), BytePos(7));
        assert_eq!(first.text("ab + cd"), "ab");
        assert_eq!(first.to(last).text("ab + cd"), "ab + cd");
    }
}
