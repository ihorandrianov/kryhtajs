//! The grammar as a program's author sees it: what parses, what does not, and
//! what a syntax error says and points at.

use vuzol::error::SyntaxError;
use vuzol::{JSError, JSValue, Runtime};

fn eval(source: &str) -> JSValue {
    Runtime::new()
        .eval(source)
        .unwrap_or_else(|error| panic!("{source}: {error}"))
}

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

#[test]
fn a_float_literal_can_have_an_exponent() {
    for (source, expected) in [
        ("1e16", 1e16),
        ("2.5e-3", 0.0025),
        ("1E+2", 100.0),
        ("0.5e1 + 1.0", 6.0),
    ] {
        assert_eq!(eval(source), JSValue::Float(expected), "{source}");
    }
    assert_syntax_errors(&[
        ("1e400", "out of range for f64"),
        ("2.5e309", "out of range for f64"),
    ]);
}

#[test]
fn a_printed_float_reads_back_as_the_same_literal() {
    let mut runtime = Runtime::new();
    for value in [1e16, 1e300, 2.5e-10, f64::MAX, f64::MIN_POSITIVE] {
        let text = runtime.interpreter.to_string(JSValue::Float(value));
        assert_eq!(runtime.eval(&text).unwrap(), JSValue::Float(value), "{text}");
    }
}

#[test]
fn a_pattern_can_be_a_negative_number() {
    for (source, expected) in [
        ("match (-1) { 1 => 10, -1 => 20 }", 20),
        ("match (-2.5) { 2.5 => 10, -2.5 => 20 }", 20),
        ("match (1) { -1 => 10, _ => 20 }", 20),
        (
            "match (-9223372036854775807 - 1) { -9223372036854775808 => 10, _ => 20 }",
            10,
        ),
        ("match ([-1, 2]) { [-1, x] => x, _ => 0 }", 2),
    ] {
        assert_eq!(eval(source), JSValue::Int(expected), "{source}");
    }
    assert_syntax_errors(&[
        ("match (1) { -9223372036854775809 => 1 }", "out of range"),
        ("match (1) { -x => 1 }", "number"),
    ]);
}
