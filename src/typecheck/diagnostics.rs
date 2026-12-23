//! What the checker reports about a program, and how it looks in a terminal.

use std::fmt;

use crate::span::{LineCol, Span};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Severity {
    Error,
    Warning,
}

/// Names one kind of mistake. Where rustc has the same mistake, the number is
/// the one that rustc uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Code {
    /// A `match` misses values.
    MissingPattern,
    /// A clause does not take what its effect gives it.
    ClauseParameters,
    VariantPatternArity,
    PatternFieldTwice,
    UnknownPatternField,
    MissingPatternField,
    ArgumentCount,
    FieldGivenTwice,
    MissingField,
    DuplicateField,
    /// A pattern binds a name that a variant has.
    VariantAsBinding,
    DuplicateClause,
    /// A type of a host effect that holds a function or another part of the
    /// program.
    NotHostData,
    /// A `return`, `break` or `continue` for something outside of a `handle`.
    LeavesHandle,
    /// A type that cannot be the key of a `Map`.
    WrongKey,
    /// A type or a `match` that would take too long to check.
    TooLarge,
    AnnotationNeeded,
    TypeMismatch,
    /// A type contains itself with other type arguments.
    IrregularRecursion,
    Operands,
    ImmutableAssignment,
    /// A function performs an effect that its row does not have.
    MissingEffect,
    DuplicateGeneric,
    WrongTypeArguments,
    UnknownEffect,
    /// A `struct` or `enum` has a part that it cannot have.
    WrongDeclaration,
    /// A clause for an effect that only the runtime handles.
    CannotHandle,
    ReservedName,
    /// The program performs an effect outside of every handler for it.
    UnhandledEffect,
    /// The program needs a host effect that the host did not grant.
    NotGranted,
    UnknownType,
    DuplicateInPattern,
    UnknownName,
    Redeclaration,
    /// A pattern does not have the form of its variant.
    VariantPattern,
    /// An expression does not have the form of its variant.
    VariantForm,
    UnknownField,
    ReturnOutsideFunction,
    NotAStruct,
    UnknownMember,
    NotIndexable,
    NotCallable,
    InfiniteType,
    UnreachableArm,
}

/// A place in the source and what to say about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Label {
    pub span: Span,
    /// Empty to mark the place without words.
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub code: Code,
    pub message: String,
    pub primary: Label,
    /// Other places that explain the mistake.
    pub secondary: Vec<Label>,
    pub help: Vec<String>,
}

impl Code {
    pub fn severity(self) -> Severity {
        match self {
            Code::UnreachableArm => Severity::Warning,
            Code::MissingPattern
            | Code::ClauseParameters
            | Code::VariantPatternArity
            | Code::PatternFieldTwice
            | Code::UnknownPatternField
            | Code::MissingPatternField
            | Code::ArgumentCount
            | Code::FieldGivenTwice
            | Code::MissingField
            | Code::DuplicateField
            | Code::VariantAsBinding
            | Code::DuplicateClause
            | Code::NotHostData
            | Code::LeavesHandle
            | Code::CannotHandle
            | Code::WrongKey
            | Code::TooLarge
            | Code::AnnotationNeeded
            | Code::TypeMismatch
            | Code::IrregularRecursion
            | Code::Operands
            | Code::ImmutableAssignment
            | Code::MissingEffect
            | Code::DuplicateGeneric
            | Code::WrongTypeArguments
            | Code::UnknownEffect
            | Code::WrongDeclaration
            | Code::ReservedName
            | Code::UnhandledEffect
            | Code::NotGranted
            | Code::UnknownType
            | Code::DuplicateInPattern
            | Code::UnknownName
            | Code::Redeclaration
            | Code::VariantPattern
            | Code::VariantForm
            | Code::UnknownField
            | Code::ReturnOutsideFunction
            | Code::NotAStruct
            | Code::UnknownMember
            | Code::NotIndexable
            | Code::NotCallable
            | Code::InfiniteType => Severity::Error,
        }
    }
}

