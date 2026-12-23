//! Every way to run a program checks it first. A program that is refused
//! does nothing.

use vuzol::typecheck::diagnostics::{Code, Rejection};
use vuzol::{HostValue, JSError, JSValue, RunOutcome, Runtime};

fn rejection<T: std::fmt::Debug>(result: vuzol::Result<T>) -> Rejection {
    match result {
        Err(JSError::Rejected(rejection)) => *rejection,
        other => panic!("expected a rejection, got {other:?}"),
    }
}

/// The code, the marked text and the label of each diagnostic.
fn summaries(rejection: &Rejection, source: &str) -> Vec<String> {
    let diagnostics = rejection.diagnostics().iter();
    diagnostics
        .map(|diagnostic| {
            let marked = diagnostic.primary.span.text(source);
            format!("{} <{marked}> {}", diagnostic.code, diagnostic.primary.text)
        })
        .collect()
}

fn granting(names: &[&str]) -> Runtime {
    let mut runtime = Runtime::new();
    for name in names {
        runtime.grant(name).unwrap();
    }
    runtime
}

#[test]
fn a_program_with_a_mistake_does_not_run_at_all() {
    let source = "let made = 1; perform Fork!(|| 1); made + true";
    let mut runtime = Runtime::new();
    for result in [
        runtime.eval(source).map(|_| ()),
        runtime.eval_hosted(source).map(|_| ()),
    ] {
        assert_eq!(
            summaries(&rejection(result), source),
            ["E0308 <true> expected `i64`, found `bool`"]
        );
    }
    assert_eq!(runtime.fiber_count(), 0);
    let unknown = rejection(runtime.eval("made"));
    assert_eq!(unknown.diagnostics()[0].code, Code::UnknownName);
}

#[test]
fn a_rejection_prints_with_the_source_and_an_underline() {
    let rejection = rejection(Runtime::new().eval("let n = 1;\nn + true"));
    assert_eq!(
        rejection.render("job.vzl"),
        "error[E0308]: mismatched types
 --> job.vzl:2:5
  |
2 | n + true
  | -   ^^^^ expected `i64`, found `bool`
  | |
  | expected because of this value
"
    );
    let shown = JSError::Rejected(Box::new(rejection)).to_string();
    assert!(shown.contains("2 | n + true\n"), "{shown}");
}

/// Every error names its line, so a program with many errors on one long line
/// must not print that line for each of them.
#[test]
fn a_program_with_many_mistakes_prints_the_first_ones() {
    let source = format!("[{}0]", "a, ".repeat(20_000));
    let rejection = rejection(Runtime::new().eval(&source));
    assert_eq!(rejection.diagnostics().len(), 20_000);
    let shown = rejection.render("job.vzl");
    assert!(shown.len() < 100_000, "{}", shown.len());
    assert!(shown.ends_with("more errors\n"), "{shown}");
}

#[test]
fn a_program_can_be_checked_without_running_it() {
    let runtime = Runtime::new();
    let warnings = runtime
        .check("host effect Ask() -> i64; match perform Ask!() { _ => 1, 2 => 3 }")
        .unwrap();
    assert_eq!(warnings.len(), 1);
    assert_eq!(warnings[0].code, Code::UnreachableArm);
    rejection(runtime.check("1 + true"));
}

#[test]
fn a_program_needs_a_grant_for_each_host_effect_before_it_starts() {
    let source = "host effect Ask() -> i64; host effect Tell(n: i64);
                  let made = 1; perform Tell!(perform Ask!())";
    let mut runtime = granting(&["Tell"]);
    let refused = rejection(runtime.eval_hosted(source));
    assert_eq!(
        summaries(&refused, source),
        ["E0413 <perform Ask!()> this needs the host effect `Ask`, which is not granted"]
    );
    assert_eq!(runtime.fiber_count(), 0);
    // Not even its declarations stay.
    runtime.eval("effect Ask(); 0").unwrap();
}

#[test]
fn eval_grants_nothing() {
    let source = "host effect Ask() -> i64; perform Ask!()";
    let refused = rejection(granting(&["Ask"]).eval(source));
    assert_eq!(refused.diagnostics()[0].code, Code::NotGranted);
    assert!(refused.diagnostics()[0].help[0].contains("eval_hosted"));
}

#[test]
fn a_program_needs_the_host_effects_of_its_fibers() {
    let ask = "host effect Ask() -> i64;";
    for (rest, marked) in [
        ("perform Fork!(|| perform Ask!()); 0", "perform Ask!()"),
        (
            "fn ask() -> i64 / {Ask} { perform Ask!() } perform Fork!(ask); 0",
            "Fork",
        ),
        // The fiber starts at the root, so the handler is not around it.
        (
            "handle { perform Fork!(|| perform Ask!()); 0 } with { Ask!(resume) -> resume(1) }",
            "perform Ask!()",
        ),
        // A fork that never runs counts too.
        (
            "fn never() / {Fork} { perform Fork!(|| perform Ask!()); } 0",
            "perform Ask!()",
        ),
    ] {
        let source = format!("{ask} {rest}");
        let refused = rejection(Runtime::new().eval_hosted(&source));
        assert_eq!(
            summaries(&refused, &source),
            [format!(
                "E0413 <{marked}> this needs the host effect `Ask`, which is not granted"
            )],
            "{source}"
        );
        granting(&["Ask"]).eval_hosted(&source).unwrap();
    }
}

