//! `return`, `break` and `continue` are expressions. Each can sit inside a
//! call, literal or operator that is only partly evaluated, and must drop
//! exactly the frames between itself and its target.

use vuzol::{HostValue, JSError, JSValue, RunOutcome, Runtime};

fn eval(source: &str) -> JSValue {
    Runtime::new()
        .eval(source)
        .unwrap_or_else(|error| panic!("{source}: {error}"))
}

fn assert_ints(cases: &[(&str, i64)]) {
    for (source, expected) in cases {
        assert_eq!(eval(source), JSValue::Int(*expected), "{source}");
    }
}

const SUM: &str = "fn sum(a: i64, b: i64, c: i64) -> i64 { a + b + c }";

#[test]
fn return_leaves_a_half_evaluated_expression() {
    for body in [
        "sum(1, return 5, 3)",
        "sum(return 5, 2, 3)",
        "(return 5)(1)",
        "[1, 2, return 5]; 0",
        "(1, return 5); 0",
        "Pair { a: 1, b: return 5 }; 0",
        "1 + return 5",
        "-return 5",
        "true && return 5; 0",
        "[1][return 5]",
        "let x = return 5; 0",
        "let xs = [0]; xs[return 5] = 1; 0",
        "let xs = [0]; xs[0] = return 5; 0",
        "if return 5 { 1 } else { 2 }",
        "match return 5 { _ => 1 }",
        "match 1 { _ if return 5 => 1, _ => 2 }",
        "match 1 { n => sum(n, 2, return 5) }",
        "while return 5 { 1; } 0",
        "while true { sum(1, 2, return 5); } 0",
        "for x in return 5 { 1; } 0",
        "for i in 0..{ return 5 } { 1; } 0",
        "for x in [1, 2] { [x, return 5]; } 0",
        "for i in 0..9 { [i, return 5]; } 0",
        "return return 5",
        "{ { 1 + { return 5; 2 } } }",
        "handle { sum(1, return 5, 3); 0 } with { return(v) -> 9 }",
    ] {
        let source = format!(
            "struct Pair {{ a: i64, b: i64 }} {SUM} fn f() -> i64 {{ {body} }} f() * 10 + 1"
        );
        assert_eq!(eval(&source), JSValue::Int(51), "{body}");
    }
    assert_ints(&[(
        "effect Never(a: i64, b: i64) -> i64;
         fn f() -> i64 / {Never} { perform Never!(1, return 5) }
         handle { f() * 10 + 1 } with { Never!(_, _, _) -> 0 }",
        51,
    )]);
}

#[test]
fn return_leaves_only_the_function_it_is_written_in() {
    assert_ints(&[
        (
            "fn f() -> i64 { let g = || { return 1; }; g(); 2 } f()",
            2,
        ),
        ("fn f() -> i64 { let g = |x| x + { return 10 }; g(1) + 2 } f()", 12),
    ]);
    assert_eq!(eval("fn f() { return; } f()"), JSValue::Unit);
    assert_eq!(eval("fn f() { [return]; } f()"), JSValue::Unit);
}

#[test]
fn break_leaves_a_half_evaluated_expression() {
    assert_ints(&[
        (
            "fn sum(a: i64, b: i64, c: i64) -> i64 { a + b + c }
             let mut n = 0;
             while true { n = n + 1; sum(1, if n == 3 { break } else { 2 }, 3); }
             n",
            3,
        ),
        (
            "let mut n = 0; while true { [n, { n = n + 1; 0 }, break]; } n",
            1,
        ),
        (
            "let mut n = 0; for x in [1, 2, 3] { [x, if x == 2 { break } else { 0 }]; n = n + x; } n",
            1,
        ),
        (
            "let mut n = 0; for i in 0..9 { (i, if i == 4 { break } else { 0 }); n = n + i; } n",
            6,
        ),
        // The literal around the loop is itself half evaluated and goes on.
        (
            "let xs = [1, { while true { [9, break]; } 2 }, 3]; xs[0] * 100 + xs[1] * 10 + xs[2]",
            123,
        ),
    ]);
}

#[test]
fn continue_leaves_a_half_evaluated_expression() {
    assert_ints(&[
        (
            "let mut n = 0; let mut s = 0;
             while n < 5 { n = n + 1; s = s + if n % 2 == 0 { continue } else { n }; }
             s",
            9,
        ),
        (
            "let mut s = 0;
             for x in [1, 2, 3, 4] { s = s + [x, if x % 2 == 0 { continue } else { x }][1]; }
             s",
            4,
        ),
        (
            "let mut s = 0; for i in 0..6 { s = s + (if i % 2 == 0 { continue } else { i }); } s",
            9,
        ),
    ]);
}

#[test]
fn break_and_continue_act_on_the_innermost_loop() {
    assert_ints(&[
        (
            "let mut n = 0;
             for i in 0..3 { for j in 0..10 { if j == 2 { break; } n = n + 1; } n = n + 100; }
             n",
            306,
        ),
        (
            "let mut n = 0;
             for x in [1, 2] { let mut j = 0; while j < 3 { j = j + 1; if j == 2 { continue; } n = n + x; } }
             n",
            6,
        ),
        // The head of a `for` still belongs to the loop around it.
        (
            "let mut n = 0; while true { n = n + 1; for x in { break } { 1; } } n",
            1,
        ),
    ]);
}

