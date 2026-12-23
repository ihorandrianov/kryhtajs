//! Integration tests for Vuzol

mod common;

use common::rejection;
use vuzol::{JSError, JSValue, Result, RunOutcome, Runtime};

fn eval(runtime: &mut Runtime, source: &str) -> Result<JSValue> {
    runtime.eval(source)
}

fn run_js(source: &str) -> Result<JSValue> {
    let mut runtime = Runtime::new();
    eval(&mut runtime, source)
}

fn run_test_file(source: &str, name: &str) {
    match run_js(source) {
        Ok(JSValue::Bool(true)) => {}
        Ok(JSValue::Bool(false)) => {
            panic!("{}: Test returned false", name);
        }
        Ok(other) => {
            panic!("{}: Expected Bool(true), got {:?}", name, other);
        }
        Err(e) => {
            panic!("{}: {}", name, e);
        }
    }
}

#[test]
fn test_runtime_consecutive_runs() {
    let mut runtime = Runtime::new();
    assert_eq!(eval(&mut runtime, "1 + 1").unwrap(), JSValue::Int(2));
    assert_eq!(eval(&mut runtime, "2 + 2").unwrap(), JSValue::Int(4));
}

#[test]
fn test_top_level_lets_persist_across_evals() {
    let mut runtime = Runtime::new();
    eval(&mut runtime, "let x = 5;").unwrap();
    assert_eq!(eval(&mut runtime, "x * 2").unwrap(), JSValue::Int(10));
}

#[test]
fn test_functions_persist_across_evals() {
    let mut runtime = Runtime::new();
    runtime
        .eval("let mut count = 40; fn bump() -> i64 { count = count + 1; count }")
        .unwrap();
    assert_eq!(runtime.eval("bump()").unwrap(), JSValue::Int(41));
    assert_eq!(runtime.eval("bump(); count").unwrap(), JSValue::Int(42));
}

#[test]
fn function_declared_inside_a_function_is_not_visible_outside_it() {
    assert_eq!(
        rejection(
            &mut Runtime::new(),
            "fn outer() -> i64 { fn inner() -> i64 { 7 } inner() }\n\
             outer();\n\
             inner()",
        ),
        "unknown name `inner`"
    );
}

#[test]
fn var_this_and_typeof_are_syntax_errors() {
    let sources = [
        "var x = 1",
        "fn f() -> i64 { var y = 2; y } f()",
        "this",
        "let o = [1]; this.a",
        "typeof 1",
        "let t = typeof 1; t",
    ];
    let accepted: Vec<_> = sources
        .iter()
        .filter(|source| !matches!(run_js(source), Err(JSError::SyntaxError(_))))
        .collect();
    assert!(
        accepted.is_empty(),
        "accepted without a syntax error: {accepted:?}"
    );
}

/// Runs `source` and returns its fault message, panicking if it succeeds.
fn expect_fault(source: &str) -> String {
    match run_js(source) {
        Ok(value) => panic!("expected a fault, got {value:?} from: {source}"),
        Err(err) => err.to_string(),
    }
}

fn assert_faults_with(cases: &[(&str, &str)]) {
    for (source, expected) in cases {
        let message = expect_fault(source);
        assert!(
            message.contains(expected),
            "expected `{expected}` from: {source}\ngot: {message}"
        );
    }
}

#[test]
fn a_ten_parameter_function_binds_every_parameter() {
    let result = run_js(
        "fn weigh(\n\
             a: i64, b: i64, c: i64, d: i64, e: i64, f: i64, g: i64, h: i64, i: i64, j: i64\n\
         ) -> i64 {\n\
             a + 2 * b + 3 * c + 4 * d + 5 * e + 6 * f + 7 * g + 8 * h + 9 * i + 10 * j\n\
         }\n\
         weigh(1, 2, 3, 4, 5, 6, 7, 8, 9, 10)",
    );
    assert_eq!(result.unwrap(), JSValue::Int(385));
}

