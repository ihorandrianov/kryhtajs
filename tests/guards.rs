//! Match guards, including guards that perform effects.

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

#[test]
fn a_false_guard_moves_on_to_the_next_arm() {
    for (n, expected) in [(1, 10), (5, 20), (9, 30)] {
        let source = format!("match {n} {{ x if x < 3 => 10, x if x < 7 => 20, _ => 30 }}");
        assert_eq!(eval(&source), JSValue::Int(expected), "{source}");
    }
}

#[test]
fn a_guard_sees_only_the_bindings_of_its_own_arm() {
    assert_eq!(
        eval("let a = 100; match [1, 2] { [a, b] if a > b => 0, [_, b] => a + b, _ => 0 }"),
        JSValue::Int(102)
    );
    assert_eq!(
        fault("match [1, 2] { [a, b] if false => 0, _ => a }"),
        "unknown name `a`"
    );
}

#[test]
fn a_guard_runs_only_when_its_pattern_matches() {
    assert_eq!(
        eval("let mut runs = 0; let count = || { runs = runs + 1; false };
              match 2 { 1 if count() => 0, 2 if count() => 0, _ => runs }"),
        JSValue::Int(1)
    );
}

#[test]
fn a_guard_must_be_a_boolean() {
    assert_eq!(
        fault("match 1 { x if x => 1, _ => 2 }"),
        "condition must be a boolean, got i64"
    );
}

#[test]
fn a_match_where_every_guard_fails_matches_nothing() {
    assert_eq!(
        fault("match 1 { x if false => 1, 1 if x_is_unused() => 2 }"),
        "unknown name `x_is_unused`"
    );
    assert_eq!(
        fault("match 1 { x if false => 1 }"),
        "no match arm matched i64"
    );
}

#[test]
fn a_guard_can_perform_an_effect() {
    let source = |limit: i64| {
        format!(
            "effect Below(x: i64) -> bool;
             (handle {{ match 5 {{ x if perform Below!(x) => \"low\", x => \"high\" }} }}
             with {{ Below!(x, resume) -> resume(x < {limit}) }}) == \"low\""
        )
    };
    assert_eq!(eval(&source(9)), JSValue::Bool(true));
    assert_eq!(eval(&source(3)), JSValue::Bool(false));
}

#[test]
fn a_guard_can_be_resumed_twice() {
    assert_eq!(
        eval("effect Flip() -> bool;
                  let r = handle {
                  match 5 { x if perform Flip!() => x, x if perform Flip!() => x * 10, x => x * 100 }
              } with { Flip!(resume) -> resume(true) * 10 + resume(false) };
              r"),
        JSValue::Int(5 * 10 + (50 * 10 + 500))
    );
}

#[test]
fn the_scrutinee_survives_a_collection_in_a_guard_that_fails() {
    assert_eq!(
        eval("let refuse = || { perform Gc!(); false };
              match [\"a\" + \"b\"] { _ if refuse() => false, [s] => s == \"ab\", _ => false }"),
        JSValue::Bool(true)
    );
}

#[test]
fn a_snapshot_inside_a_guard_resumes_the_match() {
    for (answer, expected) in [(true, "low"), (false, "high")] {
        let mut runtime = Runtime::new();
        runtime.grant("Ask").unwrap();
        runtime
            .eval_hosted(
                "host effect Ask() -> bool; match [\"lo\" + \"w\", \"high\"] { [a, _] if perform Ask!() => a, [_, b] => b, _ => \"none\" }",
            )
            .unwrap();
        let bytes = vuzol::snapshot::write_runtime(&runtime, &runtime.ready_queue);
        let mut restored = Runtime::from_snapshot(&bytes).unwrap();
        let RunOutcome::Pending(calls) = restored.run_resumed().unwrap() else {
            panic!("the restored run must ask again");
        };
        restored
            .resume_with(calls[0].id, HostValue::Bool(answer))
            .unwrap();
        let RunOutcome::Done(value) = restored.run_hosted_continue().unwrap() else {
            panic!("the restored run must finish");
        };
        assert_eq!(
            vuzol::host::to_host_value(&restored.interpreter, value).unwrap(),
            HostValue::Str(expected.to_string())
        );
    }
}