impl fmt::Display for Code {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Code::MissingPattern => "E0004",
            Code::ClauseParameters => "E0050",
            Code::VariantPatternArity => "E0023",
            Code::PatternFieldTwice => "E0025",
            Code::UnknownPatternField => "E0026",
            Code::MissingPatternField => "E0027",
            Code::ArgumentCount => "E0061",
            Code::FieldGivenTwice => "E0062",
            Code::MissingField => "E0063",
            Code::WrongTypeArguments => "E0107",
            Code::DuplicateField => "E0124",
            Code::VariantAsBinding => "E0170",
            Code::DuplicateClause => "E0201",
            Code::NotHostData => "E0204",
            Code::LeavesHandle => "E0267",
            Code::TooLarge => "E0275",
            Code::WrongKey => "E0277",
            Code::AnnotationNeeded => "E0282",
            Code::TypeMismatch => "E0308",
            Code::IrregularRecursion => "E0320",
            Code::Operands => "E0369",
            Code::ImmutableAssignment => "E0384",
            Code::MissingEffect => "E0401",
            Code::DuplicateGeneric => "E0403",
            Code::UnknownEffect => "E0405",
            Code::WrongDeclaration => "E0406",
            Code::CannotHandle => "E0407",
            Code::ReservedName => "E0410",
            Code::UnhandledEffect => "E0411",
            Code::UnknownType => "E0412",
            Code::NotGranted => "E0413",
            Code::DuplicateInPattern => "E0416",
            Code::UnknownName => "E0425",
            Code::Redeclaration => "E0428",
            Code::VariantPattern => "E0532",
            Code::VariantForm => "E0533",
            Code::UnknownField => "E0560",
            Code::ReturnOutsideFunction => "E0572",
            Code::NotAStruct => "E0574",
            Code::UnknownMember => "E0599",
            Code::NotIndexable => "E0608",
            Code::NotCallable => "E0618",
            Code::InfiniteType => "E0644",
            Code::UnreachableArm => "W0001",
        })
    }
}

impl fmt::Display for Severity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Severity::Error => "error",
            Severity::Warning => "warning",
        })
    }
}

impl Diagnostic {
    pub fn new(
        code: Code,
        message: impl Into<String>,
        span: Span,
        label: impl Into<String>,
    ) -> Self {
        Self {
            code,
            message: message.into(),
            primary: Label {
                span,
                text: label.into(),
            },
            secondary: Vec::new(),
            help: Vec::new(),
        }
    }

    pub fn with_label(mut self, span: Span, text: impl Into<String>) -> Self {
        self.secondary.push(Label {
            span,
            text: text.into(),
        });
        self
    }

    pub fn with_help(mut self, help: impl Into<String>) -> Self {
        self.help.push(help.into());
        self
    }

    pub fn severity(&self) -> Severity {
        self.code.severity()
    }

    /// The diagnostic as text for a terminal, with the source lines it points
    /// at. `source` must be the text that was checked.
    pub fn render(&self, file_name: &str, source: &str) -> String {
        let at = LineCol::of(source, self.primary.span.start);
        let excerpt = Excerpt::new(self, source);
        let margin = " ".repeat(excerpt.number_width());
        let mut out = format!(
            "{}[{}]: {}\n{margin}--> {file_name}:{}:{}\n{margin} |\n",
            self.severity(),
            self.code,
            self.message,
            at.line,
            at.column
        );
        excerpt.write(&mut out);
        if !self.help.is_empty() {
            out.push_str(&format!("{margin} |\n"));
        }
        for help in &self.help {
            out.push_str(&format!("{margin} = help: {help}\n"));
        }
        out
    }
}

/// How many diagnostics [`render_all`] shows.
const MAX_SHOWN: usize = 50;

/// The diagnostics as text for a terminal. Of very many it shows the first ones.
pub fn render_all(diagnostics: &[Diagnostic], file_name: &str, source: &str) -> String {
    let shown = diagnostics.iter().take(MAX_SHOWN);
    let mut out = shown
        .map(|diagnostic| diagnostic.render(file_name, source))
        .collect::<Vec<_>>()
        .join("\n");
    if diagnostics.len() > MAX_SHOWN {
        out.push_str(&format!(
            "\nand {} more errors\n",
            diagnostics.len() - MAX_SHOWN
        ));
    }
    out
}