fn assert_syntax_errors(sources: &[&str]) {
    let accepted: Vec<_> = sources
        .iter()
        .map(|source| (source, run_js(source)))
        .filter(|(_, result)| !matches!(result, Err(JSError::SyntaxError(_))))
        .collect();
    assert!(
        accepted.is_empty(),
        "accepted without a syntax error: {accepted:?}"
    );
}

#[test]
fn relational_operators_order_strings_lexicographically() {
    let cases = [
        ("\"a\" < \"b\"", true),
        ("\"b\" <= \"a\"", false),
        ("\"10\" < \"9\"", true),
        ("\"apple\" >= \"apple\"", true),
    ];
    for (source, expected) in cases {
        assert_eq!(run_js(source).unwrap(), JSValue::Bool(expected), "{source}");
    }
}

#[test]
fn plus_adds_numbers_and_joins_strings() {
    assert_eq!(run_js("1.0 + 2.5").unwrap(), JSValue::Float(3.5));
    assert_eq!(
        run_js("\"a\" + \"b\" == \"ab\"").unwrap(),
        JSValue::Bool(true)
    );
}

#[test]
fn logical_operators_skip_the_right_operand_when_the_left_decides() {
    assert_eq!(run_js("false && 1 / 0 == 0").unwrap(), JSValue::Bool(false));
    assert_eq!(run_js("true || 1 / 0 == 0").unwrap(), JSValue::Bool(true));
}

#[test]
fn strict_equality_spellings_are_syntax_errors() {
    assert_syntax_errors(&["1 === 1", "1 !== 2", "let a = 1; a === a"]);
}

#[test]
fn unary_plus_is_a_syntax_error() {
    assert_syntax_errors(&["let x = 1; +x", "+\"42\""]);
}

#[test]
fn test_eval_survives_syntax_error() {
    let mut runtime = Runtime::new();
    runtime.eval("let msg = \"hello\";").unwrap();
    assert!(runtime.eval("let ] nonsense").is_err());
    assert_eq!(
        runtime.eval("msg == \"hello\"").unwrap(),
        JSValue::Bool(true),
        "session state must survive a failed parse"
    );
}

#[test]
fn test_gc_effect_collects_and_resumes() {
    run_test_file("perform Gc!(); true", "gc_effect");
}

#[test]
fn test_gc_preserves_globals() {
    run_test_file(include_str!("fixtures/test_gc_globals.vzl"), "gc_globals");
}

#[test]
fn test_gc_preserves_fiber_results() {
    run_test_file(
        include_str!("fixtures/test_gc_fiber_results.vzl"),
        "gc_fiber_results",
    );
}

#[test]
fn test_gc_triggers_automatically() {
    let source = r#"
        struct Junk { value: i64 }
        let mut i = 0;
        while i < 500 {
            let o = Junk { value: i };
            let f = perform Fork!(|| { 0 });
            perform Join!(f);
            i = i + 1;
        }
        true
    "#;
    let mut runtime = Runtime::new();
    assert_eq!(eval(&mut runtime, source).unwrap(), JSValue::Bool(true));
    assert!(
        runtime.gc_stats().collections > 0,
        "GC never triggered despite allocating past the threshold"
    );
}

#[test]
fn test_fork_body_gets_fresh_scope() {
    run_test_file(include_str!("fixtures/test_fork_scope.vzl"), "fork_scope");
}

#[test]
fn test_joined_fibers_are_reaped() {
    let source = r#"
        let mut i = 0;
        while i < 100 {
            let f = perform Fork!(|| { i });
            perform Join!(f);
            i = i + 1;
        }
        true
    "#;
    let mut runtime = Runtime::new();
    assert_eq!(eval(&mut runtime, source).unwrap(), JSValue::Bool(true));
    assert_eq!(
        runtime.fiber_count(),
        1,
        "joined fibers should be reaped; only the root fiber remains"
    );
}

#[test]
fn test_match_tells_variants_apart() {
    run_test_file(
        r#"
        enum Outcome { Ok(i64), Err(str), Other }
        let a = match Outcome::Err("boom") { Outcome::Ok(_) => 1, Outcome::Err(_) => 2, _ => 3 };
        let b = match Outcome::Ok(5) { Outcome::Ok(v) => v, Outcome::Err(_) => 0, _ => 3 };
        let c = match Outcome::Other { Outcome::Ok(_) => 1, Outcome::Err(_) => 2, _ => 3 };
        a == 2 && b == 5 && c == 3
        "#,
        "match_tells_variants_apart",
    );
}

