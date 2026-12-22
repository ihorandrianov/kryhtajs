//! What went wrong in a run, as far as a program can tell it apart.

use vuzol::error::FaultKind;
use vuzol::runtime::FiberStatus;
use vuzol::{RunOutcome, Runtime};

fn kind_of(source: &str) -> FaultKind {
    match Runtime::new().eval(source) {
        Ok(value) => panic!("{source}: expected a fault, got {value:?}"),
        Err(error) => error.fault_kind(),
    }
}

/// The kind and the text of the one failed fiber.
fn failure(runtime: &Runtime) -> (FaultKind, String) {
    runtime
        .fibers
        .iter()
        .find_map(|fiber| match &fiber.status {
            FiberStatus::Failed(error) => Some((error.fault_kind(), error.to_string())),
            _ => None,
        })
        .expect("a failed fiber")
}

#[test]
#[ignore = "the next commit"]
fn a_fault_carries_its_kind() {
    for (source, expected) in [
        ("1 / 0", FaultKind::DivisionByZero),
        ("1 % 0", FaultKind::DivisionByZero),
        ("9223372036854775807 + 1", FaultKind::Overflow),
        ("-9223372036854775808 / -1", FaultKind::Overflow),
        ("let x = -9223372036854775808; -x", FaultKind::Overflow),
        ("1e300 as i64", FaultKind::InvalidCast),
        ("[1][1]", FaultKind::IndexOutOfBounds),
        ("let xs = [1]; xs[-1] = 2;", FaultKind::IndexOutOfBounds),
        ("match 1 { 2 => 3 }", FaultKind::NoMatch),
        ("1 + true", FaultKind::Internal),
        ("nobody", FaultKind::Internal),
    ] {
        assert_eq!(kind_of(source), expected, "{source}");
    }
}

#[test]
#[ignore = "the next commit"]
fn a_fiber_that_runs_dry_is_out_of_fuel() {
    let mut runtime = Runtime::new();
    runtime
        .eval("perform Fork!(|| { while true {} }, { fuel: 50 }); 0")
        .unwrap();
    assert_eq!(
        failure(&runtime),
        (FaultKind::OutOfFuel, "out_of_fuel".to_string())
    );
}

#[test]
#[ignore = "the next commit"]
fn a_failure_keeps_its_kind_and_text_in_a_snapshot() {
    for (body, expected, text) in [
        ("1 / 0", FaultKind::DivisionByZero, "division by zero in 1 / 0"),
        ("nobody", FaultKind::Internal, "unknown name `nobody`"),
    ] {
        let mut runtime = Runtime::new();
        let outcome = runtime
            .eval_hosted(&format!("perform Fork!(|| {body}); 0"))
            .unwrap();
        assert!(matches!(outcome, RunOutcome::Done(_)), "{outcome:?}");
        let bytes = vuzol::snapshot::write_runtime(&runtime, &runtime.ready_queue);
        let restored = Runtime::from_snapshot(&bytes).unwrap();
        assert_eq!(failure(&restored), (expected, text.to_string()));
    }
}