/// Why the checker refused a program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rejection {
    source: String,
    diagnostics: Vec<Diagnostic>,
}

impl Rejection {
    pub(crate) fn new(source: &str, diagnostics: Vec<Diagnostic>) -> Self {
        debug_assert!(
            diagnostics
                .iter()
                .any(|diagnostic| diagnostic.severity() == Severity::Error),
            "a program is refused for an error"
        );
        Self {
            source: source.to_string(),
            diagnostics,
        }
    }

    /// In the order of the source. At least one is an error.
    pub fn diagnostics(&self) -> &[Diagnostic] {
        &self.diagnostics
    }

    /// The text for a terminal. `file_name` is where the program came from.
    pub fn render(&self, file_name: &str) -> String {
        render_all(&self.diagnostics, file_name, &self.source)
    }
}

/// An embedder that knows the name of the file calls [`Rejection::render`].
impl fmt::Display for Rejection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.render("<program>").trim_end())
    }
}

/// How many columns a tab takes. The excerpt shows spaces in its place.
const TAB_WIDTH: usize = 4;

/// How many columns of a source line the excerpt shows. Generated source can
/// have lines of any length, and every diagnostic repeats its line.
const MAX_WIDTH: usize = 160;

/// Stands where a part of a long line is missing.
const CUT: &str = "...";

/// The part of a label that lies on one line, in display columns.
#[derive(Debug, Clone, Copy)]
struct Mark<'a> {
    /// Index of the line, from 0.
    line: usize,
    start: usize,
    /// Greater than `start`.
    end: usize,
    symbol: char,
    text: &'a str,
}

/// The columns of a line that the excerpt shows.
#[derive(Debug, Clone, Copy)]
struct Window {
    from: usize,
    to: usize,
    /// How wide the whole line is.
    line: usize,
}

impl Window {
    /// Shows the column `focus` and a part of what comes before it.
    fn around(focus: usize, text: &str) -> Self {
        let line = text.chars().map(columns).sum();
        let last = usize::saturating_sub(line, MAX_WIDTH);
        let from = focus.saturating_sub(MAX_WIDTH / 4).min(last);
        // A mark can stand behind the last character.
        let to = if line <= MAX_WIDTH {
            usize::MAX
        } else {
            from + MAX_WIDTH
        };
        Self { from, to, line }
    }

    fn text(self, text: &str) -> String {
        let mut out = String::new();
        let mut column = 0;
        for c in text.chars() {
            let end = column + columns(c);
            if column >= self.to {
                break;
            }
            if column >= self.from && end <= self.to {
                out.push_str(&shown(c));
            } else {
                // A wide character on an edge leaves its columns empty.
                let inside = end.min(self.to).saturating_sub(column.max(self.from));
                out.extend(std::iter::repeat_n(' ', inside));
            }
            column = end;
        }
        let mut row = Row(out);
        if self.from > 0 {
            row.replace(0, CUT);
        }
        if self.to < self.line {
            row.replace(MAX_WIDTH - CUT.len(), CUT);
        }
        row.0
    }

    /// A mark outside of the window moves to its edge, so that its text stays.
    fn mark(self, mark: Mark) -> Mark {
        let start = mark.start.clamp(self.from, self.to - 1);
        let end = mark.end.clamp(start + 1, self.to);
        Mark {
            start: start - self.from,
            end: end - self.from,
            ..mark
        }
    }
}

/// The source lines that a diagnostic points at.
struct Excerpt<'a> {
    lines: Vec<&'a str>,
    /// Never empty, in the order of their lines.
    marks: Vec<Mark<'a>>,
}

