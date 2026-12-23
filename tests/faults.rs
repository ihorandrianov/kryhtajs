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

/// Every value has an arm, but the second guard changes the value after the
/// first arm refused it.
const EVADES_EVERY_ARM: &str = "struct Slot { mut item: Option<i64> }
    let slot = Slot { item: Option::None };
    match slot {
        Slot { item: Option::Some(n) } => n,
        _ if { slot.item = Option::Some(1); false } => 0,
        Slot { item: Option::None } => 0,
    }";

#[test]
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
        (EVADES_EVERY_ARM, FaultKind::NoMatch),
        (
            "perform ForkWith!(|| 1, ForkOptions { fuel: Option::Some(-1) })",
            FaultKind::Internal,
        ),
    ] {
        assert_eq!(kind_of(source), expected, "{source}");
    }
}

#[test]
fn a_fiber_that_runs_dry_is_out_of_fuel() {
    let mut runtime = Runtime::new();
    runtime
        .eval("perform ForkWith!(|| { while true {} }, ForkOptions { fuel: Option::Some(50) }); 0")
        .unwrap();
    assert_eq!(
        failure(&runtime),
        (FaultKind::OutOfFuel, "out_of_fuel".to_string())
    );
}

#[test]
fn a_failure_keeps_its_kind_and_text_in_a_snapshot() {
    for (body, expected, text) in [
        ("1 / 0", FaultKind::DivisionByZero, "division by zero in 1 / 0"),
        (
            "perform ForkWith!(|| 1, ForkOptions { fuel: Option::Some(-1) })",
            FaultKind::Internal,
            "ForkWith: `fuel` must be an `Option` of an i64 that is not negative",
        ),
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
