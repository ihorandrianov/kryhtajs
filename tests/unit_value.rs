//! The unit value `()` as the embedder sees it: what programs evaluate to,
//! and how it crosses the host boundary and the replay log.

use vuzol::{HostValue, JSValue, RunOutcome, Runtime};

fn eval(source: &str) -> JSValue {
    Runtime::new()
        .eval(source)
        .unwrap_or_else(|error| panic!("{source}: {error}"))
}

#[test]
fn unit_literal_evaluates_to_unit() {
    assert_eq!(eval("()"), JSValue::Unit);
}

#[test]
fn functions_without_a_return_value_return_unit() {
    for source in [
        "fn f() { let x = 1; } f()",
        "fn e() {} e()",
        "fn r() { return; } r()",
        "let h = || { let y = 2; }; h()",
        "fn v() { 5; } v()",
        "fn b() { if true { 7; } } b()",
        "let a = || { 9; }; a()",
    ] {
        assert_eq!(eval(source), JSValue::Unit, "{source}");
    }
}

#[test]
fn a_forked_function_without_a_return_value_joins_with_unit() {
    let source = "let f = perform Fork!(|| { 5; });\n\
                  match perform Join!(f) { Result::Ok(v) => v, Result::Err(_) => perform Print!(\"failed\") }";
    assert_eq!(eval(source), JSValue::Unit);
}

#[test]
fn statements_runtime_effects_and_empty_do_blocks_produce_unit() {
    for source in [
        "let x = 1;",
        "if false { 1; }",
        "while false {}",
        "perform Print!(\"unit test\")",
        "perform Gc!()",
        "{ let x = 1; }",
    ] {
        assert_eq!(eval(source), JSValue::Unit, "{source}");
    }
}

#[test]
fn host_unit_round_trips_through_resume_with() {
    let mut runtime = Runtime::new();
    runtime.grant("Ask").unwrap();
    let RunOutcome::Pending(calls) = runtime
        .eval_hosted(
            "host effect Ask(value: ()) -> (); let answer = perform Ask!(()); answer == ()",
        )
        .unwrap()
    else {
        panic!("expected a pending host call");
    };
    assert_eq!(calls[0].args, vec![HostValue::Unit]);
    runtime.resume_with(calls[0].id, HostValue::Unit).unwrap();
    let RunOutcome::Done(result) = runtime.run_hosted_continue().unwrap() else {
        panic!("expected the run to finish");
    };
    assert_eq!(result, JSValue::Bool(true));
}

#[test]
fn host_unit_round_trips_through_a_replay_log() {
    let log = std::env::temp_dir().join(format!("vuzol_unit_value_{}.vlog", std::process::id()));
    let log = log.to_str().unwrap();

    let mut runtime = Runtime::new();
    runtime.grant("Ask").unwrap();
    runtime.record_to(log).unwrap();
    let RunOutcome::Pending(calls) = runtime
        .eval_hosted("host effect Ask(value: ()) -> (); perform Ask!(())")
        .unwrap()
    else {
        panic!("expected a pending host call");
    };
    runtime.resume_with(calls[0].id, HostValue::Unit).unwrap();
    let RunOutcome::Done(recorded) = runtime.run_hosted_continue().unwrap() else {
        panic!("expected the recorded run to finish");
    };
    assert_eq!(recorded, JSValue::Unit);

    let replay = Runtime::resume_from_log(log);
    std::fs::remove_file(log).ok();
    let (_, outcome) = replay.unwrap();
    let RunOutcome::Done(replayed) = outcome else {
        panic!("expected the replayed run to finish, got {outcome:?}");
    };
    assert_eq!(replayed, JSValue::Unit);
}