impl<'a> Excerpt<'a> {
    fn new(diagnostic: &'a Diagnostic, source: &'a str) -> Self {
        let lines: Vec<&str> = source
            .split('\n')
            .map(|line| line.strip_suffix('\r').unwrap_or(line))
            .collect();
        let mut marks = marks(&diagnostic.primary, '^', source, &lines);
        for label in &diagnostic.secondary {
            marks.extend(self::marks(label, '-', source, &lines));
        }
        marks.sort_by_key(|mark| mark.line);
        Self { lines, marks }
    }

    fn number_width(&self) -> usize {
        let last = self.marks.last().map_or(0, |mark| mark.line);
        (last + 1).to_string().len()
    }

    fn write(&self, out: &mut String) {
        let width = self.number_width();
        let mut previous: Option<usize> = None;
        for marks in self.marks.chunk_by(|a, b| a.line == b.line) {
            let line = marks[0].line;
            match previous.map(|previous| line - previous) {
                Some(2) => {
                    let window = Window::around(0, self.lines[line - 1]);
                    self.write_line(line - 1, window, out);
                }
                Some(3..) => out.push_str("...\n"),
                _ => {}
            }
            let focus = marks.iter().find(|mark| mark.symbol == '^');
            let window = Window::around(focus.unwrap_or(&marks[0]).start, self.lines[line]);
            self.write_line(line, window, out);
            let marks: Vec<Mark> = marks.iter().map(|mark| window.mark(*mark)).collect();
            for row in rows_below(&marks) {
                out.push_str(&format!("{:width$} | {}\n", "", row.trim_end()));
            }
            previous = Some(line);
        }
    }

    fn write_line(&self, line: usize, window: Window, out: &mut String) {
        let width = self.number_width();
        let text = window.text(self.lines[line]);
        let row = format!("{:>width$} | {text}", line + 1);
        out.push_str(row.trim_end());
        out.push('\n');
    }
}

/// A label on several lines marks the first and the last one, and its text
/// stands at the last.
fn marks<'a>(label: &'a Label, symbol: char, source: &str, lines: &[&str]) -> Vec<Mark<'a>> {
    let start = position(source, label.span.start.0 as usize);
    // The end is exclusive. A label that ends in a line break ends on the line
    // before it.
    let covered = label.span.text(source).trim_end();
    let end = position(source, label.span.start.0 as usize + covered.len());
    let mark = |line: usize, from: usize, to: usize, text: &'a str| {
        let columns = |bytes: usize| {
            let bytes = bytes.min(lines[line].len());
            lines[line][..bytes].chars().map(columns).sum::<usize>()
        };
        let start = columns(from);
        Mark {
            line,
            start,
            end: columns(to).max(start + 1),
            symbol,
            text,
        }
    };
    if start.0 == end.0 {
        return vec![mark(start.0, start.1, end.1, &label.text)];
    }
    let last = lines[end.0];
    let indent = last.len() - last.trim_start().len();
    vec![
        mark(start.0, start.1, lines[start.0].len(), ""),
        mark(end.0, indent, end.1, &label.text),
    ]
}

/// The index of the line that holds the byte at `offset`, and the bytes of
/// that line before it.
fn position(source: &str, offset: usize) -> (usize, usize) {
    let before = &source[..offset];
    let line_start = before.rfind('\n').map_or(0, |newline| newline + 1);
    (before.matches('\n').count(), offset - line_start)
}

/// The underlines of one line and the texts that hang from them.
fn rows_below(marks: &[Mark]) -> Vec<String> {
    let mut underline = Row::default();
    // The primary label is drawn last, so it stays whole where labels overlap.
    for symbol in ['-', '^'] {
        for mark in marks.iter().filter(|mark| mark.symbol == symbol) {
            for column in mark.start..mark.end {
                underline.put(column, symbol);
            }
        }
    }

    let mut hanging: Vec<&Mark> = marks.iter().filter(|mark| !mark.text.is_empty()).collect();
    hanging.sort_by_key(|mark| mark.start);
    let beside = hanging.pop_if(|last| marks.iter().all(|mark| mark.end <= last.end));
    if let Some(mark) = beside {
        underline.write(mark.end + 1, mark.text);
    }

    let mut rows = vec![underline.0];
    if !hanging.is_empty() {
        rows.push(stems(&hanging).0);
    }
    while let Some(mark) = hanging.pop() {
        let mut row = stems(&hanging);
        row.write(mark.start, mark.text);
        rows.push(row.0);
    }
    rows
}

