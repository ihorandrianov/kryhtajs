use kryhta::host::RunOutcome;
use kryhta::runtime::Runtime;

const MB: u64 = 1024 * 1024;

#[test]
fn string_doubling_pauses_at_the_budget() {
    let mut rt = Runtime::new();
    rt.set_memory_limit(Some(MB)).unwrap();
    let outcome = rt
        .eval_hosted("let s = \"x\"; while (true) { s = s + s; }")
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
        .eval_hosted("let a = []; let i = 0; while (true) { a[i] = i; i = i + 1; }")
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
        .eval_hosted(
            "let i = 0;\n\
             while (i < 30000) { let s = \"x\" + i; let t = { a: s }; i = i + 1; }\n\
             i;",
        )
        .unwrap();
    let RunOutcome::Done(v) = outcome else {
        panic!("expected Done, got {outcome:?}");
    };
    assert_eq!(v, kryhta::value::JSValue::Int(30000));
}

#[test]
fn raise_and_resume_completes_a_bounded_program() {
    let mut rt = Runtime::new();
    rt.set_memory_limit(Some(MB)).unwrap();
    let outcome = rt
        .eval_hosted(
            "let a = []; let i = 0;\n\
             while (i < 100000) { a[i] = i; i = i + 1; }\n\
             i;",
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
    assert_eq!(v, kryhta::value::JSValue::Int(100000));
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
        .eval_hosted("let s = \"x\"; while (true) { s = s + s; }")
        .unwrap();
    let err = rt.raise_memory_limit(MB).unwrap_err();
    assert!(err.to_string().contains("exceed"), "{err}");
}

#[test]
fn set_memory_limit_requires_a_fresh_runtime() {
    let mut rt = Runtime::new();
    rt.eval("1;").unwrap();
    let err = rt.set_memory_limit(Some(MB)).unwrap_err();
    assert!(err.to_string().contains("fresh"), "{err}");
}

#[test]
fn plain_run_reports_out_of_memory_as_error() {
    let mut rt = Runtime::new();
    rt.set_memory_limit(Some(MB)).unwrap();
    let err = rt
        .eval("let s = \"x\"; while (true) { s = s + s; }")
        .unwrap_err();
    assert!(err.to_string().contains("out of memory"), "{err}");
    assert!(err.to_string().contains("raise_memory_limit"), "{err}");
}

#[test]
fn no_limit_means_no_enforcement() {
    let mut rt = Runtime::new();
    let v = rt
        .eval("let a = []; let i = 0; while (i < 1000) { a[i] = i; i = i + 1; } i;")
        .unwrap();
    assert_eq!(v, kryhta::value::JSValue::Int(1000));
}
