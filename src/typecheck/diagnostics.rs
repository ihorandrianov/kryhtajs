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
    ArgumentCount,
    AnnotationNeeded,
    TypeMismatch,
    Operands,
    ImmutableAssignment,
    /// A function performs an effect that its row does not have.
    MissingEffect,
    DuplicateGeneric,
    WrongTypeArguments,
    UnknownType,
    DuplicateInPattern,
    UnknownName,
    Redeclaration,
    ReturnOutsideFunction,
    UnknownMember,
    NotCallable,
    InfiniteType,
    NotSupported,
    /// A closure would read a name that its block declares only later.
    CapturedBeforeDeclaration,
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
            | Code::ArgumentCount
            | Code::AnnotationNeeded
            | Code::TypeMismatch
            | Code::Operands
            | Code::ImmutableAssignment
            | Code::MissingEffect
            | Code::DuplicateGeneric
            | Code::WrongTypeArguments
            | Code::UnknownType
            | Code::DuplicateInPattern
            | Code::UnknownName
            | Code::Redeclaration
            | Code::ReturnOutsideFunction
            | Code::UnknownMember
            | Code::NotCallable
            | Code::InfiniteType
            | Code::NotSupported
            | Code::CapturedBeforeDeclaration => Severity::Error,
        }
    }
}

impl fmt::Display for Code {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Code::MissingPattern => "E0004",
            Code::ArgumentCount => "E0061",
            Code::WrongTypeArguments => "E0107",
            Code::AnnotationNeeded => "E0282",
            Code::TypeMismatch => "E0308",
            Code::Operands => "E0369",
            Code::ImmutableAssignment => "E0384",
            Code::MissingEffect => "E0401",
            Code::CapturedBeforeDeclaration => "E0402",
            Code::DuplicateGeneric => "E0403",
            Code::UnknownType => "E0412",
            Code::DuplicateInPattern => "E0416",
            Code::UnknownName => "E0425",
            Code::Redeclaration => "E0428",
            Code::ReturnOutsideFunction => "E0572",
            Code::UnknownMember => "E0599",
            Code::NotCallable => "E0618",
            Code::InfiniteType => "E0644",
            Code::NotSupported => "E0658",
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
    pub fn render(&self, _file_name: &str, _source: &str) -> String {
        todo!()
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