#[test]
fn test_exceptions_are_not_in_the_language() {
    let mut runtime = Runtime::new();
    assert!(
        runtime.eval("throw 1").is_err(),
        "throw must be a syntax error"
    );
    assert!(
        runtime.eval("try { 1 } catch (e) { 2 }").is_err(),
        "try/catch must be a syntax error"
    );
}

#[test]
fn test_handler_abort_replaces_catch() {
    run_test_file(
        r#"
        effect Fail(msg: str) -> ();
        let r = handle {
            perform Fail!("boom");
            "unreachable"
        } with {
            Fail!(msg, resume) -> msg
        };
        r == "boom"
        "#,
        "handler_abort_replaces_catch",
    );
}

#[test]
fn test_fiber_failure_contained() {
    run_test_file(
        include_str!("fixtures/test_fiber_failure_contained.vzl"),
        "fiber_failure_contained",
    );
}

#[test]
fn test_join_failed_fiber_throws() {
    run_test_file(
        include_str!("fixtures/test_join_failed_fiber.vzl"),
        "join_failed_fiber",
    );
}

#[test]
fn test_primitives() {
    run_test_file(include_str!("fixtures/test_primitives.vzl"), "primitives");
}

#[test]
fn test_operators() {
    run_test_file(include_str!("fixtures/test_operators.vzl"), "operators");
}

#[test]
fn test_variables() {
    run_test_file(include_str!("fixtures/test_variables.vzl"), "variables");
}

#[test]
fn test_control_flow() {
    run_test_file(
        include_str!("fixtures/test_control_flow.vzl"),
        "control_flow",
    );
}

#[test]
fn test_structs() {
    run_test_file(include_str!("fixtures/test_structs.vzl"), "structs");
}

#[test]
fn test_math() {
    run_test_file(include_str!("fixtures/test_math.vzl"), "math");
}

#[test]
fn test_functions() {
    run_test_file(include_str!("fixtures/test_functions.vzl"), "functions");
}

#[test]
fn test_match() {
    run_test_file(include_str!("fixtures/test_match.vzl"), "match");
}

#[test]
fn test_blocks() {
    run_test_file(include_str!("fixtures/test_blocks.vzl"), "blocks");
}

#[test]
fn test_effects() {
    run_test_file(include_str!("fixtures/test_effects.vzl"), "effects");
}

#[test]
fn test_handlers() {
    run_test_file(include_str!("fixtures/test_handlers.vzl"), "handlers");
}

// Resuming an outer effect must run every frame up to the handler that
// caught it, including an inner handler for a different effect on the way.
#[test]
fn test_resume_runs_frames_past_inner_handler() {
    let source = r#"
        effect Outer() -> i64; effect Inner() -> i64;
        let r = handle {
            let a = handle { perform Outer!() } with { Inner!(resume) -> resume(0) };
            a + 100
        } with { Outer!(resume) -> resume(1) * 10 };
        r
    "#;
    assert_eq!(run_js(source).unwrap(), JSValue::Int(1010));
}

#[test]
fn test_inner_handler_survives_outer_resume() {
    let source = r#"
        effect Outer() -> i64; effect Inner() -> i64;
        let r = handle {
            let a = handle {
                let x = perform Outer!();
                x + perform Inner!()
            } with { Inner!(resume) -> resume(5) };
            a + 100
        } with { Outer!(resume) -> resume(1) * 10 };
        r
    "#;
    assert_eq!(run_js(source).unwrap(), JSValue::Int(1060));
}

