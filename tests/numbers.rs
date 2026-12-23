//! `i64` and `f64` as programs and embedders observe them.

use vuzol::{HostValue, JSError, JSValue, PendingCall, Result, RunOutcome, Runtime};

/// 2^53 + 1, the first integer an `f64` cannot hold.
const PAST_F64: i64 = 9_007_199_254_740_993;
/// Values that lose their identity if any layer narrows an `i64`, passes it
/// through an `f64`, or turns a whole `f64` into an `i64`.
const FRAGILE: [HostValue; 4] = [
    HostValue::Int(PAST_F64),
    HostValue::Int(i64::MAX),
    HostValue::Int(i64::MIN),
    HostValue::Float(2.0),
];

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

fn done_as_host(runtime: &Runtime, outcome: RunOutcome) -> HostValue {
    vuzol::host::to_host_value(&runtime.interpreter, done(outcome)).unwrap()
}

fn done(outcome: RunOutcome) -> JSValue {
    let RunOutcome::Done(value) = outcome else {
        panic!("expected the run to finish, got {outcome:?}");
    };
    value
}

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

const ECHO: &str = "host effect Ask() -> i64; host effect Echo(n: i64) -> ();
    let n = perform Ask!(); perform Echo!(n); n";

#[test]
fn numbers_cross_the_host_boundary_unchanged() {
    for n in FRAGILE {
        let mut runtime = granted("Ask");
        runtime.grant("Echo").unwrap();
        let first = runtime.eval_hosted(ECHO).unwrap();
        let second = answer(&mut runtime, first, n.clone());
        assert_eq!(pending(second.clone()).args, vec![n.clone()]);
        let last = answer(&mut runtime, second, HostValue::Unit);
        assert_eq!(done_as_host(&runtime, last), n);
    }
}

#[test]
fn numbers_survive_a_snapshot() {
    for n in FRAGILE {
        let mut runtime = granted("Ask");
        runtime.grant("Echo").unwrap();
        let first = runtime.eval_hosted(ECHO).unwrap();
        answer(&mut runtime, first, n.clone());

        let bytes = vuzol::snapshot::write_runtime(&runtime, &runtime.ready_queue);
        let mut restored = Runtime::from_snapshot(&bytes).unwrap();
        let second = restored.run_resumed().unwrap();
        assert_eq!(pending(second.clone()).args, vec![n.clone()]);
        let last = answer(&mut restored, second, HostValue::Unit);
        assert_eq!(done_as_host(&restored, last), n);
    }
}

#[test]
fn number_literals_survive_a_snapshot() {
    let source = "host effect Ask() -> i64;
                  let n = perform Ask!();
                  match n { 9007199254740992 => 1, 9007199254740993 => 2, _ => 3 }";
    let mut runtime = granted("Ask");
    runtime.eval_hosted(source).unwrap();

    let bytes = vuzol::snapshot::write_runtime(&runtime, &runtime.ready_queue);
    let mut restored = Runtime::from_snapshot(&bytes).unwrap();
    let call = restored.run_resumed().unwrap();
    let last = answer(&mut restored, call, HostValue::Int(PAST_F64));
    assert_eq!(done(last), JSValue::Int(2));
}

#[test]
fn numbers_survive_record_and_replay() {
    let log = temp_file("wide.vlog");
    for n in FRAGILE {
        let mut runtime = granted("Ask");
        runtime.grant("Echo").unwrap();
        runtime.record_to(&log).unwrap();
        let first = runtime.eval_hosted(ECHO).unwrap();
        let second = answer(&mut runtime, first, n.clone());
        let last = answer(&mut runtime, second, HostValue::Unit);
        assert_eq!(done_as_host(&runtime, last), n);

        let (replayed, outcome) = Runtime::resume_from_log(&log).unwrap();
        assert_eq!(done_as_host(&replayed, outcome), n);
    }
    std::fs::remove_file(&log).ok();
}

