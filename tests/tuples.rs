//! Tuples: literals, patterns, equality, and how they cross garbage
//! collection, snapshots, replay logs and the host boundary.

mod common;

use common::rejection;
use vuzol::{HostValue, JSValue, RunOutcome, Runtime};

fn eval(source: &str) -> JSValue {
    Runtime::new()
        .eval(source)
        .unwrap_or_else(|error| panic!("{source}: {error}"))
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
    assert_eq!(rejection(&mut Runtime::new(), "(1,) == 1"), "expected `(i64,)`, found `i64`");
    assert_eq!(rejection(&mut Runtime::new(), "(1,) == ()"), "expected `(i64,)`, found `()`");
}

#[test]
fn tuples_compare_element_by_element() {
    assert_true(&[
        "(1, 2) != (1, 3)",
        "((1, 2), 3) != ((1, 4), 3)",
    ]);
}

#[test]
fn comparing_deeply_nested_tuples_does_not_overflow_the_stack() {
    assert_true(&["enum Deep { End, Next((Deep, i64)) }
         let mut a = Deep::End; let mut b = Deep::End; let mut i = 0;
         while i < 20000 { a = Deep::Next((a, i)); b = Deep::Next((b, i)); i = i + 1; }
         a == b"]);
}

#[test]
fn a_tuple_pattern_matches_by_length_and_elements() {
    for (source, expected) in [
        ("match (1, 2) { (1, x) => x, _ => 0 }", 2),
        ("match (1, 2) { (2, x) => x, _ => 0 }", 0),
        ("match (7,) { (x,) => x }", 7),
        ("match 7 { (x) => x }", 7),
        ("match ((1, 2), [3, 4]) { ((a, _), [_, d]) => a + d, _ => 0 }", 5),
        (
            "struct P { at: (i64, i64) } match (P { at: (3, 4) }) { P { at: (x, y) } => x * y }",
            12,
        ),
        ("match (-1, 2) { (-1, y) => y, _ => 0 }", 2),
    ] {
        assert_eq!(eval(source), JSValue::Int(expected), "{source}");
    }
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
             let made = [];
             handle { made.push((1, perform Pick!(), 3)); } with {
                 Pick!(resume) -> { resume(10); resume(20) }
             }
             made[0] == (1, 10, 3) && made[1] == (1, 20, 3)"]);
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
        answer(&mut runtime, outcome, pair()),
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
