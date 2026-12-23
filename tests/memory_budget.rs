use vuzol::host::RunOutcome;
use vuzol::runtime::Runtime;

/// Vuzol source for `decimal(n)`, the digits of a non-negative integer.
/// The churn loops use it to build a distinct string per iteration, since
/// `+` no longer turns a number into a string.
const DECIMAL: &str = "let digits = [\"0\", \"1\", \"2\", \"3\", \"4\", \"5\", \"6\", \"7\", \"8\", \"9\"];\n\
    fn decimal(n: i64) -> str { if n < 10 { digits[n] } else { decimal(n / 10) + digits[n % 10] } }\n";

const MB: u64 = 1024 * 1024;

#[test]
fn string_doubling_pauses_at_the_budget() {
    let mut rt = Runtime::new();
    rt.set_memory_limit(Some(MB)).unwrap();
    let outcome = rt
        .eval_hosted("let mut s = \"x\"; while true { s = s + s; }")
        .unwrap();
    let RunOutcome::OutOfMemory { live, limit } = outcome else {
        panic!("expected OutOfMemory, got {outcome:?}");
    };
    assert_eq!(limit, MB);
    assert!(live > MB);
    // One doubling step past the limit at most: live is bounded by
    // limit + one step's O(live) allocation, far below the next doubling.
    assert!(live < 4 * MB, "overshoot too large: {live}");
}

#[test]
fn array_push_loop_pauses_at_the_budget() {
    let mut rt = Runtime::new();
    rt.set_memory_limit(Some(MB)).unwrap();
    let outcome = rt
        .eval_hosted("let a = []; let mut i = 0; while true { a.push(i); i = i + 1; }")
        .unwrap();
    assert!(matches!(outcome, RunOutcome::OutOfMemory { .. }));
}

#[test]
fn garbage_churn_runs_indefinitely_under_a_modest_limit() {
    // The durable-workflow case string GC exists to enable: live data is
    // tiny, garbage is huge in aggregate — the run must complete.
    let mut rt = Runtime::new();
    rt.set_memory_limit(Some(4 * MB)).unwrap();
    let outcome = rt
        .eval_hosted(&format!(
            "struct Text {{ text: str }}\n\
             {DECIMAL}let mut i = 0;\n\
             while i < 30000 {{ let s = \"x\" + decimal(i); let t = Text {{ text: s }}; i = i + 1; }}\n\
             i"
        ))
        .unwrap();
    let RunOutcome::Done(v) = outcome else {
        panic!("expected Done, got {outcome:?}");
    };
    assert_eq!(v, vuzol::value::JSValue::Int(30000));
}

#[test]
fn raise_and_resume_completes_a_bounded_program() {
    let mut rt = Runtime::new();
    rt.set_memory_limit(Some(MB)).unwrap();
    let outcome = rt
        .eval_hosted(
            "let a = []; let mut i = 0;\n\
             while i < 100000 { a.push(i); i = i + 1; }\n\
             i",
        )
        .unwrap();
    let RunOutcome::OutOfMemory { limit, .. } = outcome else {
        panic!("expected OutOfMemory, got {outcome:?}");
    };
    rt.raise_memory_limit(64 * MB).unwrap();
    let outcome = rt.run_hosted_continue().unwrap();
    let RunOutcome::Done(v) = outcome else {
        panic!("expected Done after raise, got {outcome:?}");
    };
    assert_eq!(v, vuzol::value::JSValue::Int(100000));
    assert!(limit < 64 * MB);
}

#[test]
fn raise_requires_the_out_of_memory_state() {
    let mut rt = Runtime::new();
    rt.set_memory_limit(Some(MB)).unwrap();
    let err = rt.raise_memory_limit(2 * MB).unwrap_err();
    assert!(err.to_string().contains("not out of memory"), "{err}");
}