#[test]
fn test_outer_return_clause_runs_once_across_inner_handler() {
    let mut runtime = Runtime::new();
    let source = r#"
        effect Outer() -> i64; effect Inner() -> i64;
        let mut returns = 0;
        fn onReturn(v: i64) -> i64 {
            returns = returns + 1;
            v + 1
        }
        let r = handle {
            let a = handle { perform Outer!() } with { Inner!(resume) -> resume(0) };
            a + 100
        } with {
            Outer!(resume) -> resume(1) * 10,
            return(v) -> onReturn(v)
        };
        r
    "#;
    assert_eq!(eval(&mut runtime, source).unwrap(), JSValue::Int(1020));
    assert_eq!(eval(&mut runtime, "returns").unwrap(), JSValue::Int(1));
}

#[test]
fn test_multi_shot_resume_across_inner_handler() {
    let source = r#"
        effect Outer() -> i64; effect Inner() -> i64;
        let r = handle {
            let a = handle { perform Outer!() } with { Inner!(resume) -> resume(0) };
            a + 100
        } with { Outer!(resume) -> resume(1) + resume(2) };
        r
    "#;
    assert_eq!(run_js(source).unwrap(), JSValue::Int(203));
}

#[test]
fn test_snapshot_saved_and_restored() {
    let dir = std::env::temp_dir().join("vuzol_snap_test");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("basic.snap");
    let path_str = path.to_str().unwrap();

    let source = format!(
        r#"
        struct State {{ mut count: i64 }}
        let state = State {{ count: 41 }};
        let outcome = perform Snapshot!("{path_str}");
        state.count = state.count + 1;
        outcome
        "#
    );

    let mut runtime = Runtime::new();
    let first = eval(&mut runtime, &source).unwrap();
    assert_eq!(
        runtime.interpreter.to_string(first),
        "SnapshotState::Saved"
    );
    assert!(
        !std::path::Path::new(&format!("{path_str}.tmp")).exists(),
        "temp snapshot file must not linger"
    );

    let bytes = std::fs::read(&path).unwrap();
    let mut restored = Runtime::from_snapshot(&bytes).unwrap();
    let RunOutcome::Done(second) = restored.run_resumed().unwrap() else {
        panic!("this program never pends on a host effect");
    };
    assert_eq!(
        restored.interpreter.to_string(second),
        "SnapshotState::Restored"
    );
    // the increment after the snapshot ran again in the restored world
    assert_eq!(
        restored.eval("state.count").unwrap(),
        JSValue::Int(42),
        "restored run continues from the snapshot point"
    );
}

#[test]
fn test_snapshot_round_trip_equivalence() {
    let dir = std::env::temp_dir().join("vuzol_snap_test");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("fibers.snap");
    let source = include_str!("fixtures/test_snapshot_fibers.vzl")
        .replace("__SNAP_PATH__", path.to_str().unwrap());

    let mut original = Runtime::new();
    let uninterrupted = eval(&mut original, &source).unwrap();
    assert_eq!(uninterrupted, JSValue::Int(52));

    let bytes = std::fs::read(&path).unwrap();
    let mut restored = Runtime::from_snapshot(&bytes).unwrap();
    let RunOutcome::Done(resumed) = restored.run_resumed().unwrap() else {
        panic!("this program never pends on a host effect");
    };
    assert_eq!(
        resumed,
        JSValue::Int(52),
        "restored run must produce the identical result"
    );
}

#[test]
fn test_snapshot_mid_resume_across_inner_handler() {
    let path = std::env::temp_dir()
        .join(format!("vuzol_nested_resume_{}.snap", std::process::id()))
        .to_string_lossy()
        .to_string();

    // The snapshot lands inside the first resume, so the restored run still
    // has to call the second resume from the decoded continuation value.
    let source = r#"
        effect Outer() -> i64; effect Inner() -> i64;
        let r = handle {
            let a = handle {
                let x = perform Outer!();
                if x == 1 { perform Snapshot!("__SNAP_PATH__"); perform Gc!(); }
                x + perform Inner!()
            } with { Inner!(resume) -> resume(5) };
            a + 100
        } with { Outer!(resume) -> resume(1) + resume(2) };
        r
    "#
    .replace("__SNAP_PATH__", &path);

    let mut original = Runtime::new();
    assert_eq!(eval(&mut original, &source).unwrap(), JSValue::Int(213));

    let bytes = std::fs::read(&path).unwrap();
    let mut restored = Runtime::from_snapshot(&bytes).unwrap();
    let RunOutcome::Done(resumed) = restored.run_resumed().unwrap() else {
        panic!("this program never pends on a host effect");
    };
    assert_eq!(resumed, JSValue::Int(213));

    std::fs::remove_file(&path).ok();
}