#[test]
fn a_loop_word_outside_of_a_loop_is_a_syntax_error() {
    for (source, message) in [
        ("break;", "`break` outside of a loop"),
        ("continue;", "`continue` outside of a loop"),
        ("fn f() { [1, break] }", "`break` outside of a loop"),
        ("while true { fn f() { break } }", "`break` outside of a loop"),
        ("while true { let f = || break; }", "`break` outside of a loop"),
        ("while true { let f = || { continue; }; }", "`continue` outside of a loop"),
        ("while break {}", "`break` outside of a loop"),
        (
            "effect A() -> i64; while true { let h = handler { A!(resume) -> break }; }",
            "`break` outside of a loop",
        ),
    ] {
        match Runtime::new().eval(source) {
            Err(JSError::SyntaxError(error)) => assert_eq!(error.message, message, "{source}"),
            other => panic!("{source}: expected a syntax error, got {other:?}"),
        }
    }
}

#[test]
fn a_resumed_break_whose_loop_has_ended_is_a_fault() {
    let error = Runtime::new()
        .eval(
            "effect Save() -> ();
             struct Saved<T> { mut resume: T }
             let saved = Saved { resume: 0 };
             fn call(f) { f(()) }
             while true {
                 handle { perform Save!(); break } with { Save!(resume) -> { saved.resume = resume; } }
                 break;
             }
             call(saved.resume)",
        )
        .unwrap_err();
    assert_eq!(error.to_string(), "`break` ran after its loop had ended");
}

#[test]
fn a_loop_captured_by_a_handler_can_be_resumed_twice() {
    for head in ["i in 0..2", "x in [5, 6]"] {
        let source = format!(
            "effect Pick() -> ();
             let mut picks = 0; let mut ends = 0;
             handle {{ for {head} {{ perform Pick!(); }} ends = ends + 1; }} with {{
                 Pick!(resume) -> {{ picks = picks + 1; resume(()); resume(()); }}
             }};
             picks * 10 + ends"
        );
        assert_eq!(eval(&source), JSValue::Int(34), "{head}");
    }
}

#[test]
fn an_array_reached_only_from_its_loop_survives_a_collection() {
    assert_eq!(
        eval(
            "let mut s = \"\";
             for x in [\"a\" + \"b\", \"c\" + \"d\"] { perform Gc!(); s = s + x; }
             s == \"abcd\""
        ),
        JSValue::Bool(true)
    );
}

#[test]
fn a_loop_goes_on_after_a_snapshot() {
    for source in [
        "host effect Ask() -> i64; let mut s = 0; for x in [1, 2, 3] { s = s * 10 + x + perform Ask!(); } s",
        "host effect Ask() -> i64; let mut s = 0; for i in { 0 + 1 }..{ 2 + 2 } { s = s * 10 + i + perform Ask!(); } s",
        "host effect Ask() -> i64; let mut s = 0; let mut n = 0; while n < 3 { n = n + 1; s = s * 10 + n + perform Ask!(); } s",
        "host effect Ask() -> i64; let mut s = 0; for i in 1..{ perform Ask!() + 4 } { s = s * 10 + i; } s",
        "host effect Ask() -> i64; let mut s = 0; for i in { perform Ask!() + 1 }..4 { s = s * 10 + i; } s",
        "host effect Ask() -> i64; let mut s = 0; for x in { perform Ask!(); [1, 2, 3] } { s = s * 10 + x; } s",
        "host effect Ask() -> i64; fn f() -> i64 / {Ask} { [1, return 123 + perform Ask!()]; 0 } f()",
    ] {
        let mut runtime = Runtime::new();
        runtime.grant("Ask").unwrap();
        let mut outcome = runtime.eval_hosted(source).unwrap();
        while let RunOutcome::Pending(_) = outcome {
            let bytes = vuzol::snapshot::write_runtime(&runtime, &runtime.ready_queue);
            runtime = Runtime::from_snapshot(&bytes).unwrap();
            let RunOutcome::Pending(calls) = runtime.run_resumed().unwrap() else {
                panic!("{source}: the restored run must ask again");
            };
            runtime.resume_with(calls[0].id, HostValue::Int(0)).unwrap();
            outcome = runtime.run_hosted_continue().unwrap();
        }
        let RunOutcome::Done(value) = outcome else {
            panic!("{source}: got {outcome:?}");
        };
        assert_eq!(value, JSValue::Int(123), "{source}");
    }
}

#[test]
fn leaving_a_handled_block_takes_its_handler_away() {
    for source in [
        "effect A() -> i64; fn f() -> i64 { handle { return 1; } with { A!(k) -> k(2) } } f(); perform A!()",
        "effect A() -> i64; while true { handle { break; } with { A!(k) -> k(2) } } perform A!()",
        "effect A() -> i64; for i in 0..3 { handle { continue; } with { A!(k) -> k(2) } } perform A!()",
    ] {
        let error = Runtime::new().eval(source).unwrap_err().to_string();
        assert_eq!(error, "effect 'A' is not handled and not granted", "{source}");
    }
    // The `return` clause belongs to a block that ran to its end.
    assert_ints(&[(
        "fn f() -> i64 { handle { return 1; } with { return(x) -> 50 } } f()",
        1,
    )]);
}

#[test]
fn return_ends_a_forked_function() {
    let join = |function: &str| {
        format!("effect A() -> i64; match perform Join!(perform Fork!({function})) {{ Result::Ok(v) => v, Result::Err(_) => -1 }}")
    };
    for function in [
        "|| { if true { return 7; } 8 }",
        "|| { [1, return 7]; 8 }",
        "|| handle { return 7; } with { A!(k) -> k(1) }",
        "{ fn work() -> i64 { return 7; } work }",
    ] {
        assert_ints(&[(&join(function), 7)]);
    }
}