#[test]
fn a_program_without_a_host_effect_needs_no_grant() {
    for source in [
        "host effect Ask() -> i64; fn later() -> i64 / {Ask} { perform Ask!() } 1",
        "host effect Ask() -> i64; handle { perform Ask!() } with { Ask!(resume) -> resume(1) }",
    ] {
        assert_eq!(Runtime::new().eval(source).unwrap(), JSValue::Int(1));
    }
}

#[test]
fn a_call_of_an_earlier_function_needs_its_host_effects() {
    let mut runtime = Runtime::new();
    runtime
        .eval("host effect Ask() -> i64; fn ask() -> i64 / {Ask} { perform Ask!() }")
        .unwrap();
    let refused = rejection(runtime.eval_hosted("1 + ask()"));
    assert_eq!(summaries(&refused, "1 + ask()").len(), 1);
    runtime.grant("Ask").unwrap();
    let outcome = runtime.eval_hosted("1 + ask()").unwrap();
    assert!(matches!(outcome, RunOutcome::Pending(_)));
}

#[test]
fn a_built_in_effect_cannot_be_granted() {
    let mut runtime = Runtime::new();
    for name in ["Print", "Fork", "Join", "Gc", "Snapshot", "ForkWith"] {
        let error = runtime.grant(name).unwrap_err().to_string();
        assert!(error.contains(name), "{error}");
    }
    assert_eq!(runtime.eval("perform Gc!(); 1").unwrap(), JSValue::Int(1));
}

#[test]
fn a_recorded_run_that_is_refused_writes_no_log() {
    let dir = std::env::temp_dir().join(format!("vuzol_checking_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let log = dir.join("refused.vlog");
    let mut runtime = Runtime::new();
    runtime.record_to(log.to_str().unwrap()).unwrap();
    rejection(runtime.eval_hosted("1 + true"));
    assert!(!log.exists());

    // The recording is still armed, for the next program.
    runtime.eval("1").unwrap_err();
    runtime.eval_hosted("1 + 1").unwrap();
    assert!(log.exists());
    let (_, outcome) = Runtime::resume_from_log(log.to_str().unwrap()).unwrap();
    assert!(matches!(outcome, RunOutcome::Done(JSValue::Int(2))));
    std::fs::remove_dir_all(&dir).unwrap();
}

fn pending(runtime: &mut Runtime, source: &str) -> vuzol::CallId {
    match runtime.eval_hosted(source).unwrap() {
        RunOutcome::Pending(calls) => calls[0].id,
        other => panic!("{source}: {other:?}"),
    }
}

#[test]
fn a_host_answer_has_the_declared_type() {
    use HostValue::{Array, Bool, Int, Str, Unit};
    let named = |name: &str, value| HostValue::Struct {
        name: name.to_string(),
        fields: vec![("item".to_string(), value)],
    };
    for (ty, right, wrong, message) in [
        ("i64", Int(1), Bool(true), "expected `i64`, found a bool"),
        ("()", Unit, Int(1), "expected `()`, found an i64"),
        (
            "f64",
            HostValue::Float(1.0),
            Int(1),
            "expected `f64`, found an i64",
        ),
        (
            "Vec<str>",
            Array(vec![Str("a".to_string())]),
            Array(vec![Str("a".to_string()), Int(2)]),
            "at `[1]`: expected `str`, found an i64",
        ),
        (
            "(i64, bool)",
            HostValue::Tuple(vec![Int(1), Bool(true)]),
            HostValue::Tuple(vec![Int(1)]),
            "expected `(i64, bool)`, found a tuple of 1",
        ),
        (
            "Boxed<Boxed<i64>>",
            named("Boxed", named("Boxed", Int(1))),
            named("Boxed", named("Boxed", Bool(true))),
            "at `.item.item`: expected `i64`, found a bool",
        ),
        (
            "Boxed<i64>",
            named("Boxed", Int(1)),
            named("Other", Int(1)),
            "expected `Boxed<i64>`, found the struct `Other`",
        ),
    ] {
        let mut runtime = granting(&["Ask"]);
        let source = format!(
            "struct Boxed<T> {{ item: T }} struct Other {{ item: i64 }}
             host effect Ask() -> {ty}; let answer = perform Ask!(); 7"
        );
        let id = pending(&mut runtime, &source);
        let error = runtime.resume_with(id, wrong).unwrap_err().to_string();
        assert_eq!(error, format!("host answer to `Ask!`: {message}"), "{ty}");
        // The call still waits.
        runtime.resume_with(id, right).unwrap();
        let outcome = runtime.run_hosted_continue().unwrap();
        assert!(matches!(outcome, RunOutcome::Done(JSValue::Int(7))), "{ty}");
    }
}

#[test]
fn a_wrong_host_answer_does_not_reach_the_log() {
    let dir = std::env::temp_dir().join(format!("vuzol_answers_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let log = dir.join("answers.vlog");
    let mut runtime = granting(&["Ask"]);
    runtime.record_to(log.to_str().unwrap()).unwrap();
    let id = pending(&mut runtime, "host effect Ask() -> i64; perform Ask!()");
    let before = std::fs::read(&log).unwrap();
    runtime.resume_with(id, HostValue::Bool(true)).unwrap_err();
    assert_eq!(std::fs::read(&log).unwrap(), before);
    runtime.resume_with(id, HostValue::Int(5)).unwrap();
    drop(runtime);

    let (_, outcome) = Runtime::resume_from_log(log.to_str().unwrap()).unwrap();
    assert!(matches!(outcome, RunOutcome::Done(JSValue::Int(5))));
    std::fs::remove_dir_all(&dir).unwrap();
}
