//! Tuples: literals, patterns, equality, and how they cross garbage
//! collection, snapshots, replay logs and the host boundary.

use vuzol::{HostValue, JSValue, RunOutcome, Runtime};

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

fn assert_true(sources: &[&str]) {
    for source in sources {
        assert_eq!(eval(source), JSValue::Bool(true), "{source}");
    }
}

fn asking() -> Runtime {
    let mut runtime = Runtime::new();
    runtime.grant("Ask").unwrap();
    runtime
}

fn pending_args(outcome: &RunOutcome) -> &[HostValue] {
    let RunOutcome::Pending(calls) = outcome else {
        panic!("expected a pending host call, got {outcome:?}");
    };
    &calls[0].args
}

fn answer(runtime: &mut Runtime, outcome: RunOutcome, value: HostValue) -> RunOutcome {
    let RunOutcome::Pending(calls) = outcome else {
        panic!("expected a pending host call, got {outcome:?}");
    };
    runtime.resume_with(calls[0].id, value).unwrap();
    runtime.run_hosted_continue().unwrap()
}

fn restored(runtime: &Runtime) -> Runtime {
    let bytes = vuzol::snapshot::write_runtime(runtime, &runtime.ready_queue);
    Runtime::from_snapshot(&bytes).unwrap()
}

fn pair() -> HostValue {
    HostValue::Tuple(vec![HostValue::Int(1), HostValue::Str("one".to_string())])
}

#[test]
fn a_comma_makes_a_tuple_and_parentheses_alone_do_not() {
    assert_true(&[
        "(1) == 1",
        "((1)) == 1",
        "(1,) == (1,)",
        "(1, 2) == (1, 2)",
        "(1, 2,) == (1, 2)",
        "(1 + 1, \"a\" + \"b\") == (2, \"ab\")",
        "((1, 2), 3) == ((1, 2), 3)",
    ]);
    assert_eq!(fault("(1,) == 1"), "cannot compare tuple with i64");
    assert_eq!(fault("(1, 2) == [1, 2]"), "cannot compare tuple with array");
    assert_eq!(fault("(1,) == ()"), "cannot compare tuple with unit");
}

#[test]
fn tuples_compare_element_by_element() {
    assert_true(&[
        "(1, 2) != (1, 3)",
        "((1, 2), 3) != ((1, 4), 3)",
    ]);
    // A mismatch is a mistake in the program even when another element
    // already decides the answer.
    assert_eq!(fault("(1, 2) == (9, 2.0)"), "cannot compare i64 with f64");
    assert_eq!(
        fault("(1, 2) == (1, 2, 3)"),
        "cannot compare a tuple of 2 with a tuple of 3"
    );
}

