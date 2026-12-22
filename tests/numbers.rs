//! `i64` and `f64` as programs and embedders observe them.

use vuzol::{HostValue, JSError, JSValue, PendingCall, Result, RunOutcome, Runtime};

/// 2^53 + 1, the first integer an `f64` cannot hold.
const PAST_F64: i64 = 9_007_199_254_740_993;
const WIDE: [i64; 3] = [PAST_F64, i64::MAX, i64::MIN];

fn run(source: &str) -> Result<JSValue> {
    Runtime::new().eval(source)
}

fn eval(source: &str) -> JSValue {
    run(source).unwrap_or_else(|error| panic!("{source}: {error}"))
}

fn assert_syntax_errors(sources: &[&str]) {
    for source in sources {
        let result = run(source);
        assert!(
            matches!(result, Err(JSError::SyntaxError(_))),
            "{source}: expected a syntax error, got {result:?}"
        );
    }
}

fn assert_faults(cases: &[(&str, &str)]) {
    for (source, expected) in cases {
        let message = match run(source) {
            Ok(value) => panic!("{source}: expected a fault, got {value:?}"),
            Err(error) => error.to_string(),
        };
        assert!(
            message.contains(expected),
            "{source}: expected `{expected}`, got `{message}`"
        );
    }
}

fn granted(effect: &str) -> Runtime {
    let mut runtime = Runtime::new();
    runtime.grant(effect).unwrap();
    runtime
}

fn pending(outcome: RunOutcome) -> PendingCall {
    let RunOutcome::Pending(mut calls) = outcome else {
        panic!("expected a pending host call, got {outcome:?}");
    };
    assert_eq!(calls.len(), 1, "{calls:?}");
    calls.remove(0)
}

fn done(outcome: RunOutcome) -> JSValue {
    let RunOutcome::Done(value) = outcome else {
        panic!("expected the run to finish, got {outcome:?}");
    };
    value
}

/// Answers the one pending call and runs on.
fn answer(runtime: &mut Runtime, outcome: RunOutcome, value: HostValue) -> RunOutcome {
    runtime.resume_with(pending(outcome).id, value).unwrap();
    runtime.run_hosted_continue().unwrap()
}

fn temp_file(name: &str) -> String {
    std::env::temp_dir()
        .join(format!("vuzol_numbers_{}_{name}", std::process::id()))
        .to_string_lossy()
        .to_string()
}

const ECHO: &str = "let n = perform Ask!(); perform Ask!(n); n";

#[test]
fn wide_integers_cross_the_host_boundary_unchanged() {
    for n in WIDE {
        let mut runtime = granted("Ask");
        let first = runtime.eval_hosted(ECHO).unwrap();
        let second = answer(&mut runtime, first, HostValue::Int(n));
        assert_eq!(pending(second.clone()).args, vec![HostValue::Int(n)]);
        let last = answer(&mut runtime, second, HostValue::Unit);
        assert_eq!(done(last), JSValue::Int(n));
    }
}

#[test]
fn wide_integers_survive_a_snapshot() {
    for n in WIDE {
        let mut runtime = granted("Ask");
        let first = runtime.eval_hosted(ECHO).unwrap();
        answer(&mut runtime, first, HostValue::Int(n));

        let bytes = vuzol::snapshot::write_runtime(&runtime, &runtime.ready_queue);
        let mut restored = Runtime::from_snapshot(&bytes).unwrap();
        let second = restored.run_resumed().unwrap();
        assert_eq!(pending(second.clone()).args, vec![HostValue::Int(n)]);
        let last = answer(&mut restored, second, HostValue::Unit);
        assert_eq!(done(last), JSValue::Int(n));
    }
}

#[test]
fn wide_integers_survive_record_and_replay() {
    let log = temp_file("wide.vlog");
    for n in WIDE {
        let mut runtime = granted("Ask");
        runtime.record_to(&log).unwrap();
        let first = runtime.eval_hosted(ECHO).unwrap();
        let second = answer(&mut runtime, first, HostValue::Int(n));
        let last = answer(&mut runtime, second, HostValue::Unit);
        assert_eq!(done(last), JSValue::Int(n));

        let (_, replayed) = Runtime::resume_from_log(&log).unwrap();
        assert_eq!(done(replayed), JSValue::Int(n));
    }
    std::fs::remove_file(&log).ok();
}

