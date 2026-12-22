//! The grammar as a program's author sees it: what parses, what does not, and
//! what a syntax error says and points at.

use vuzol::error::SyntaxError;
use vuzol::{JSError, Runtime};

fn syntax_error(source: &str) -> SyntaxError {
    match Runtime::new().eval(source) {
        Err(JSError::SyntaxError(error)) => error,
        other => panic!("{source}: expected a syntax error, got {other:?}"),
    }
}

fn assert_syntax_errors(cases: &[(&str, &str)]) {
    for (source, message) in cases {
        let error = syntax_error(source);
        assert!(
            error.message.contains(message),
            "{source}: the error says {:?}, not {message:?}",
            error.message
        );
    }
}

#[test]
fn spellings_the_language_does_not_have_are_errors() {
    assert_syntax_errors(&[
        ("'text'", "double quotes"),
        ("let $x = 1;", "unexpected character `$`"),
        ("let x = 1; x += 1;", "`x = x + 1`"),
        ("let x = 1; x -= 1;", "`x = x + 1`"),
        ("let x = 1; x *= 2;", "`x = x + 1`"),
        ("let x = 1; x /= 2;", "`x = x + 1`"),
        ("let x = 1; x %= 2;", "`x = x + 1`"),
        ("1 & 2", "unexpected character `&`"),
        ("1 ^ 2", "unexpected character `^`"),
    ]);
}

#[test]
fn an_unterminated_comment_is_an_error() {
    assert_syntax_errors(&[("1 /* one", "unterminated comment"), ("/*/", "unterminated comment")]);
}

#[test]
fn a_syntax_error_points_at_the_offending_token() {
    for (source, line, column) in [
        ("let 5 = 1;", 1, 5),
        ("1 as str", 1, 6),
        ("let a = 1;\na.5", 2, 3),
        ("1 +\n  ) + 2", 2, 3),
        ("_ + 1", 1, 1),
        ("  9223372036854775808 + 1", 1, 3),
        ("match (1) { 9223372036854775808 => 1 }", 1, 13),
        ("perform 5 + 1", 1, 9),
        ("let x = \"abc", 1, 9),
        ("1 +\n  /* open", 2, 3),
        ("(1 + ", 1, 6),
    ] {
        let error = syntax_error(source);
        assert_eq!((error.line, error.column), (line, column), "{source}: {error:?}");
    }
}

#[test]
fn an_error_column_counts_characters() {
    let error = syntax_error("\"\u{e9}\u{1f980}\" + )");
    assert_eq!((error.line, error.column), (1, 8));
}
