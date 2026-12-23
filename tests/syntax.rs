//! The grammar as a program's author sees it: what parses, what does not, and
//! what a syntax error says and points at.

use vuzol::error::SyntaxError;
use vuzol::{HostValue, JSError, JSValue, RunOutcome, Runtime};

fn eval(source: &str) -> JSValue {
    Runtime::new()
        .eval(source)
        .unwrap_or_else(|error| panic!("{source}: {error}"))
}

fn fault(source: &str) -> String {
    match Runtime::new().eval(source) {
        Ok(value) => panic!("{source}: expected a fault, got {value:?}"),
        Err(error) => error.to_string(),
    }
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
        ("match 1 { 9223372036854775808 => 1 }", 1, 11),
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
        ("match -1 { 1 => 10, -1 => 20, _ => 0 }", 20),
        ("match -2.5 { 2.5 => 10, -2.5 => 20, _ => 0 }", 20),
        ("match 1 { -1 => 10, _ => 20 }", 20),
        (
            "match -9223372036854775807 - 1 { -9223372036854775808 => 10, _ => 20 }",
            10,
        ),
        ("match [-1, 2] { [-1, x] => x, _ => 0 }", 2),
    ] {
        assert_eq!(eval(source), JSValue::Int(expected), "{source}");
    }
    assert_syntax_errors(&[
        ("match 1 { -9223372036854775809 => 1 }", "out of range"),
        ("match 1 { -x => 1 }", "number"),
    ]);
}

#[test]
fn a_path_names_a_builtin() {
    for (source, expected) in [
        ("Math::floor(2.5)", JSValue::Float(2.0)),
        ("Math::PI", JSValue::Float(std::f64::consts::PI)),
        ("Math :: E", JSValue::Float(std::f64::consts::E)),
        ("let up = Math::ceil; up(1.5)", JSValue::Float(2.0)),
    ] {
        assert_eq!(eval(source), expected, "{source}");
    }
}

#[test]
fn a_path_to_nothing_is_an_error() {
    assert_eq!(fault("Math::flor(1.5)"), "unknown path `Math::flor`");
    assert_eq!(fault("Nope::x"), "unknown path `Nope::x`");
    assert_eq!(fault("let m = Math; m"), "unknown name `Math`");
    assert_syntax_errors(&[
        ("Math::", "expected a name after `::`"),
        ("Math::5", "expected a name after `::`"),
        ("A::b::c", "a path has two names"),
        ("Math.floor(1.5)", "`Math::floor`"),
    ]);
}

#[test]
fn a_builtin_function_survives_a_snapshot() {
    let mut runtime = Runtime::new();
    runtime.grant("Ask").unwrap();
    runtime
        .eval_hosted("host effect Ask() -> i64; let fs = [Math::floor, Math::ceil]; perform Ask!(); perform Gc!(); fs[1](1.5)")
        .unwrap();
    let bytes = vuzol::snapshot::write_runtime(&runtime, &runtime.ready_queue);
    let mut restored = Runtime::from_snapshot(&bytes).unwrap();
    let RunOutcome::Pending(calls) = restored.run_resumed().unwrap() else {
        panic!("the restored run must ask again");
    };
    restored.resume_with(calls[0].id, HostValue::Unit).unwrap();
    let RunOutcome::Done(value) = restored.run_hosted_continue().unwrap() else {
        panic!("the restored run must finish");
    };
    assert_eq!(value, JSValue::Float(2.0));
}

fn assert_ints(cases: &[(&str, i64)]) {
    for (source, expected) in cases {
        assert_eq!(eval(source), JSValue::Int(*expected), "{source}");
    }
}

fn assert_true(sources: &[&str]) {
    for source in sources {
        assert_eq!(eval(source), JSValue::Bool(true), "{source}");
    }
}

#[test]
fn a_block_has_the_value_of_its_last_expression() {
    assert_ints(&[
        ("{ let x = 2; x + 1 }", 3),
        ("let y = { let x = 2; x * 10 }; y", 20),
        ("fn f(n: i64) -> i64 { let m = n + 1; m * 2 } f(4)", 10),
        ("let f = |n: i64| -> i64 { let m = n + 1; m * 2 }; f(4)", 10),
        (
            "fn sign(n: i64) -> i64 { if n > 0 { 1 } else if n < 0 { -1 } else { 0 } }
             sign(9) * 100 + sign(-5) * 10 + sign(0)",
            90,
        ),
    ]);
}

