//! Methods on arrays and strings, the value of an assignment, and which values
//! `==` compares.

use vuzol::{HostValue, JSValue, RunOutcome, Runtime};

fn eval(source: &str) -> JSValue {
    Runtime::new()
        .eval(source)
        .unwrap_or_else(|error| panic!("{source}: {error}"))
}

fn assert_values(cases: &[(&str, JSValue)]) {
    for (source, expected) in cases {
        assert_eq!(eval(source), *expected, "{source}");
    }
}

fn assert_faults(cases: &[(&str, &str)]) {
    for (source, expected) in cases {
        match Runtime::new().eval(source) {
            Ok(value) => panic!("{source}: expected a fault, got {value:?}"),
            Err(error) => assert_eq!(error.to_string(), *expected, "{source}"),
        }
    }
}

#[test]
fn push_appends_one_element_and_len_counts() {
    assert_values(&[
        ("[].len()", JSValue::Int(0)),
        (
            "let xs = []; xs.push(1); xs.push(2); xs.len()",
            JSValue::Int(2),
        ),
        ("let xs = [1]; xs.push(5); xs[1]", JSValue::Int(5)),
        ("[1].push(2)", JSValue::Unit),
        (
            "let xs = [[1]]; xs[0].push(2); xs[0].len()",
            JSValue::Int(2),
        ),
        // The array is evaluated first and is the one that grows.
        (
            "let mut xs = [1]; let old = xs; xs.push({ xs = [7]; 2 }); old.len() * 10 + xs.len()",
            JSValue::Int(21),
        ),
        ("let xs = [0]; xs.push(xs.len()); xs[1]", JSValue::Int(1)),
    ]);
}

#[test]
fn len_of_a_string_counts_characters() {
    assert_values(&[
        ("\"\".len()", JSValue::Int(0)),
        ("\"abc\".len()", JSValue::Int(3)),
        ("\"h\u{e9}llo\".len()", JSValue::Int(5)),
        ("(\"a\" + \"b\").len()", JSValue::Int(2)),
    ]);
}

#[test]
fn a_method_call_faults_on_a_wrong_name_or_argument_count() {
    assert_faults(&[
        ("[1].pop()", "array has no method `pop`"),
        ("[1].length()", "array has no method `length`"),
        ("\"a\".push(\"b\")", "string has no method `push`"),
        ("let n = 5; n.len()", "i64 has no method `len`"),
        ("(1, 2).len()", "tuple has no method `len`"),
        ("[1].push()", "`push` takes 1 argument, got 0"),
        ("[1].push(1, 2)", "`push` takes 1 argument, got 2"),
        ("[1].len(1)", "`len` takes 0 arguments, got 1"),
    ]);
}

#[test]
fn a_method_is_not_a_property() {
    assert_faults(&[
        ("[1].length", "array has no property `length`"),
        ("\"abc\".length", "string has no property `length`"),
        ("[1].len", "array has no property `len`"),
        ("[1].push", "array has no property `push`"),
    ]);
}

#[test]
fn calling_a_property_of_an_object_calls_the_function_in_it() {
    assert_values(&[
        ("let o = { push: |x| x + 1 }; o.push(1)", JSValue::Int(2)),
        ("let o = { len: || 9 }; o.len()", JSValue::Int(9)),
        ("let o = { f: |a, b| a - b }; o.f(5, 3)", JSValue::Int(2)),
    ]);
    assert_faults(&[
        ("let o = { a: 1 }; o.f(1)", "object has no property `f`"),
        ("let o = { a: 1 }; o.a(1)", "TypeError: not a function"),
    ]);
}

#[test]
fn an_index_write_replaces_and_never_appends() {
    assert_values(&[("let a = [1, 2]; a[1] = 9; a[1]", JSValue::Int(9))]);
    assert_faults(&[
        (
            "let a = [1, 2]; a[2] = 3;",
            "index 2 is out of range for an array of length 2",
        ),
        (
            "let a = []; a[0] = 3;",
            "index 0 is out of range for an array of length 0",
        ),
    ]);
}

#[test]
fn an_assignment_has_the_value_unit() {
    assert_values(&[
        ("let mut x = 1; x = 2", JSValue::Unit),
        ("let mut x = 1; (x = 2) == ()", JSValue::Bool(true)),
        ("let xs = [1]; xs[0] = 2", JSValue::Unit),
        ("let o = { a: 1 }; o.a = 2", JSValue::Unit),
        ("let o = { a: 1 }; o[\"b\"] = 2", JSValue::Unit),
        ("let mut x = 1; let set = |v| x = v; set(5)", JSValue::Unit),
    ]);
}

#[test]
fn equality_compares_primitives_and_tuples_of_them() {
    assert_values(&[
        (
            "(1, (\"a\", 2.0), ()) == (1, (\"a\", 2.0), ())",
            JSValue::Bool(true),
        ),
        ("(1, true) != (1, false)", JSValue::Bool(true)),
    ]);
    assert_faults(&[
        ("[1] == [1]", "cannot compare array with array"),
        ("let a = [1]; a != a", "cannot compare array with array"),
        (
            "let f = || 1; f == f",
            "cannot compare function with function",
        ),
        (
            "Math::floor == Math::floor",
            "cannot compare function with function",
        ),
        (
            "let h = handler { A!(k) -> k(1) }; h == h",
            "cannot compare handler with handler",
        ),
        ("{ a: 1 } == { a: 1 }", "cannot compare object with object"),
        // The first elements differ, and the arrays are still looked at.
        ("(1, [1]) == (2, [1])", "cannot compare array with array"),
    ]);
}

#[test]
fn a_snapshot_keeps_a_method_call_that_waits_for_its_argument() {
    let mut runtime = Runtime::new();
    runtime.grant("Ask").unwrap();
    let outcome = runtime
        .eval_hosted("let xs = [1]; xs.push(perform Ask!()); xs[1] * 10 + xs.len()")
        .unwrap();
    let RunOutcome::Pending(calls) = outcome else {
        panic!("expected a pending host call, got {outcome:?}");
    };

    let bytes = vuzol::snapshot::write_runtime(&runtime, &runtime.ready_queue);
    let mut restored = Runtime::from_snapshot(&bytes).unwrap();
    restored
        .resume_with(calls[0].id, HostValue::Int(4))
        .unwrap();
    let outcome = restored.run_hosted_continue().unwrap();
    assert!(
        matches!(outcome, RunOutcome::Done(JSValue::Int(42))),
        "{outcome:?}"
    );
}

#[test]
fn a_collection_keeps_the_receiver_of_a_waiting_method_call() {
    assert_values(&[(
        "let mut xs = [1, 2];
         xs.push({ xs = []; perform Gc!(); for i in 0..50 { || i; } 3 });
         xs.len()",
        JSValue::Int(0),
    )]);
}