#[test]
fn test_host_effect_survives_process_boundary() {
    use vuzol::{HostValue, RunOutcome, Runtime};

    let path = std::env::temp_dir()
        .join(format!("vuzol_host_{}.snap", std::process::id()))
        .to_string_lossy()
        .to_string();

    // "Process 1": suspend on a tool call, checkpoint, die.
    let mut rt = Runtime::new();
    rt.grant("FetchUrl").unwrap();
    let outcome = rt
        .eval_hosted("host effect FetchUrl(url: str) -> str; perform FetchUrl!(\"https://example.com\")")
        .unwrap();
    let RunOutcome::Pending(calls) = outcome else {
        panic!("expected the fiber to suspend to the host");
    };
    assert_eq!(calls[0].effect, "FetchUrl");
    rt.snapshot(&path).unwrap();
    drop(rt);

    // "Process 2": restore, see the same call, answer it.
    let bytes = std::fs::read(&path).unwrap();
    let mut rt2 = Runtime::from_snapshot(&bytes).unwrap();
    let RunOutcome::Pending(calls2) = rt2.run_resumed().unwrap() else {
        panic!("restored runtime must re-surface the pending call");
    };
    assert_eq!(calls2[0].effect, "FetchUrl");
    assert_eq!(
        calls2[0].args,
        vec![HostValue::Str("https://example.com".to_string())]
    );

    rt2.resume_with(calls2[0].id, HostValue::Str("<html>ok</html>".to_string()))
        .unwrap();
    let RunOutcome::Done(v) = rt2.run_hosted_continue().unwrap() else {
        panic!("expected completion after the answer");
    };
    let vuzol::JSValue::String(id) = v else {
        panic!("expected string result");
    };
    assert_eq!(rt2.interpreter.strings.get(id), Some("<html>ok</html>"));

    std::fs::remove_file(&path).ok();
}

#[test]
fn test_budgeted_subtasks_survive_recording_crash_and_recovery() {
    use vuzol::HostValue;

    let log = std::env::temp_dir()
        .join(format!("vuzol_fuel_agent_{}.klog", std::process::id()))
        .to_string_lossy()
        .to_string();

    // The agent-workflow story end to end: an orchestrator gives one
    // runaway subtask a small budget and one useful subtask a bigger one.
    // The runaway dies alone; the useful one suspends to the host.
    let source = "host effect Llm(prompt: str) -> str;\n\
                  let bad = perform ForkWith!(|| { while true { let x = 1; } }, ForkOptions { fuel: Option::Some(3000) });\n\
                  let good = perform ForkWith!(|| perform Llm!(\"q\"), ForkOptions { fuel: Option::Some(20000) });\n\
                  let rb = perform Join!(bad);\n\
                  let rg = perform Join!(good);\n\
                  match (rb, rg) {\n\
                      (Result::Err(Fault::OutOfFuel), Result::Ok(answer)) => answer,\n\
                      _ => \"runaway was not contained\",\n\
                  }";

    // "Process 1": record, run to the pending tool call, answer it
    // (write-ahead), then die before continuing.
    let mut rt = Runtime::new();
    rt.set_fuel(Some(1_000_000)).unwrap();
    rt.grant("Llm").unwrap();
    rt.record_to(&log).unwrap();
    let RunOutcome::Pending(calls) = rt.eval_hosted(source).unwrap() else {
        panic!("expected the good subtask to suspend to the host");
    };
    assert_eq!(calls.len(), 1, "the runaway must die alone, not suspend");
    assert_eq!(calls[0].effect, "Llm");
    rt.resume_with(calls[0].id, HostValue::Str("answer42".to_string()))
        .unwrap();
    drop(rt); // crash: the answer is on disk, the continue never happened

    // "Process 2": recover from the log alone. The trailing unflushed
    // answer auto-continues, so recovery lands directly on Done.
    let (rt2, outcome) = Runtime::resume_from_log(&log).unwrap();
    let RunOutcome::Done(JSValue::String(id)) = outcome else {
        panic!("expected recovery to finish the run, got {outcome:?}");
    };
    assert_eq!(
        rt2.interpreter.strings.get(id),
        Some("answer42"),
        "final value must prove the runaway erred AND the answer flowed through"
    );

    std::fs::remove_file(&log).ok();
}