#[test]
fn a_block_without_a_last_expression_is_unit() {
    for source in [
        "",
        "{}",
        "1;",
        "{ 1; }",
        "let x = 1;",
        "if false { 1; }",
        "while false {}",
        "for x in [1] { x; }",
        "for i in 0..2 { i; }",
        "fn f() { 1; } f()",
        "fn f() {} f()",
        "fn f() {}",
        ";;",
    ] {
        assert_eq!(eval(source), JSValue::Unit, "{source}");
    }
}

#[test]
fn a_block_keeps_its_names_to_itself() {
    assert_ints(&[("let x = 1; { let x = 2; x; } x", 1)]);
    for source in [
        "{ let hidden = 1; } hidden",
        "if true { let hidden = 1; } hidden",
        "while true { let hidden = 1; break; } hidden",
        "for hidden in [1] {} hidden",
        "for hidden in 0..1 {} hidden",
        "handle { let hidden = 1; } with {} hidden",
    ] {
        assert_eq!(fault(source), "unknown name `hidden`", "{source}");
    }
}

#[test]
fn a_statement_that_ends_in_a_block_needs_no_semicolon() {
    assert_ints(&[
        ("if true { 1; } else { 2; } 3", 3),
        ("match 1 { _ => {} } -3", -3),
        ("{ 1; } (2)", 2),
        ("let mut n = 0; while n < 3 { n = n + 1; } [n][0]", 3),
        ("for x in [1] {} -7", -7),
        ("handle { 1; } with {} 7", 7),
        ("fn f() {} 4", 4),
        // A dot goes on with the expression, as in Rust.
        ("if true { [1, 2] } else { [3] }.len()", 2),
    ]);
}

#[test]
fn a_block_that_is_an_operand_goes_on_as_an_expression() {
    assert_ints(&[
        ("let x = if true { 1 } else { 2 } + 3; x", 4),
        ("1 + match 2 { n => n * 2 } * 3", 13),
        ("let x = { 5 } - 1; x", 4),
        ("(if true { 1 } else { 2 }) + 3", 4),
    ]);
}

#[test]
fn a_statement_that_is_not_a_block_needs_a_semicolon() {
    assert_syntax_errors(&[
        ("let x = 1 let y = 2;", "expected `;`, found `let`"),
        ("let x = 1", "expected `;`, found the end of the program"),
        ("1 2", "expected `;`, found `2`"),
        ("{ 1 2 }", "expected `;` or `}`, found `2`"),
        ("fn f() { return 1 return 2 }", "expected `;` or `}`, found `return`"),
    ]);
}

#[test]
fn a_name_before_the_block_of_a_head_is_not_a_struct_literal() {
    assert_ints(&[
        ("let yes = true; if yes { 1 } else { 2 }", 1),
        ("let no = false; if !no { 1 } else if no { 2 } else { 3 }", 1),
        ("let no = false; while no { 1; } 5", 5),
        ("let n = 2; match n { 2 => 1, _ => 0 }", 1),
        ("let xs = [4]; let mut sum = 0; for x in xs { sum = sum + x; } sum", 4),
        ("let n = 3; let mut sum = 0; for i in 0..n { sum = sum + i; } sum", 3),
        ("effect A() -> i64; let r = handler { A!(resume) -> resume(6) }; match handle { perform A!() } with r { n => n }", 6),
    ]);
}

#[test]
fn a_struct_literal_parses_outside_of_a_head_or_inside_brackets() {
    for (source, expected) in [
        ("Point { x: 1 }.x", 1),
        ("match (Shape::Dot { at: 2 }) { Shape::Dot { at } => at }", 2),
        ("let p = Point { x: 3 }; p.x", 3),
        ("if (Point { x: 1 }) == (Point { x: 1 }) { 4 } else { 0 }", 4),
        ("match [Point { x: 5 }] { [Point { x }] => x, _ => 0 }", 5),
        ("let f = |p: Point| p.x < 1; while f(Point { x: 1 }) { 1; } 6", 6),
        ("let mut n = 0; for x in { let p = Point { x: 7 }; [p] } { n = x.x; } n", 7),
    ] {
        let program = format!("struct Point {{ x: i64 }} enum Shape {{ Dot {{ at: i64 }} }} {source}");
        assert_eq!(eval(&program), JSValue::Int(expected), "{source}");
    }
    assert_syntax_errors(&[
        ("if Point { x: 1 } == 1 { 1 }", "expected"),
        ("match Point { x: 1 } { _ => 1 }", "expected"),
    ]);
}