#[test]
fn comparing_deeply_nested_tuples_does_not_overflow_the_stack() {
    assert_true(&["let mut a = (0, 0); let mut b = (0, 0); let mut i = 0;
         while i < 20000 { a = (a, i); b = (b, i); i = i + 1; }
         a == b"]);
}

#[test]
fn a_tuple_pattern_matches_by_length_and_elements() {
    for (source, expected) in [
        ("match (1, 2) { (1, x) => x, _ => 0 }", 2),
        ("match (1, 2) { (2, x) => x, _ => 0 }", 0),
        ("match (1, 2) { (a, b, c) => 1, (a, b) => a + b }", 3),
        ("match (7,) { (x,) => x }", 7),
        ("match 7 { (x) => x }", 7),
        ("match ((1, 2), [3, 4]) { ((a, _), [_, d]) => a + d }", 5),
        ("match [1, 2] { (a, b) => 1, [a, b] => 2 }", 2),
        ("match (1, 2) { () => 1, _ => 2 }", 2),
        (
            "struct P { at: (i64, i64) } match (P { at: (3, 4) }) { P { at: (x, y) } => x * y }",
            12,
        ),
        ("match (-1, 2) { (-1, y) => y }", 2),
    ] {
        assert_eq!(eval(source), JSValue::Int(expected), "{source}");
    }
    assert_eq!(
        fault("match (1, 2) { (a,) => a }"),
        "no match arm matched tuple"
    );
}

#[test]
fn a_tuple_has_no_fields_and_no_index() {
    assert_eq!(fault("(1, 2)[0]"), "cannot index tuple");
    assert_eq!(fault("(1, 2).length"), "tuple has no field `length`");
}

#[test]
fn a_tuple_and_a_half_built_tuple_survive_collection() {
    assert_true(&[
        "let t = (\"a\" + \"b\", [\"c\" + \"d\"]); perform Gc!();
         match t { (s, xs) => s + xs[0] == \"abcd\" }",
        "let t = (\"a\" + \"b\", perform Gc!(), \"c\" + \"d\");
         t == (\"ab\", (), \"cd\")",
    ]);
}

#[test]
fn a_kept_tuple_costs_one_object_and_its_elements() {
    let live_after = |source: &str| {
        let mut runtime = Runtime::new();
        runtime.eval(source).unwrap();
        runtime.eval("perform Gc!()").unwrap();
        runtime.interpreter.heap.live_at_gc
    };
    assert_eq!(
        live_after("let keep = (1, 2, 3);") - live_after("let keep = 0;"),
        vuzol::heap::OBJECT_BASE + 3 * vuzol::heap::PER_ENTRY
    );
}

#[test]
fn resuming_twice_builds_two_tuples() {
    assert_true(&["effect Pick() -> i64;
             let r = handle { (1, perform Pick!(), 3) } with {
             Pick!(resume) -> [resume(10), resume(20)]
         };
         r[0] == (1, 10, 3) && r[1] == (1, 20, 3)"]);
}

#[test]
fn a_tuple_and_a_half_built_tuple_survive_a_snapshot() {
    let mut runtime = asking();
    runtime
        .eval_hosted("host effect Ask() -> i64; let t = (1, \"one\"); (t, perform Ask!(), \"end\")")
        .unwrap();
    let mut runtime = restored(&runtime);
    let outcome = runtime.run_resumed().unwrap();
    let RunOutcome::Done(value) = answer(&mut runtime, outcome, HostValue::Int(2)) else {
        panic!("the restored run must finish");
    };
    assert_eq!(
        vuzol::host::to_host_value(&runtime.interpreter, value).unwrap(),
        HostValue::Tuple(vec![
            pair(),
            HostValue::Int(2),
            HostValue::Str("end".to_string())
        ])
    );
}

#[test]
fn a_tuple_crosses_the_host_boundary_both_ways() {
    let mut runtime = asking();
    let outcome = runtime
        .eval_hosted("host effect Ask(pair: (i64, str)) -> (i64, str); let back = perform Ask!((1, \"one\")); back == (1, \"one\")")
        .unwrap();
    assert_eq!(pending_args(&outcome), [pair()]);
    let RunOutcome::Done(value) = answer(&mut runtime, outcome, pair()) else {
        panic!("the run must finish");
    };
    assert_eq!(value, JSValue::Bool(true));
}

#[test]
fn an_empty_host_tuple_is_the_unit_value() {
    let mut runtime = asking();
    let outcome = runtime.eval_hosted("host effect Ask() -> (); perform Ask!() == ()").unwrap();
    let RunOutcome::Done(value) = answer(&mut runtime, outcome, HostValue::Tuple(vec![])) else {
        panic!("the run must finish");
    };
    assert_eq!(value, JSValue::Bool(true));
}

#[test]
fn a_function_inside_a_tuple_cannot_cross_the_host_boundary() {
    let error = asking()
        .eval_hosted("host effect Ask(pair: (i64, i64)) -> i64; perform Ask!((1, Math::floor))")
        .unwrap_err();
    assert!(error.to_string().contains("cannot convert code"), "{error}");
}

#[test]
fn tuples_survive_record_and_replay() {
    let log = std::env::temp_dir().join(format!("vuzol_tuples_{}.vlog", std::process::id()));
    let log = log.to_str().unwrap();
    let mut runtime = asking();
    runtime.record_to(log).unwrap();
    let outcome = runtime
        .eval_hosted("host effect Ask(pair: (i64, str)) -> (i64, str); let t = perform Ask!((1, \"one\")); perform Ask!(t); t")
        .unwrap();
    let outcome = answer(&mut runtime, outcome, pair());
    assert!(matches!(
        answer(&mut runtime, outcome, HostValue::Unit),
        RunOutcome::Done(_)
    ));

    let replay = Runtime::resume_from_log(log);
    std::fs::remove_file(log).ok();
    let (replayed, outcome) = replay.unwrap();
    let RunOutcome::Done(value) = outcome else {
        panic!("expected the replayed run to finish, got {outcome:?}");
    };
    assert_eq!(
        vuzol::host::to_host_value(&replayed.interpreter, value).unwrap(),
        pair()
    );
}