#[test]
fn test_out_of_fuel_run_parks_to_disk_and_resumes_after_refuel() {
    let path = std::env::temp_dir()
        .join(format!("vuzol_fuel_park_{}.snap", std::process::id()))
        .to_string_lossy()
        .to_string();

    // "Process 1": the budget runs dry mid-loop; park the whole runtime.
    let mut rt = Runtime::new();
    rt.set_fuel(Some(500)).unwrap();
    let outcome = rt
        .eval_hosted("let mut x = 0; while x < 100 { x = x + 1; } x")
        .unwrap();
    let RunOutcome::OutOfFuel { spent } = outcome else {
        panic!("expected the budget to run dry, got {outcome:?}");
    };
    assert_eq!(spent, 500, "deterministic step accounting");
    rt.snapshot(&path).unwrap();
    drop(rt);

    // "Process 2" (next week): restore, refuel, finish.
    let bytes = std::fs::read(&path).unwrap();
    let mut rt2 = Runtime::from_snapshot(&bytes).unwrap();
    rt2.add_fuel(1_000_000).unwrap();
    let RunOutcome::Done(v) = rt2.run_resumed().unwrap() else {
        panic!("expected completion after the refuel");
    };
    assert_eq!(v, JSValue::Int(100), "the paused loop must finish correctly");

    std::fs::remove_file(&path).ok();
}

#[test]
fn unit_equals_unit() {
    assert_eq!(run_js("() == ()").unwrap(), JSValue::Bool(true));
    assert_eq!(run_js("() != ()").unwrap(), JSValue::Bool(false));
}

#[test]
fn empty_parentheses_are_unit() {
    assert_eq!(
        run_js("let f = || (); f() == ()").unwrap(),
        JSValue::Bool(true)
    );
    assert_eq!(run_js("let g = || 7; g()").unwrap(), JSValue::Int(7));
    assert_eq!(
        run_js("let pair = [(), ()]; pair[0] == pair[1]").unwrap(),
        JSValue::Bool(true)
    );
}

#[test]
fn the_unit_pattern_matches_unit() {
    assert_eq!(
        run_js("let r = match () { () => \"unit\" }; r == \"unit\"").unwrap(),
        JSValue::Bool(true)
    );
}

#[test]
fn nullish_coalescing_is_a_syntax_error() {
    match run_js("let a = 1; a ?? 2") {
        Err(JSError::SyntaxError(error)) => assert!(
            error.message.contains("`??` is not supported"),
            "{}",
            error.message
        ),
        other => panic!("expected a syntax error, got {other:?}"),
    }
}

#[test]
fn undefined_and_null_are_syntax_errors_that_point_to_unit() {
    for source in [
        "undefined",
        "null",
        "let x = null;",
        "let r = match 1 { undefined => 0, _ => 1 };",
    ] {
        match run_js(source) {
            Err(JSError::SyntaxError(error)) => {
                assert!(error.message.contains("()"), "{source}: {}", error.message)
            }
            other => panic!("{source}: expected a syntax error, got {other:?}"),
        }
    }
}

#[test]
fn let_without_an_initializer_is_a_syntax_error() {
    assert_syntax_errors(&["let x;", "let x", "let a = 1; let b;"]);
}

#[test]
fn string_length_counts_characters() {
    assert_eq!(run_js("\"abc\".len()").unwrap(), JSValue::Int(3));
    assert_eq!(run_js("\"h\u{e9}llo\".len()").unwrap(), JSValue::Int(5));
}