#[test]
fn raise_must_exceed_the_current_limit() {
    let mut rt = Runtime::new();
    rt.set_memory_limit(Some(MB)).unwrap();
    let _ = rt
        .eval_hosted("let mut s = \"x\"; while true { s = s + s; }")
        .unwrap();
    let err = rt.raise_memory_limit(MB).unwrap_err();
    assert!(err.to_string().contains("exceed"), "{err}");
}

#[test]
fn set_memory_limit_requires_a_fresh_runtime() {
    let mut rt = Runtime::new();
    rt.eval("1").unwrap();
    let err = rt.set_memory_limit(Some(MB)).unwrap_err();
    assert!(err.to_string().contains("fresh"), "{err}");
}

#[test]
fn plain_run_reports_out_of_memory_as_error() {
    let mut rt = Runtime::new();
    rt.set_memory_limit(Some(MB)).unwrap();
    let err = rt
        .eval("let mut s = \"x\"; while true { s = s + s; }")
        .unwrap_err();
    assert!(err.to_string().contains("out of memory"), "{err}");
    assert!(err.to_string().contains("raise_memory_limit"), "{err}");
}

#[test]
fn no_limit_means_no_enforcement() {
    let mut rt = Runtime::new();
    let v = rt
        .eval("let a = []; let mut i = 0; while i < 1000 { a.push(i); i = i + 1; } i")
        .unwrap();
    assert_eq!(v, vuzol::value::JSValue::Int(1000));
}

#[test]
fn oom_paused_run_survives_a_snapshot_round_trip() {
    let mut rt = Runtime::new();
    rt.set_memory_limit(Some(MB)).unwrap();
    let outcome = rt
        .eval_hosted(
            "let a = []; let mut i = 0;\n\
             while i < 100000 { a.push(i); i = i + 1; }\n\
             i",
        )
        .unwrap();
    assert!(matches!(outcome, RunOutcome::OutOfMemory { .. }));

    let ready = rt.ready_queue.clone();
    let bytes = vuzol::snapshot::write_runtime(&rt, &ready);
    let mut rt2 = Runtime::from_snapshot(&bytes).unwrap();

    // The restored runtime is still out of memory: raise, then resume.
    rt2.raise_memory_limit(64 * MB).unwrap();
    let outcome = rt2.run_resumed().unwrap();
    let RunOutcome::Done(v) = outcome else {
        panic!("expected Done, got {outcome:?}");
    };
    assert_eq!(v, vuzol::value::JSValue::Int(100000));
}

#[test]
fn swept_string_pool_survives_a_snapshot_round_trip() {
    let mut rt = Runtime::new();
    rt.grant("Ask").unwrap();
    // Churn strings so the pool has holes, then pend on a host call so
    // there is a mid-run point to snapshot.
    let outcome = rt
        .eval_hosted(&format!(
            "host effect Ask(text: str) -> i64;\n\
             {DECIMAL}let mut i = 0;\n\
             while i < 20000 {{ let s = \"x\" + decimal(i); i = i + 1; }}\n\
             let keep = \"kept-\" + \"42\";\n\
             perform Ask!(keep);"
        ))
        .unwrap();
    let RunOutcome::Pending(calls) = outcome else {
        panic!("expected Pending, got {outcome:?}");
    };

    let ready = rt.ready_queue.clone();
    let bytes = vuzol::snapshot::write_runtime(&rt, &ready);
    let mut rt2 = Runtime::from_snapshot(&bytes).unwrap();

    rt2.resume_with(calls[0].id, vuzol::host::HostValue::Int(1))
        .unwrap();
    let RunOutcome::Done(_) = rt2.run_hosted_continue().unwrap() else {
        panic!("restored run must complete");
    };
    // The hole structure must round-trip, not just the live strings.
    assert_eq!(
        rt.interpreter.strings.len(),
        rt2.interpreter.strings.len(),
        "pool length (including holes) must survive the round trip"
    );
}
