//! What `Fork!`, `ForkWith!`, `Join!` and `Snapshot!` take and answer.

use vuzol::{HostValue, RunOutcome, Runtime};

fn printed(source: &str) -> String {
    let mut runtime = Runtime::new();
    let value = runtime
        .eval(source)
        .unwrap_or_else(|error| panic!("{source}: {error}"));
    runtime.interpreter.to_string(value)
}

fn fault(source: &str) -> String {
    match Runtime::new().eval(source) {
        Ok(value) => panic!("{source}: expected a fault, got {value:?}"),
        Err(error) => error.to_string(),
    }
}

/// The fate of a fiber that runs `body`, when it ends before the `Join!` and
/// when the `Join!` waits for it.
fn fates(body: &str) -> [String; 2] {
    let fork = format!(
        "struct Slot {{ mut item: Option<i64> }} let f = perform Fork!(|| {{ {body} }});"
    );
    [
        printed(&format!("{fork} perform Join!(f)")),
        printed(&format!(
            "{fork} perform Join!(perform Fork!(|| 0)); perform Join!(f)"
        )),
    ]
}

#[test]
fn join_answers_what_the_fiber_returned() {
    assert_eq!(fates("40 + 2"), ["Result::Ok(42)", "Result::Ok(42)"]);
    assert_eq!(
        printed(
            "match perform Join!(perform Fork!(|| 7)) { Result::Ok(v) => v, Result::Err(_) => 0 }"
        ),
        "7"
    );
}

#[test]
fn join_answers_the_fault_that_ended_the_fiber() {
    for (body, expected) in [
        ("1 / 0", "Fault::DivisionByZero"),
        ("9223372036854775807 + 1", "Fault::Overflow"),
        ("1e300 as i64", "Fault::InvalidCast"),
        ("[1][1]", "Fault::IndexOutOfBounds"),
        (
            "let slot = Slot { item: Option::None };
             match slot {
                 Slot { item: Option::Some(n) } => n,
                 _ if { slot.item = Option::Some(1); false } => 0,
                 Slot { item: Option::None } => 0,
             }",
            "Fault::NoMatch",
        ),
        ("nobody", "Fault::Internal(\"unknown name `nobody`\")"),
    ] {
        let expected = format!("Result::Err({expected})");
        assert_eq!(fates(body), [expected.clone(), expected], "{body}");
    }
}

#[test]
fn every_fiber_that_waits_gets_the_fate() {
    assert_eq!(
        printed(
            "let f = perform Fork!(|| { perform Join!(perform Fork!(|| 0)); 1 / 0 });
             let a = perform Fork!(|| perform Join!(f));
             let b = perform Fork!(|| perform Join!(f));
             (perform Join!(a), perform Join!(b))"
        ),
        "(Result::Ok(Result::Err(Fault::DivisionByZero)), \
          Result::Ok(Result::Err(Fault::DivisionByZero)))"
    );
}

#[test]
fn fork_with_limits_the_fuel_of_a_fiber() {
    let fate = |options: &str| {
        printed(&format!(
            "let f = perform ForkWith!(|| {{ let mut i = 0; while i < 100 {{ i = i + 1; }} i }}, {options});
             perform Join!(f)"
        ))
    };
    assert_eq!(
        fate("ForkOptions { fuel: Option::Some(50) }"),
        "Result::Err(Fault::OutOfFuel)"
    );
    assert_eq!(
        fate("ForkOptions { fuel: Option::Some(50000) }"),
        "Result::Ok(100)"
    );
    assert_eq!(
        fate("ForkOptions { fuel: Option::None }"),
        "Result::Ok(100)"
    );
}

#[test]
fn a_wrong_fork_is_a_fault() {
    for (source, expected) in [
        ("perform Fork!()", "`Fork!` takes 1 argument, got 0"),
        ("perform Fork!(|| 1, 2)", "`Fork!` takes 1 argument, got 2"),
        ("perform Fork!(1)", "Fork: expected function"),
        (
            "perform ForkWith!(|| 1)",
            "`ForkWith!` takes 2 arguments, got 1",
        ),
        (
            "perform ForkWith!(1, ForkOptions { fuel: Option::None })",
            "ForkWith: expected function",
        ),
        (
            "perform ForkWith!(|| 1, 5)",
            "ForkWith: the options must be a `ForkOptions`, got i64",
        ),
        (
            "struct Other { fuel: i64 } perform ForkWith!(|| 1, Other { fuel: 5 })",
            "ForkWith: the options must be a `ForkOptions`, got Other",
        ),
        (
            "perform ForkWith!(|| 1, ForkOptions { fuel: 5 })",
            "ForkWith: `fuel` must be an `Option` of an i64 that is not negative",
        ),
        (
            "perform ForkWith!(|| 1, ForkOptions { fuel: Option::Some(-1) })",
            "ForkWith: `fuel` must be an `Option` of an i64 that is not negative",
        ),
    ] {
        assert_eq!(fault(source), expected, "{source}");
    }
}