#[test]
fn bars_around_nothing_are_a_closure_and_two_operands_an_or() {
    assert_ints(&[
        ("let f = || 5; f()", 5),
        ("[|| 1, || 2][1]()", 2),
        ("fn call(f: fn() -> i64) -> i64 { f() } call(|| 3)", 3),
        ("let f = |a||b| a * 10 + b; f(4)(5)", 45),
        ("let f = |a| |b| a * 10 + b; f(4)(5)", 45),
        ("let f = |a, b,| a * 10 + b; f(4, 5)", 45),
        ("(|x| x * 2)(21)", 42),
        ("let f = || -> i64 { 8 }; f()", 8),
        ("let f = |x: i64, y| -> i64 { x - y }; f(8, 1)", 7),
    ]);
    assert_true(&[
        "true || false",
        "let f = || false || true; f()",
        "let f = |x| x || true; f(false)",
        "false || (|| true)()",
    ]);
    assert_syntax_errors(&[("|x| -> i64 x", "expected `{`, found `x`")]);
}

#[test]
fn a_closing_angle_bracket_can_touch_the_next_token() {
    assert_ints(&[
        ("let x: Vec<Vec<i64>> = [[1]]; x[0][0]", 1),
        ("let x: Vec<Vec<i64>>= [[2]]; x[0][0]", 2),
        ("let x: Vec<i64>= [3]; x[0]", 3),
        ("let x: Vec<Vec<Vec<i64>>>= [[[4]]]; x[0][0][0]", 4),
        ("fn f(x: Map<str, Vec<Option<i64>>>) -> i64 { 5 } f(Map::new())", 5),
        ("fn f<T,>(x: Vec<T,>) -> T { x[0] } f([6])", 6),
    ]);
}

#[test]
fn an_angle_bracket_in_an_expression_compares() {
    assert_true(&[
        "let a = 1; let b = 2; a < b",
        "let a = 1; let b = 2; let both = |x, y| x && y; both(a < b, b > (a))",
        "let a = 1; let b = 2; [a < b, b > a][1]",
        "let a = 1; a as f64 < 2.0",
        "1 as i64 <= 1",
        "3 > 2 == true",
    ]);
}

#[test]
fn a_brace_without_a_name_opens_a_block() {
    assert_ints(&[
        ("let a = 4; { a }", 4),
        ("let f = |x| { x }; f(6)", 6),
        ("match 1 { _ => { 7 } }", 7),
        ("if true { { 8 } } else { { 9 } }", 8),
    ]);
    assert_true(&[
        "let empty = {}; empty == ()",
        "let text = { \"text\" }; text == \"text\"",
        "(|| {})() == ()",
    ]);
}

#[test]
fn a_brace_without_a_name_is_no_struct() {
    let literal = "a struct literal is written `Point { x: 1 }`";
    let pattern = "a struct pattern is written `Point { x }`";
    assert_syntax_errors(&[
        ("{ a: 1 }", literal),
        ("let o = { a: 1 };", literal),
        ("let o = { \"a\": 1 };", literal),
        ("let f = |x| { a: x };", literal),
        ("match 1 { {a} => a, _ => 1 }", pattern),
        ("match 1 { [{a: 1}] => 1, _ => 1 }", pattern),
    ]);
}

#[test]
fn a_range_counts_up_to_its_end() {
    let sum = |head: &str| format!("let n = 3; let mut s = 0; for i in {head} {{ s = s * 10 + i; }} s");
    for (head, expected) in [
        ("1..5", 1234),
        ("0..n", 12),
        ("n..n + 3", 345),
        ("5..1", 0),
        ("n..n", 0),
        ("{ 1 }..{ 3 }", 12),
        ("-1..2", -99),
    ] {
        assert_eq!(eval(&sum(head)), JSValue::Int(expected), "{head}");
    }
    assert_ints(&[(
        "let mut last = 0; for i in 9223372036854775806..9223372036854775807 { last = i; } last",
        i64::MAX - 1,
    )]);
}