#[test]
fn array_reads_take_an_index_in_range() {
    assert_faults_with(&[
        (
            "let a = [1, 2]; a[5]",
            "index 5 is out of range for an array of length 2",
        ),
        (
            "let a = [1, 2]; a[-1]",
            "index -1 is out of range for an array of length 2",
        ),
    ]);
}

#[test]
fn array_writes_take_an_index_in_range() {
    assert_faults_with(&[
        (
            "let a = [1, 2]; a[2] = 1",
            "index 2 is out of range for an array of length 2",
        ),
        (
            "let a = [1, 2]; a[-1] = 1",
            "index -1 is out of range for an array of length 2",
        ),
    ]);
}

#[test]
fn array_len_and_index_writes_work() {
    assert_eq!(
        run_js("let a = [1, 2]; a[0] = 7; a.push(9); a.len() == 3 && a[0] == 7 && a[2] == 9")
            .unwrap(),
        JSValue::Bool(true)
    );
}

#[test]
fn unary_bitwise_not_is_a_syntax_error() {
    assert_syntax_errors(&["~5", "let x = 1; ~x", "~true", "-~1"]);
}

#[test]
fn a_builtin_cannot_be_assigned_and_keeps_its_value() {
    let mut runtime = Runtime::new();
    assert!(runtime.eval("Math::PI = 3").is_err());
    assert_eq!(
        runtime
            .eval("Math::PI > 3.14 && Math::floor(2.5) == 2.0")
            .unwrap(),
        JSValue::Bool(true)
    );
}

#[test]
fn a_function_declared_in_a_block_binds_its_name_only_in_that_block() {
    assert_eq!(
        run_js("let f = { fn g(n: i64) -> i64 { if n == 0 { 0 } else { g(n - 1) } } g }; f(3)").unwrap(),
        JSValue::Int(0)
    );
    assert_eq!(
        run_js(
            "let mut f = { fn g(n: i64) -> i64 { if n == 0 { 7 } else { g(n - 1) } } g };
             let h = f; f = |n| 5; h(2)"
        )
        .unwrap(),
        JSValue::Int(7)
    );
    assert_eq!(
        rejection(&mut Runtime::new(), "let f = { fn g() { 1; } g }; g"),
        "unknown name `g`"
    );
}

#[test]
fn a_while_loop_evaluates_its_test_once_per_turn() {
    let counter = "let mut c = 0; fn t() -> bool { c = c + 1; c < 4 } ";
    for walk in ["while t() { }", "while t() { continue; }"] {
        let source = format!("{counter}{walk} c");
        assert_eq!(run_js(&source).unwrap(), JSValue::Int(4), "{source}");
    }
}

#[test]
fn a_match_nested_in_an_arm_keeps_both_arm_lists_apart() {
    let nested = |value, expected| {
        format!(
            "(match {value} {{ 1 => match 2 {{ 2 => \"inner\", _ => \"x\" }}, _ => \"outer\" }}) == \"{expected}\""
        )
    };
    assert_eq!(run_js(&nested(1, "inner")).unwrap(), JSValue::Bool(true));
    assert_eq!(run_js(&nested(3, "outer")).unwrap(), JSValue::Bool(true));
}

#[test]
fn a_handler_nested_in_a_clause_keeps_both_clause_lists_apart() {
    let source = "effect A(x: i64) -> i64; effect B(y: i64) -> i64; effect C(z: i64) -> i64;
                  handle { perform C!(1) } with { \
                  A!(x, k) -> handle { perform B!(2) } with { B!(y, k2) -> y + 100 }, \
                  C!(z, k3) -> 7 }";
    assert_eq!(run_js(source).unwrap(), JSValue::Int(7));
}

#[test]
fn duplicate_parameter_names_are_syntax_errors() {
    for source in [
        "fn f(a: i64, a: i64) { a; }",
        "let f = |a, b, a| { a; };",
        "let f = |a, a| a;",
        "handle { perform A!(1, 2) } with { A!(x, x, k) -> x }",
    ] {
        match run_js(source) {
            Err(JSError::SyntaxError(error)) => assert!(
                error.message.contains("duplicate parameter name"),
                "{source}: {}",
                error.message
            ),
            other => panic!("{source}: expected a syntax error, got {other:?}"),
        }
    }
}