#[test]
fn a_fork_with_that_waits_for_its_fuel_survives_a_snapshot() {
    let mut runtime = Runtime::new();
    runtime.grant("Ask").unwrap();
    let outcome = runtime
        .eval_hosted(
            "host effect Ask() -> i64;
             let f = perform ForkWith!(|| { while true {} }, ForkOptions { fuel: Option::Some(perform Ask!()) });
             perform Join!(f)",
        )
        .unwrap();
    let RunOutcome::Pending(calls) = outcome else {
        panic!("{outcome:?}");
    };
    let bytes = vuzol::snapshot::write_runtime(&runtime, &runtime.ready_queue);
    let mut runtime = Runtime::from_snapshot(&bytes).unwrap();
    runtime
        .resume_with(calls[0].id, HostValue::Int(30))
        .unwrap();
    let RunOutcome::Done(value) = runtime.run_hosted_continue().unwrap() else {
        panic!("the program did not finish");
    };
    assert_eq!(
        runtime.interpreter.to_string(value),
        "Result::Err(Fault::OutOfFuel)"
    );
}

#[test]
fn a_snapshot_says_on_which_side_of_it_the_run_is() {
    let path = std::env::temp_dir().join(format!("vuzol-state-{}.snap", std::process::id()));
    let mut runtime = Runtime::new();
    let first = runtime
        .eval(&format!("perform Snapshot!(\"{}\")", path.display()))
        .unwrap();
    assert_eq!(runtime.interpreter.to_string(first), "SnapshotState::Saved");
    let mut restored = Runtime::from_snapshot(&std::fs::read(&path).unwrap()).unwrap();
    let RunOutcome::Done(second) = restored.run_resumed().unwrap() else {
        panic!("the restored run did not finish");
    };
    assert_eq!(
        restored.interpreter.to_string(second),
        "SnapshotState::Restored"
    );
    std::fs::remove_file(&path).unwrap();
}

/// What `Join!` answers for a fiber that is not there.
const GONE: &str =
    "Result::Err(Fault::Internal(\"Join: this fiber was joined before, or its program ended\"))";

#[test]
fn a_fiber_that_was_joined_is_gone() {
    assert_eq!(
        printed(
            "let f = perform Fork!(|| 1); let first = perform Join!(f); (first, perform Join!(f))"
        ),
        format!("(Result::Ok(1), {GONE})")
    );
    assert_eq!(
        printed(
            "struct Task { name: str, fiber: Fiber<i64> }
             let task = Task { name: \"a\", fiber: perform Fork!(|| 1) };
             let all = [task.fiber, perform Fork!(|| 2), task.fiber];
             let mut fates = [];
             for fiber in all { fates.push(perform Join!(fiber)); }
             fates"
        ),
        format!("[Result::Ok(1), Result::Ok(2), {GONE}]")
    );
}

#[test]
fn a_fiber_of_an_earlier_program_is_gone() {
    let mut runtime = Runtime::new();
    runtime
        .eval("let old = perform Fork!(|| \"text\");")
        .unwrap();
    let value = runtime
        .eval("let new = perform Fork!(|| 1); (perform Join!(old), perform Join!(new))")
        .unwrap();
    assert_eq!(
        runtime.interpreter.to_string(value),
        format!("({GONE}, Result::Ok(1))")
    );
}

/// The program would wait for good.
#[test]
fn a_join_that_closes_a_circle_answers_a_fault() {
    let circle =
        "Result::Err(Fault::Internal(\"Join: this fiber waits for the one that joins it\"))";
    let slot = "struct Slot { mut fiber: Option<Fiber<()>>, mut fate: Option<Result<(), Fault>> }
         fn wait(slot: Slot) / {Join} {
             match slot.fiber {
                 Option::Some(fiber) => { slot.fate = Option::Some(perform Join!(fiber)); },
                 Option::None => (),
             }
         }";
    assert_eq!(
        printed(&format!(
            "{slot} let own = Slot {{ fiber: Option::None, fate: Option::None }};
             own.fiber = Option::Some(perform Fork!(|| wait(own)));
             wait(Slot {{ fiber: own.fiber, fate: Option::None }});
             own.fate"
        )),
        format!("Option::Some({circle})")
    );
    // The third one closes it.
    assert_eq!(
        printed(&format!(
            "{slot} let slots = [
                 Slot {{ fiber: Option::None, fate: Option::None }},
                 Slot {{ fiber: Option::None, fate: Option::None }},
                 Slot {{ fiber: Option::None, fate: Option::None }},
             ];
             let fibers = [
                 perform Fork!(|| wait(slots[0])),
                 perform Fork!(|| wait(slots[1])),
                 perform Fork!(|| wait(slots[2])),
             ];
             slots[0].fiber = Option::Some(fibers[1]);
             slots[1].fiber = Option::Some(fibers[2]);
             slots[2].fiber = Option::Some(fibers[0]);
             perform Join!(perform Fork!(|| ()));
             perform Join!(perform Fork!(|| ()));
             (slots[0].fate, slots[1].fate, slots[2].fate)"
        )),
        format!("(Option::Some(Result::Ok(())), Option::Some(Result::Ok(())), Option::Some({circle}))")
    );
}

#[test]
fn a_run_that_faulted_does_not_go_on() {
    let mut runtime = Runtime::new();
    let source = "let mut seen = 0; seen = 1 / 0; seen = 5;";
    let fault = runtime.eval_hosted(source).unwrap_err().to_string();
    assert!(fault.contains("division by zero"), "{fault}");
    assert_eq!(
        runtime.run_hosted_continue().unwrap_err().to_string(),
        fault
    );
    let value = runtime.eval("seen").unwrap();
    assert_eq!(runtime.interpreter.to_string(value), "0");
}