#[test]
fn a_range_is_not_a_value() {
    assert_syntax_errors(&[
        ("let r = 1..5;", "only in the head of a `for`"),
        ("(1..5)", "only in the head of a `for`"),
        ("for i in (1..5) {}", "only in the head of a `for`"),
        ("for i in 0..=5 {}", "`..=`"),
        ("for i in 0.. {}", "expected `{`, found the end of the program"),
    ]);
}

#[test]
fn a_range_counts_over_i64_only() {
    assert_eq!(
        fault("for i in 0..2.0 {}"),
        "a range counts over i64, got f64"
    );
    assert_eq!(
        fault("for i in \"a\"..2 {}"),
        "a range counts over i64, got string"
    );
}

#[test]
fn a_for_loop_walks_an_array() {
    assert_ints(&[
        ("let mut s = 0; for x in [1, 2, 3] { s = s * 10 + x; } s", 123),
        ("let mut n = 0; for _ in [5, 5] { n = n + 1; } n", 2),
        // The loop visits the elements the array had when it started.
        (
            "let xs = [1, 2]; for x in xs { xs.push(x); } xs.len()",
            4,
        ),
        // Every turn binds a new variable, so a closure keeps its own.
        (
            "let fs = []; for x in [1, 2, 3] { fs.push(|| x); }
             fs[0]() * 100 + fs[1]() * 10 + fs[2]()",
            123,
        ),
        (
            "let fs = []; for i in 1..4 { fs.push(|| i); }
             fs[0]() * 100 + fs[1]() * 10 + fs[2]()",
            123,
        ),
    ]);
    assert_eq!(fault("for x in 5 {}"), "`for` walks an array, got i64");
    assert_eq!(
        fault("for x in Map::new() {}"),
        "`for` walks an array, got map"
    );
}

#[test]
fn a_cast_binds_looser_than_a_sign_and_tighter_than_arithmetic() {
    for (source, expected) in [
        ("-1 as f64", -1.0),
        ("-1 as f64 * 0.5", -0.5),
        ("0.5 + 1 as f64", 1.5),
        ("-9223372036854775808 as f64", -9_223_372_036_854_775_808.0),
        ("-2.5 as i64 as f64", -2.0),
    ] {
        assert_eq!(eval(source), JSValue::Float(expected), "{source}");
    }
}

#[test]
fn operators_bind_as_in_rust() {
    assert_ints(&[
        ("1 + 2 * 3 - 8 / 4", 5),
        ("10 - 3 - 2", 5),
        ("7 % 4 * 2", 6),
        ("- 2 * - 3", 6),
        ("-[1, 2][1]", -2),
        ("let mut a = (); let mut b = 0; a = b = 3; b", 3),
    ]);
    assert_true(&[
        "1 + 1 == 2 && 3 < 4",
        "false && false || true",
        "true || false && false",
        "!false == true",
        "struct Flag { up: bool } !Flag { up: false }.up",
    ]);
}

#[test]
fn only_a_place_can_be_assigned() {
    assert_syntax_errors(&[
        ("1 = 2;", "cannot assign to this expression"),
        ("f() = 2;", "cannot assign to this expression"),
        ("Math::PI = 3.0;", "cannot assign to this expression"),
    ]);
    let error = syntax_error("let a = 1; a + 1 = 2;");
    assert_eq!((error.line, error.column), (1, 12), "{error:?}");
}

#[test]
fn every_list_takes_a_trailing_comma() {
    assert_ints(&[
        ("fn f(a: i64, b: i64,) -> i64 { a - b } f(3, 1,)", 2),
        ("[1, 2,].len()", 2),
        ("match [1, 2] { [a, b,] => a + b, _ => 0, }", 3),
        (
            "struct P { a: i64 } match (P { a: 1, }) { P { a, } => a, }",
            1,
        ),
        ("effect A(x: i64, y: i64) -> i64; handle { perform A!(1, 2,) } with { A!(x, y, resume,) -> resume(x + y), }", 3),
    ]);
}

#[test]
fn an_arm_or_clause_that_is_not_a_block_ends_with_a_comma() {
    assert_ints(&[
        ("match 2 { 1 => { 10 } 2 => { 20 } _ => 30 }", 20),
        ("match 2 { 1 => if true { 1 } else { 2 } 2 => 20, _ => 30 }", 20),
        (
            "effect A() -> i64; effect B() -> i64; handle { perform A!() + perform B!() } with { A!(k) -> { k(1) } B!(k) -> k(2) }",
            3,
        ),
    ]);
    assert_syntax_errors(&[
        ("match 1 { 1 => 10 2 => 20 }", "expected `,` or `}`, found `2`"),
        (
            "effect A() -> i64; effect B() -> i64; handle { 1 } with { A!(k) -> k(1) B!(k) -> k(2) }",
            "expected `,` or `}`, found `B`",
        ),
    ]);
}