fn stems(marks: &[&Mark]) -> Row {
    let mut row = Row::default();
    for mark in marks {
        row.put(mark.start, '|');
    }
    row
}

/// A line of the drawing, where every character is one column wide.
#[derive(Default)]
struct Row(String);

impl Row {
    fn put(&mut self, column: usize, symbol: char) {
        self.pad_to(column);
        let mut chars: Vec<char> = self.0.chars().collect();
        if column < chars.len() {
            chars[column] = symbol;
        } else {
            chars.push(symbol);
        }
        self.0 = chars.into_iter().collect();
    }

    /// Writes `text` over what stands at `column`.
    fn replace(&mut self, column: usize, text: &str) {
        for (at, symbol) in text.chars().enumerate() {
            self.put(column + at, symbol);
        }
    }

    /// Writes `text` at `column` and drops what stood there and after it.
    fn write(&mut self, column: usize, text: &str) {
        self.pad_to(column);
        self.0 = self.0.chars().take(column).collect();
        self.0.push_str(text);
    }

    fn pad_to(&mut self, column: usize) {
        let missing = column.saturating_sub(self.0.chars().count());
        self.0.extend(std::iter::repeat_n(' ', missing));
    }
}

/// What the excerpt prints for a character of the source.
fn shown(c: char) -> String {
    match c {
        '\t' => " ".repeat(TAB_WIDTH),
        // A source file must not control the terminal.
        c if c.is_control() => char::REPLACEMENT_CHARACTER.to_string(),
        c => c.to_string(),
    }
}