#[test]
fn snapshots_and_logs_of_earlier_versions_are_unsupported() {
    let mut runtime = Runtime::new();
    let mut bytes = vuzol::snapshot::write_runtime(&runtime, &runtime.ready_queue);
    // 10 is from before i64, 11 from before the Rust-shaped syntax.
    for version in [10, 11] {
        bytes[4] = version;
        let error = Runtime::from_snapshot(&bytes).err().unwrap().to_string();
        assert!(
            error.contains(&format!("unsupported version {version}")),
            "{error}"
        );
    }

    let log = temp_file("old.vlog");
    runtime.record_to(&log).unwrap();
    runtime.eval_hosted("1").unwrap();
    let mut bytes = std::fs::read(&log).unwrap();
    for version in [7, 8] {
        bytes[4] = version;
        std::fs::write(&log, &bytes).unwrap();
        let error = Runtime::resume_from_log(&log).err().unwrap().to_string();
        assert!(
            error.contains(&format!("unsupported version {version}")),
            "{error}"
        );
    }
    std::fs::remove_file(&log).ok();
}

#[test]
fn a_fiber_id_past_u32_names_no_fiber() {
    let source = "host effect Ask() -> i64; let id = perform Ask!(); perform Fork!(|| 7); perform Join!(id)";
    // Both truncate to fiber 1, which is the forked child.
    for id in [1 + (1_i64 << 32), 1 - (1_i64 << 32)] {
        let mut runtime = granted("Ask");
        let call = pending(runtime.eval_hosted(source).unwrap());
        runtime.resume_with(call.id, HostValue::Int(id)).unwrap();
        let fate = done(runtime.run_hosted_continue().unwrap());
        let fate = runtime.interpreter.to_string(fate);
        assert!(fate.contains("was joined before"), "{id}: {fate}");
    }
}

#[test]
fn fuel_past_u32_is_carved_whole() {
    let fuel = 1_i64 << 40;
    let source = "host effect Ask() -> i64;\n\
                  let fuel = perform Ask!();\n\
                  let f = perform ForkWith!(|| 7, ForkOptions { fuel: Option::Some(fuel) });\n\
                  match perform Join!(f) { Result::Ok(v) => v, Result::Err(_) => -1 }";
    let run = |budget: u64| {
        let mut runtime = granted("Ask");
        runtime.set_fuel(Some(budget)).unwrap();
        let call = pending(runtime.eval_hosted(source).unwrap());
        runtime.resume_with(call.id, HostValue::Int(fuel)).unwrap();
        runtime.run_hosted_continue()
    };
    assert_eq!(done(run(1 << 41).unwrap()), JSValue::Int(7));
    let error = run(1 << 39).unwrap_err().to_string();
    assert!(
        error.contains("insufficient fuel (requested 1099511627776"),
        "{error}"
    );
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
        "match 1 { 9223372036854775808 => 1, _ => 0 }",
        "match 1 { 99999999999999999999999999 => 1, _ => 0 }",
    ]);
}

#[test]
fn a_literal_with_a_point_is_an_f64() {
    assert_eq!(eval("1.0"), JSValue::Float(1.0));
    assert_eq!(eval("0.0"), JSValue::Float(0.0));
    assert_eq!(
        eval("9007199254740993.0"),
        JSValue::Float(9_007_199_254_740_992.0)
    );
}

