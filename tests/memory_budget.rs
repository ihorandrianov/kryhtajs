use vuzol::host::RunOutcome;
use vuzol::runtime::Runtime;

/// Vuzol source for `decimal(n)`, the digits of a non-negative integer.
/// The churn loops use it to build a distinct string per iteration, since
/// `+` no longer turns a number into a string.
const DECIMAL: &str = "let digits = [\"0\", \"1\", \"2\", \"3\", \"4\", \"5\", \"6\", \"7\", \"8\", \"9\"];\n\
    function decimal(n) { return n < 10 ? digits[n] : decimal(Math.floor(n / 10)) + digits[n % 10]; }\n";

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
        .eval_hosted(&format!(
            "{DECIMAL}let i = 0;\n\
             while (i < 30000) {{ let s = \"x\" + decimal(i); let t = {{ a: s }}; i = i + 1; }}\n\
             i;"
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
    assert_eq!(v, vuzol::value::JSValue::Int(1000));
}

#[test]
fn huge_sparse_index_fails_fast_instead_of_allocating() {
    let mut rt = Runtime::new();
    rt.set_memory_limit(Some(MB)).unwrap();
    // 16 logical bytes per element * 1e9 elements >> 1 MB: without the
    // guard this resize would be a multi-GB real allocation in one step.
    let err = rt.eval("let a = []; a[1000000000] = 1;").unwrap_err();
    assert!(
        err.to_string().contains("array allocation exceeds memory limit"),
        "{err}"
    );
}

#[test]
fn huge_sparse_index_in_a_child_is_contained_at_join() {
    let mut rt = Runtime::new();
    rt.set_memory_limit(Some(MB)).unwrap();
    let v = rt
        .eval(
            "let f = perform Fork!(() => { let a = []; a[1000000000] = 1; });\n\
             let r = perform Join!(f);\n\
             r.err;",
        )
        .unwrap();
    let vuzol::value::JSValue::String(s) = v else {
        panic!("expected err string, got {v:?}");
    };
    assert!(
        rt.interpreter
            .strings
            .get(s)
            .unwrap()
            .contains("array allocation exceeds memory limit")
    );
}

#[test]
fn huge_sparse_index_without_a_limit_is_not_guarded() {
    // No budget configured -> today's behavior. Use a size that is large
    // for the guard's purposes but easily allocatable, to keep CI sane.
    let mut rt = Runtime::new();
    let v = rt.eval("let a = []; a[100000] = 7; a[100000];").unwrap();
    assert_eq!(v, vuzol::value::JSValue::Int(7));
}

#[test]
fn moderate_resize_near_the_limit_pauses_instead_of_erroring() {
    // Fill the heap to ~800k of the 1M limit (staying clear of the
    // conservative between-GC estimate so the loop itself cannot pause),
    // then do one 20k-element resize (~320k logical bytes): far smaller
    // than the whole budget, so the guard must NOT fire — the resize is
    // charged and the run pauses at the next step boundary. If the guard
    // fired instead, eval_hosted would return Err and the unwrap would
    // panic with "array allocation exceeds memory limit".
    let mut rt = Runtime::new();
    rt.set_memory_limit(Some(MB)).unwrap();
    let outcome = rt
        .eval_hosted(
            "let a = []; let i = 0;\n\
             while (i < 50000) { a[i] = i; i = i + 1; }\n\
             let b = []; b[20000] = 1;\n\
             i;",
        )
        .unwrap();
    assert!(
        matches!(outcome, RunOutcome::OutOfMemory { .. }),
        "expected a pause, got {outcome:?}"
    );
}

#[test]
fn oom_paused_run_survives_a_snapshot_round_trip() {
    let mut rt = Runtime::new();
    rt.set_memory_limit(Some(MB)).unwrap();
    let outcome = rt
        .eval_hosted(
            "let a = []; let i = 0;\n\
             while (i < 100000) { a[i] = i; i = i + 1; }\n\
             i;",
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
            "{DECIMAL}let i = 0;\n\
             while (i < 20000) {{ let s = \"x\" + decimal(i); i = i + 1; }}\n\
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