/// How many terminal columns [`shown`] takes. This covers combining marks, East
/// Asian wide characters and emoji, not every rule of Unicode.
fn columns(c: char) -> usize {
    match c {
        '\t' => TAB_WIDTH,
        '\u{300}'..='\u{36f}' | '\u{200b}'..='\u{200f}' | '\u{fe00}'..='\u{fe0f}' => 0,
        '\u{1100}'..='\u{115f}'
        | '\u{2e80}'..='\u{a4cf}'
        | '\u{ac00}'..='\u{d7a3}'
        | '\u{f900}'..='\u{faff}'
        | '\u{fe30}'..='\u{fe6f}'
        | '\u{ff00}'..='\u{ff60}'
        | '\u{ffe0}'..='\u{ffe6}'
        | '\u{1f300}'..='\u{1faff}'
        | '\u{20000}'..='\u{3fffd}' => 2,
        _ => 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::span::BytePos;

    /// The place where `text` first stands in `source`.
    fn find(source: &str, text: &str) -> Span {
        let start = source.find(text).expect("the text is in the source") as u32;
        Span::new(BytePos(start), BytePos(start + text.len() as u32))
    }

    fn mismatch(source: &str, at: &str, label: &str) -> Diagnostic {
        Diagnostic::new(
            Code::TypeMismatch,
            "mismatched types",
            find(source, at),
            label,
        )
    }

    #[track_caller]
    fn assert_renders(diagnostic: &Diagnostic, source: &str, expected: &str) {
        let rendered = diagnostic.render("job.vzl", source);
        assert_eq!(rendered, expected, "\n{rendered}\n{expected}");
    }

    #[test]
    fn a_label_explains_the_primary_one_from_the_same_line() {
        let source = "let a = 1;\nlet x: i64 = perform AskHuman!(\"approve?\");\n";
        let diagnostic = mismatch(
            source,
            "perform AskHuman!(\"approve?\")",
            "expected `i64`, found `str`",
        )
        .with_label(find(source, "i64"), "expected because of this type");
        assert_renders(
            &diagnostic,
            source,
            r#"error[E0308]: mismatched types
 --> job.vzl:2:14
  |
2 | let x: i64 = perform AskHuman!("approve?");
  |        ---   ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ expected `i64`, found `str`
  |        |
  |        expected because of this type
"#,
        );
    }

    #[test]
    fn help_follows_the_excerpt() {
        let source = "fn deploy() {\n    perform Print!(1);\n}";
        let diagnostic = Diagnostic::new(
            Code::MissingEffect,
            "missing effect `Print`",
            find(source, "perform Print!(1)"),
            "",
        )
        .with_help("first")
        .with_help("second");
        assert_renders(
            &diagnostic,
            source,
            "error[E0401]: missing effect `Print`
 --> job.vzl:2:5
  |
2 |     perform Print!(1);
  |     ^^^^^^^^^^^^^^^^^
  |
  = help: first
  = help: second
",
        );
    }

    #[test]
    fn lines_apart_are_shown_with_a_gap_and_aligned_numbers() {
        let source = "a\nb\nc\nd\ne\nf\ng\nh\ni\nj\n";
        let diagnostic = mismatch(source, "j", "here")
            .with_label(find(source, "b"), "far")
            .with_label(find(source, "h"), "near");
        assert_renders(
            &diagnostic,
            source,
            "error[E0308]: mismatched types
  --> job.vzl:10:1
   |
 2 | b
   | - far
...
 8 | h
   | - near
 9 | i
10 | j
   | ^ here
",
        );
    }

    #[test]
    fn a_label_on_several_lines_marks_the_first_and_the_last() {
        let source = "let x: i64 = if ready {\n    1\n    2\n  } else { \"a\" };";
        let diagnostic = mismatch(
            source,
            "if ready {\n    1\n    2\n  } else { \"a\" }",
            "found `str`",
        );
        assert_renders(
            &diagnostic,
            source,
            r#"error[E0308]: mismatched types
 --> job.vzl:1:14
  |
1 | let x: i64 = if ready {
  |              ^^^^^^^^^^
...
4 |   } else { "a" };
  |   ^^^^^^^^^^^^^^ found `str`
"#,
        );
    }

    #[test]
    fn a_label_that_ends_in_a_line_break_stays_on_its_line() {
        let source = "ab\ncd\n";
        let diagnostic = mismatch(source, "ab\n", "here");
        assert_renders(
            &diagnostic,
            source,
            "error[E0308]: mismatched types
 --> job.vzl:1:1
  |
1 | ab
  | ^^ here
",
        );
    }

    #[test]
    fn a_tab_is_as_wide_in_the_line_as_in_the_underline() {
        let source = "{\n\tlet\tx = \"a\";\n}";
        let diagnostic = mismatch(source, "\"a\"", "here").with_label(find(source, "x"), "name");
        assert_renders(
            &diagnostic,
            source,
            r#"error[E0308]: mismatched types
 --> job.vzl:2:10
  |
2 |     let    x = "a";
  |            -   ^^^ here
  |            |
  |            name
"#,
        );
    }

    #[test]
    fn underlines_match_the_width_of_non_ascii_text() {
        for (text, before) in [
            ("\u{43a}\u{440}\u{438}\u{445}\u{442}\u{430}", 6),
            ("\u{4f60}\u{597d}", 4),
            ("\u{1f980}", 2),
            ("e\u{301}", 1),
        ] {
            let source = format!("f(\"{text}\", bad)");
            let diagnostic = mismatch(&source, "bad", "here");
            let rendered = diagnostic.render("job.vzl", &source);
            let line = rendered.lines().nth(4).expect("the underline");
            let columns = "f(\"\", ".len() + before;
            assert_eq!(
                line,
                format!("  | {}^^^ here", " ".repeat(columns)),
                "{text}"
            );
        }
    }

    #[test]
    fn a_carriage_return_ends_a_line_and_other_control_characters_are_replaced() {
        let source = "let a = \"\u{1b}[31m\";\r\nbad\r\n";
        let diagnostic = mismatch(source, "bad", "here").with_label(find(source, "a"), "there");
        let rendered = diagnostic.render("job.vzl", source);
        assert!(!rendered.contains(['\r', '\u{1b}']), "{rendered:?}");
        assert!(rendered.contains("2 | bad\n  | ^^^ here\n"), "{rendered}");
    }

    #[test]
    fn overlapping_labels_keep_every_text() {
        let source = "xs.push(\"a\")";
        let diagnostic = mismatch(source, "\"a\"", "found `str`")
            .with_label(find(source, source), "in this call")
            .with_label(find(source, "xs"), "a `Vec<i64>`");
        assert_renders(
            &diagnostic,
            source,
            r#"error[E0308]: mismatched types
 --> job.vzl:1:9
  |
1 | xs.push("a")
  | --------^^^-
  | |       |
  | |       found `str`
  | a `Vec<i64>`
  | in this call
"#,
        );
    }

    /// The source line and the rows below it.
    fn drawing(diagnostic: &Diagnostic, source: &str) -> Vec<String> {
        let rendered = diagnostic.render("job.vzl", source);
        rendered.lines().skip(3).map(str::to_string).collect()
    }

    #[test]
    fn a_long_line_shows_the_part_around_the_label() {
        let source = format!("f({}bad{})", "1, ".repeat(1000), ", 1".repeat(1000));
        let lines = drawing(&mismatch(&source, "bad", "here"), &source);
        let shown = lines[0].strip_prefix("1 | ").expect("the line number");
        assert_eq!(shown.chars().count(), MAX_WIDTH);
        assert!(shown.starts_with("..."), "{shown}");
        assert!(shown.ends_with("..."), "{shown}");
        assert_eq!(lines[0].find("bad"), lines[1].find("^^^"));
        assert!(lines[1].ends_with("^^^ here"), "{}", lines[1]);
    }

    #[test]
    fn a_long_line_is_cut_only_where_text_is_missing() {
        let long = "x".repeat(MAX_WIDTH);
        for (source, start, end) in [
            (format!("bad {long}"), "bad", "..."),
            (format!("{long} bad"), "...", " bad"),
            (format!("bad{}", "x".repeat(MAX_WIDTH - 3)), "bad", "xxx"),
        ] {
            let line = &drawing(&mismatch(&source, "bad", "here"), &source)[0];
            let shown = line.strip_prefix("1 | ").expect("the line number");
            assert!(shown.starts_with(start) && shown.ends_with(end), "{shown}");
        }
    }

    #[test]
    fn a_label_outside_the_shown_part_keeps_its_text() {
        let source = format!("first {} bad {} last", "1 ".repeat(500), "2 ".repeat(500));
        let diagnostic = mismatch(&source, "bad", "here")
            .with_label(find(&source, "first"), "on the left")
            .with_label(find(&source, "last"), "on the right");
        let lines = drawing(&diagnostic, &source);
        let drawn = lines.join("\n");
        for text in ["here", "on the left", "on the right"] {
            assert!(drawn.contains(text), "{drawn}");
        }
        assert_eq!(lines[0].find("bad"), lines[1].find("^^^"));
        assert!(lines[1].chars().count() <= MAX_WIDTH + 40, "{drawn}");
    }

    #[test]
    fn a_label_wider_than_the_shown_part_is_cut() {
        let source = format!("[{}]", "\u{4f60}, ".repeat(2000));
        let lines = drawing(&mismatch(&source, &source, "here"), &source);
        assert!(lines[1].ends_with("^ here"), "{}", lines[1]);
        assert_eq!(lines[1].matches('^').count(), MAX_WIDTH);
    }

    #[test]
    fn the_end_of_the_text_can_be_marked() {
        let source = "let x";
        let end = BytePos(source.len() as u32);
        let diagnostic = Diagnostic::new(
            Code::TypeMismatch,
            "mismatched types",
            Span::new(end, end),
            "here",
        );
        assert_renders(
            &diagnostic,
            source,
            "error[E0308]: mismatched types
 --> job.vzl:1:6
  |
1 | let x
  |      ^ here
",
        );
    }
}