#[test]
fn snapshots_and_logs_from_before_i64_are_unsupported() {
    let mut runtime = Runtime::new();
    let mut bytes = vuzol::snapshot::write_runtime(&runtime, &runtime.ready_queue);
    bytes[4] = 10;
    let error = Runtime::from_snapshot(&bytes).err().unwrap().to_string();
    assert!(error.contains("unsupported version 10"), "{error}");

    let log = temp_file("old.vlog");
    runtime.record_to(&log).unwrap();
    runtime.eval_hosted("1").unwrap();
    let mut bytes = std::fs::read(&log).unwrap();
    bytes[4] = 7;
    std::fs::write(&log, &bytes).unwrap();
    let error = Runtime::resume_from_log(&log).err().unwrap().to_string();
    std::fs::remove_file(&log).ok();
    assert!(error.contains("unsupported version 7"), "{error}");
}

#[test]
fn a_fiber_id_past_u32_names_no_fiber() {
    let source = "let id = perform Ask!(); perform Fork!(() => 7); perform Join!(id)";
    // Both truncate to fiber 1, which is the forked child.
    for id in [1 + (1_i64 << 32), 1 - (1_i64 << 32)] {
        let mut runtime = granted("Ask");
        let call = pending(runtime.eval_hosted(source).unwrap());
        runtime.resume_with(call.id, HostValue::Int(id)).unwrap();
        let error = runtime.run_hosted_continue().unwrap_err().to_string();
        assert!(error.contains("fiber not found"), "{id}: {error}");
    }
}

#[test]
fn fuel_past_u32_is_carved_whole() {
    let fuel = 1_i64 << 40;
    let source = "let fuel = perform Ask!();\n\
                  let f = perform Fork!(() => 7, { fuel: fuel });\n\
                  let r = perform Join!(f);\n\
                  r.ok";
    let run = |budget: u64| {
        let mut runtime = granted("Ask");
        runtime.set_fuel(Some(budget)).unwrap();
        let call = pending(runtime.eval_hosted(source).unwrap());
        runtime.resume_with(call.id, HostValue::Int(fuel)).unwrap();
        runtime.run_hosted_continue()
    };
    assert_eq!(done(run(1 << 41).unwrap()), JSValue::Int(7));
    let error = run(1 << 39).unwrap_err().to_string();
    assert!(error.contains("insufficient fuel (requested 1099511627776"), "{error}");
}

#[test]
fn integer_literals_are_exact_i64() {
    assert_eq!(eval("0"), JSValue::Int(0));
    assert_eq!(eval("9007199254740993"), JSValue::Int(PAST_F64));
    assert_eq!(eval("9223372036854775807"), JSValue::Int(i64::MAX));
}

#[test]
fn i64_min_is_written_with_its_minus_sign() {
    assert_eq!(eval("-9223372036854775808"), JSValue::Int(i64::MIN));
    assert_eq!(eval("- 9223372036854775808"), JSValue::Int(i64::MIN));
    let error = run("-9223372036854775808[0]").unwrap_err().to_string();
    assert!(error.contains("cannot index"), "{error}");
}

#[test]
fn integer_literals_out_of_range_are_syntax_errors() {
    assert_syntax_errors(&[
        "9223372036854775808",
        "1 - 9223372036854775808",
        "-(9223372036854775808)",
        "-9223372036854775809",
        "99999999999999999999999999",
        "match (1) { 9223372036854775808 => 1, _ => 0 }",
        "match (1) { 99999999999999999999999999 => 1, _ => 0 }",
    ]);
}

#[test]
fn a_literal_with_a_point_is_an_f64() {
    assert_eq!(eval("1.0"), JSValue::Float(1.0));
    assert_eq!(eval("0.0"), JSValue::Float(0.0));
    assert_eq!(eval("9007199254740993.0"), JSValue::Float(9_007_199_254_740_992.0));
}

#[test]
fn float_literals_round_to_the_nearest_f64() {
    assert_eq!(eval("0.3"), JSValue::Float(0.3));
    assert_eq!(eval("1.005"), JSValue::Float(1.005));
    assert_eq!(eval("123456789.987654321"), JSValue::Float(123_456_789.987_654_321));
}

#[test]
fn a_float_literal_too_large_for_f64_is_a_syntax_error() {
    assert_syntax_errors(&[&format!("{}.0", "9".repeat(400))]);
}