#[test]
fn a_handler_has_at_most_one_return_clause() {
    assert_ints(&[("handle { 20 } with { return(v) -> v + 1, }", 21)]);
    assert_syntax_errors(&[(
        "handle { 1 } with { return(a) -> a, return(b) -> b }",
        "a second `return` clause",
    )]);
}

#[test]
fn a_word_from_javascript_names_its_replacement() {
    assert_syntax_errors(&[
        ("function f() {}", "`fn name(x) { .. }`"),
        ("let f = function (x) { x };", "`|x| x + 1`"),
        ("const x = 1;", "`let`"),
        ("var x = 1;", "`let`"),
        ("do { 1 }", "a block is an expression"),
        ("throw 1;", "perform an effect"),
        ("try { 1 }", "`handle { .. } with { .. }`"),
        ("x => x + 1", "`|x| x + 1`"),
        ("(x) => x + 1", "`|x| x + 1`"),
        ("() => 1", "`|x| x + 1`"),
        ("let f = (a, b) => a;", "`|x| x + 1`"),
        ("true ? 1 : 2", "`if a { b } else { c }`"),
        ("let mut x = 1; x++;", "`x = x + 1`"),
        ("let mut x = 1; ++x;", "`x = x + 1`"),
        ("let mut x = 1; x--;", "`x = x - 1`"),
        ("let mut x = 1; --x;", "`x = x - 1`"),
        ("2.0 ** 3.0", "`Math::pow`"),
        ("for (let i = 0; i < 3; i = i + 1) {}", "`for i in a..b`"),
        ("fn (x) { x }", "`|x| x + 1`"),
        ("let f = fn(x) { x };", "`|x| x + 1`"),
        ("if (true) 1", "expected `{`, found `1`"),
        ("while (true) 1;", "expected `{`, found `1`"),
    ]);
}

#[test]
fn a_construct_that_is_not_built_yet_says_so() {
    assert_syntax_errors(&[
        ("let (a, b) = (1, 2);", "`let` binds one name"),
        ("(1, 2).0", "`match`"),
        ("effect Ask<T>() -> T;", "an effect has no type parameters"),
    ]);
}

#[test]
fn effect_declarations_change_nothing_at_run_time() {
    assert_ints(&[
        (
            "effect Read() -> i64;
             effect Fail(msg: str) -> !;
             handle { perform Read!() } with { Read!(resume) -> resume(4) }",
            4,
        ),
        ("host effect Ask(question: str, n: i64) -> str; 5", 5),
        ("effect Log(text: str); 6", 6),
        // `host` is a word only before `effect`.
        ("let host = 7; host", 7),
    ]);
    assert_eq!(eval("effect Read() -> i64;"), JSValue::Unit);
}

#[test]
fn a_program_with_a_wrong_declaration_does_not_run() {
    let mut runtime = Runtime::new();
    runtime.eval("let kept = 1;").unwrap();
    for (source, message, line, column) in [
        ("struct P { x: i64, x: i64 } kept", "the field `x` is already declared", 1, 20),
        ("let a = 2;\n enum Vec { A, B(i64) }", "`Vec` is a built-in name", 2, 7),
    ] {
        let error = syntax_error(source);
        assert_eq!(error.message, message);
        assert_eq!((error.line, error.column), (line, column), "{source}");
        assert!(runtime.eval(source).is_err());
    }
    assert_eq!(runtime.eval("kept").unwrap(), JSValue::Int(1));
    assert_eq!(
        runtime.eval("a").unwrap_err().to_string(),
        "unknown name `a`",
        "a program that is refused must not run in part"
    );
}

#[test]
fn a_declaration_belongs_at_the_top_level() {
    assert_syntax_errors(&[
        ("{ struct P { x: i64 } }", "only at the top level"),
        ("fn f() { enum E { A } }", "only at the top level"),
        ("if true { effect Read() -> i64; }", "only at the top level"),
        ("|| { host effect Read() -> i64; }", "only at the top level"),
    ]);
}