#[test]
fn float_literals_round_to_the_nearest_f64() {
    assert_eq!(eval("0.3"), JSValue::Float(0.3));
    assert_eq!(eval("1.005"), JSValue::Float(1.005));
    assert_eq!(
        eval("123456789.987654321"),
        JSValue::Float(123_456_789.987_654_321)
    );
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
        .eval_hosted("host effect Ask() -> i64; perform Ask!(); 9007199254740993")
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
    for (value, expected) in [
        (f64::NAN, "NaN does not fit i64"),
        (f64::INFINITY, "Infinity does not fit i64"),
        (f64::NEG_INFINITY, "-Infinity does not fit i64"),
    ] {
        let mut runtime = granted("Ask");
        let call = pending(runtime.eval_hosted("host effect Ask() -> f64; perform Ask!() as i64").unwrap());
        runtime
            .resume_with(call.id, HostValue::Float(value))
            .unwrap();
        let error = runtime.run_hosted_continue().unwrap_err().to_string();
        assert!(error.contains(expected), "{value}: {error}");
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
    assert_eq!(eval("let f = || 3; f() as f64"), JSValue::Float(3.0));
}

#[test]
fn a_cast_names_i64_or_f64() {
    assert_syntax_errors(&["1 as", "1 as i32", "1 as string", "1 as 2", "let as = 1;"]);
    assert_eq!(eval("let i64 = 1; let f64 = 2; i64 + f64"), JSValue::Int(3));
}

#[test]
fn a_cast_waiting_on_its_operand_survives_a_snapshot() {
    let mut runtime = granted("Ask");
    runtime.eval_hosted("host effect Ask() -> f64; perform Ask!() as i64 as f64").unwrap();
    let bytes = vuzol::snapshot::write_runtime(&runtime, &runtime.ready_queue);
    let mut restored = Runtime::from_snapshot(&bytes).unwrap();
    let call = restored.run_resumed().unwrap();
    let last = answer(&mut restored, call, HostValue::Float(2.75));
    assert_eq!(done(last), JSValue::Float(2.0));
}

#[test]
fn i64_arithmetic_is_exact() {
    assert_eq!(eval("9007199254740992 + 1"), JSValue::Int(PAST_F64));
    assert_eq!(eval("9007199254740994 - 1"), JSValue::Int(PAST_F64));
    assert_eq!(eval("3002399751580331 * 3"), JSValue::Int(PAST_F64));
    assert_eq!(eval("9007199254740993 % 9007199254740992"), JSValue::Int(1));
    assert_eq!(eval("-(9007199254740993)"), JSValue::Int(-PAST_F64));
    assert_eq!(
        eval("9007199254740993 > 9007199254740992"),
        JSValue::Bool(true)
    );
    assert_eq!(
        eval("9007199254740993 == 9007199254740992"),
        JSValue::Bool(false)
    );
}

#[test]
fn i64_division_truncates_toward_zero() {
    for (source, expected) in [
        ("7 / 2", 3),
        ("-7 / 2", -3),
        ("7 / -2", -3),
        ("7 % 2", 1),
        ("-7 % 2", -1),
        ("7 % -2", 1),
    ] {
        assert_eq!(eval(source), JSValue::Int(expected), "{source}");
    }
}

#[test]
fn i64_overflow_faults() {
    assert_faults(&[
        (
            "9223372036854775807 + 1",
            "i64 overflow in 9223372036854775807 + 1",
        ),
        (
            "-9223372036854775808 - 1",
            "i64 overflow in -9223372036854775808 - 1",
        ),
        ("4611686018427387904 * 2", "i64 overflow"),
        ("-9223372036854775808 / -1", "i64 overflow"),
        ("-9223372036854775808 % -1", "i64 overflow"),
        (
            "-(-9223372036854775808)",
            "i64 overflow in -(-9223372036854775808)",
        ),
        ("let mut n = 9223372036854775807; n = n + 1", "i64 overflow"),
        ("let mut n = -9223372036854775808; n = n - 1", "i64 overflow"),
    ]);
}

#[test]
fn i64_division_by_zero_faults() {
    assert_faults(&[
        ("1 / 0", "division by zero in 1 / 0"),
        ("1 % 0", "division by zero in 1 % 0"),
        ("-9223372036854775808 / 0", "division by zero"),
    ]);
}

#[test]
fn f64_arithmetic_stays_f64() {
    for (source, expected) in [
        ("1.0 + 1.0", 2.0),
        ("3.0 - 3.0", 0.0),
        ("0.5 * 4.0", 2.0),
        ("4.0 / 2.0", 2.0),
        ("6.0 % 4.0", 2.0),
        ("Math::pow(2.0, 10.0)", 1024.0),
        ("-(2.0)", -2.0),
    ] {
        assert_eq!(eval(source), JSValue::Float(expected), "{source}");
    }
}

#[test]
fn f64_arithmetic_follows_ieee_754() {
    assert_eq!(eval("1.0 / 0.0"), JSValue::Float(f64::INFINITY));
    assert_eq!(eval("1.0 / -0.0"), JSValue::Float(f64::NEG_INFINITY));
    for source in ["0.0 / 0.0", "1.0 % 0.0"] {
        let JSValue::Float(value) = eval(source) else {
            panic!("{source}: expected an f64");
        };
        assert!(value.is_nan(), "{source}: {value}");
    }
    for (source, expected) in [
        ("let nan = 0.0 / 0.0; nan == nan", false),
        ("let nan = 0.0 / 0.0; nan != nan", true),
        ("let nan = 0.0 / 0.0; nan < 1.0 || nan >= 1.0", false),
        ("0.0 == -0.0", true),
    ] {
        assert_eq!(eval(source), JSValue::Bool(expected), "{source}");
    }
}

#[test]
fn i64_and_f64_operands_do_not_mix() {
    let both_orders = [("1", "2.0", "i64", "f64"), ("1.0", "2", "f64", "i64")];
    for (left, right, left_kind, right_kind) in both_orders {
        assert_faults(&[(
            &format!("{left} + {right}"),
            &format!("cannot add {left_kind} and {right_kind}"),
        )]);
        for op in ["-", "*", "/", "%"] {
            assert_faults(&[(
                &format!("{left} {op} {right}"),
                &format!("`{op}` takes two i64 or two f64, got {left_kind} and {right_kind}"),
            )]);
        }
        for op in ["==", "!=", "<", "<=", ">", ">="] {
            assert_faults(&[(
                &format!("{left} {op} {right}"),
                &format!("cannot compare {left_kind} with {right_kind}"),
            )]);
        }
    }
}

#[test]
fn power_takes_f64_only() {
    assert_faults(&[
        ("Math::pow(2, 3)", "`Math::pow` takes f64 arguments, got i64"),
        ("Math::pow(2.0, 3)", "`Math::pow` takes f64 arguments, got i64"),
        ("Math::pow(2, 3.0)", "`Math::pow` takes f64 arguments, got i64"),
    ]);
}

#[test]
fn math_functions_take_and_return_f64() {
    for (source, expected) in [
        ("Math::floor(2.5)", 2.0),
        ("Math::ceil(1.5)", 2.0),
        ("Math::round(2.5)", 3.0),
        ("Math::round(-2.5)", -2.0),
        ("Math::round(-0.5)", 0.0),
        ("Math::round(0.49999999999999994)", 0.0),
        ("Math::round(4503599627370497.0)", 4503599627370497.0),
        ("Math::trunc(-2.5)", -2.0),
        ("Math::abs(-2.0)", 2.0),
        ("Math::sqrt(9.0)", 3.0),
        ("Math::pow(2.0, 3.0)", 8.0),
        ("Math::min(1.0, 2.0)", 1.0),
        ("Math::max(1.0, 2.0)", 2.0),
        ("Math::sign(-2.5)", -1.0),
        ("Math::sign(0.0)", 0.0),
        ("Math::exp(0.0)", 1.0),
    ] {
        assert_eq!(eval(source), JSValue::Float(expected), "{source}");
    }
    assert_faults(&[
        ("Math::floor(5)", "`Math::floor` takes f64 arguments, got i64"),
        (
            "Math::max(1.0, 2)",
            "`Math::max` takes f64 arguments, got i64",
        ),
    ]);
}

#[test]
fn a_number_pattern_matches_only_its_own_kind() {
    for (source, expected) in [
        ("match 1 { 1.0 => 10, 1 => 20 }", 20),
        ("match 1.0 { 1 => 10, 1.0 => 20 }", 20),
        ("match 1.0 { 1 => 10, _ => 30 }", 30),
        (
            "match 9007199254740993 { 9007199254740992 => 10, _ => 30 }",
            30,
        ),
    ] {
        assert_eq!(eval(source), JSValue::Int(expected), "{source}");
    }
}

#[test]
fn an_array_index_is_an_i64_in_range() {
    assert_faults(&[
        ("[7][0.0]", "array index must be an i64, got f64"),
        (
            "let a = [7]; a[1.0] = 8",
            "array index must be an i64, got f64",
        ),
        ("[7][4294967296]", "index 4294967296 is out of range"),
        (
            "[7][-9223372036854775808]",
            "index -9223372036854775808 is out of range",
        ),
        (
            "let a = [7]; a[9223372036854775807] = 8",
            "index 9223372036854775807 is out of range",
        ),
    ]);
}

#[test]
fn fuel_and_fiber_ids_are_i64() {
    assert_faults(&[
        (
            "perform ForkWith!(|| 1, ForkOptions { fuel: Option::Some(5000.0) })",
            "`fuel` must be an `Option` of an i64 that is not negative",
        ),
        (
            "perform ForkWith!(|| 1, ForkOptions { fuel: Option::Some(-1) })",
            "`fuel` must be an `Option` of an i64 that is not negative",
        ),
        ("perform Join!(1.0)", "expected fiber id"),
    ]);
}