#[test]
fn a_float_literal_needs_a_digit_on_both_sides_of_the_point() {
    assert_syntax_errors(&["1.", "1.;", "let x = 1. + 2.0;", ".5", "1..2"]);
}

#[test]
fn a_wide_literal_survives_a_snapshot() {
    let mut runtime = granted("Ask");
    runtime
        .eval_hosted("perform Ask!(); 9007199254740993")
        .unwrap();
    let bytes = vuzol::snapshot::write_runtime(&runtime, &runtime.ready_queue);
    let mut restored = Runtime::from_snapshot(&bytes).unwrap();
    let call = restored.run_resumed().unwrap();
    let last = answer(&mut restored, call, HostValue::Unit);
    assert_eq!(done(last), JSValue::Int(PAST_F64));
}

#[test]
fn a_cast_converts_between_the_number_kinds() {
    assert_eq!(eval("7 as f64"), JSValue::Float(7.0));
    assert_eq!(eval("7.0 as i64"), JSValue::Int(7));
    assert_eq!(eval("7 as i64"), JSValue::Int(7));
    assert_eq!(eval("7.5 as f64"), JSValue::Float(7.5));
    assert_eq!(
        eval("9007199254740993 as f64"),
        JSValue::Float(9_007_199_254_740_992.0)
    );
}

#[test]
fn casting_to_i64_truncates_toward_zero() {
    assert_eq!(eval("2.9 as i64"), JSValue::Int(2));
    assert_eq!(eval("-2.9 as i64"), JSValue::Int(-2));
    assert_eq!(eval("-0.5 as i64"), JSValue::Int(0));
}

#[test]
fn casting_to_i64_faults_outside_its_range() {
    // 2^63 is the first f64 past i64::MAX. -2^63 is i64::MIN and fits.
    assert_eq!(
        eval("-9223372036854775808.0 as i64"),
        JSValue::Int(i64::MIN)
    );
    assert_eq!(
        eval("9223372036854774784.0 as i64"),
        JSValue::Int(9_223_372_036_854_774_784)
    );
    assert_faults(&[
        ("9223372036854775808.0 as i64", "does not fit i64"),
        ("9223372036854775807 as f64 as i64", "does not fit i64"),
        ("-9223372036854777856.0 as i64", "does not fit i64"),
    ]);
}

#[test]
fn casting_nan_and_infinity_to_i64_faults() {
    for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let mut runtime = granted("Ask");
        let call = pending(runtime.eval_hosted("perform Ask!() as i64").unwrap());
        runtime.resume_with(call.id, HostValue::Float(value)).unwrap();
        let error = runtime.run_hosted_continue().unwrap_err().to_string();
        assert!(error.contains("does not fit i64"), "{value}: {error}");
    }
}

#[test]
fn a_cast_takes_a_number() {
    assert_faults(&[
        ("\"7\" as i64", "`as i64` takes a number, got string"),
        ("true as f64", "`as f64` takes a number, got boolean"),
        ("() as i64", "`as i64` takes a number, got unit"),
    ]);
}

#[test]
fn a_cast_binds_tighter_than_multiplication_and_looser_than_unary() {
    assert_eq!(eval("0.5 * 3 as f64"), JSValue::Float(1.5));
    assert_eq!(eval("7.9 * 1.5 as i64 as f64"), JSValue::Float(7.9));
    assert_eq!(eval("-1.5 as i64"), JSValue::Int(-1));
    assert_eq!(eval("let a = [1.5]; a[0] as i64 + 1"), JSValue::Int(2));
    assert_eq!(eval("let f = () => 3; f() as f64"), JSValue::Float(3.0));
}

#[test]
fn a_cast_names_i64_or_f64() {
    assert_syntax_errors(&["1 as", "1 as i32", "1 as string", "1 as 2", "let as = 1;"]);
    assert_eq!(eval("let i64 = 1; let f64 = 2; i64 + f64"), JSValue::Int(3));
}

#[test]
fn a_cast_waiting_on_its_operand_survives_a_snapshot() {
    let mut runtime = granted("Ask");
    runtime.eval_hosted("perform Ask!() as i64 as f64").unwrap();
    let bytes = vuzol::snapshot::write_runtime(&runtime, &runtime.ready_queue);
    let mut restored = Runtime::from_snapshot(&bytes).unwrap();
    let call = restored.run_resumed().unwrap();
    let last = answer(&mut restored, call, HostValue::Float(2.75));
    assert_eq!(done(last), JSValue::Float(2.0));
}