const OVER_LIST_LIMIT: usize = u16::MAX as usize + 1;

fn listed(count: usize, item: impl Fn(usize) -> String) -> String {
    (0..count).map(item).collect::<Vec<_>>().join(", ")
}

#[test]
fn lists_past_65535_entries_are_syntax_errors_naming_the_limit() {
    let n = OVER_LIST_LIMIT;
    let zero = |_| "0".to_string();
    let name = |i| format!("p{i}");
    let cases = [
        (
            "call arguments",
            format!("fn f() {{ 1; }} f({})", listed(n, zero)),
        ),
        (
            "function parameters",
            format!("fn f({}) {{ 1; }}", listed(n, name)),
        ),
        (
            "closure parameters",
            format!("let f = |{}| 1;", listed(n, name)),
        ),
        ("array elements", format!("[{}]", listed(n, zero))),
        (
            "struct literal fields",
            format!("let o = S {{ {} }};", listed(n, |i| format!("k{i}: 0"))),
        ),
        (
            "match arms",
            format!("match 1 {{ {} }}", listed(n, |_| "0 => 0".to_string())),
        ),
        (
            "array pattern",
            format!("match 1 {{ [{}] => 1, _ => 0 }}", listed(n, zero)),
        ),
        (
            "struct pattern",
            format!("match 1 {{ S {{ {} }} => 1, _ => 0 }}", listed(n, name)),
        ),
        (
            "perform arguments",
            format!("perform Print!({})", listed(n, zero)),
        ),
        (
            "handler clauses",
            format!("handler {{ {} }}", listed(n, |i| format!("E{i}!(k) -> 1"))),
        ),
        (
            "clause parameters",
            format!("handler {{ E!({}) -> 1 }}", listed(n, name)),
        ),
    ];
    let mut wrong = Vec::new();
    for (label, source) in &cases {
        let outcome = std::panic::catch_unwind(|| run_js(source));
        match outcome {
            Ok(Err(JSError::SyntaxError(error))) if error.message.contains("65535") => {}
            Ok(Err(error)) => wrong.push(format!("{label}: {error}")),
            Ok(Ok(value)) => wrong.push(format!("{label}: accepted, got {value:?}")),
            Err(_) => wrong.push(format!("{label}: panicked")),
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn underscore_parameters_may_repeat() {
    assert_eq!(run_js("let f = |_, _| 1; f(2, 3)").unwrap(), JSValue::Int(1));
    assert_eq!(
        run_js("effect A(x: i64, y: i64) -> i64; handle { perform A!(1, 2) } with { A!(_, _, k) -> k(7) }").unwrap(),
        JSValue::Int(7)
    );
}

#[test]
fn parenthesized_expressions_may_start_with_a_name() {
    for source in [
        "let x = 1; (x + 1) * 2 == 4",
        "let x = 3; (x) == 3",
        "let f = |a| a; (f(2)) == 2",
        "let f = |a: i64, b: i64| a - b; f(5, 2) == 3",
    ] {
        assert_eq!(run_js(source).unwrap(), JSValue::Bool(true), "{source}");
    }
}

#[test]
fn underscore_cannot_be_read() {
    for source in ["fn f(_: i64, _: i64) -> i64 { _ } f(1, 2)", "let _ = 1; _ + 1"] {
        match run_js(source) {
            Err(JSError::SyntaxError(error)) => assert!(
                error.message.contains("`_`"),
                "{source}: {}",
                error.message
            ),
            other => panic!("{source}: expected a syntax error, got {other:?}"),
        }
    }
    assert_eq!(run_js("let _ = 1; 2 == 2").unwrap(), JSValue::Bool(true));
}

#[test]
fn a_list_of_65535_entries_still_parses() {
    let n = OVER_LIST_LIMIT - 1;
    let array = format!("[{}].len() == 65535", listed(n, |_| "0".to_string()));
    assert_eq!(run_js(&array).unwrap(), JSValue::Bool(true));
}
