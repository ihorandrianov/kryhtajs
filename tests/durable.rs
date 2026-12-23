//! Runs that are interrupted and go on.

#[path = "common/storage.rs"]
mod storage_double;

use std::time::Duration;

use storage_double::{MemoryStorage, shared};
use vuzol::{DurableStorage, HostValue, JSValue, RunOutcome, Runtime};

const LOG: &str = "log";

/// Takes several slices of the default quantum.
const SEVERAL_SLICES: &str = "let mut i = 0; while i < 10000 { i = i + 1; } i";

/// A fresh runtime that will record its run.
fn recording(storage: &MemoryStorage) -> Runtime {
    let mut runtime = Runtime::with_storage(shared(storage.clone()));
    runtime.grant("Ask").unwrap();
    runtime.record_to(LOG).unwrap();
    runtime
}

/// Records `source` and answers every `Ask` with 1. Out of memory, it gets twice
/// as much. With `pause`, it asks for a pause before every entry into the
/// scheduler. Returns the log and the pauses.
fn log_of(source: &str, memory: Option<u64>, pause: bool) -> (Vec<u8>, usize) {
    let storage = MemoryStorage::default();
    let mut runtime = recording(&storage);
    runtime.set_quantum(1_000).unwrap();
    runtime.set_memory_limit(memory).unwrap();
    let handle = runtime.pause_handle();
    let request = || {
        if pause {
            handle.request();
        }
    };

    let mut pauses = 0;
    request();
    let mut outcome = runtime.eval_hosted(source).unwrap();
    loop {
        let next = match outcome {
            RunOutcome::Done(_) => return (storage.get(LOG).unwrap(), pauses),
            RunOutcome::Paused => {
                pauses += 1;
                request();
                runtime.resume_paused()
            }
            RunOutcome::Pending(calls) => {
                for call in &calls {
                    runtime.resume_with(call.id, HostValue::Int(1)).unwrap();
                }
                request();
                runtime.run_hosted_continue()
            }
            RunOutcome::OutOfMemory { limit, .. } => {
                runtime.raise_memory_limit(limit * 2).unwrap();
                request();
                runtime.run_hosted_continue()
            }
            RunOutcome::OutOfFuel { .. } => panic!("there is no fuel limit"),
        };
        outcome = next.unwrap();
    }
}

#[test]
fn a_pause_leaves_no_trace_in_the_log() {
    let source = "
        host effect Ask(n: i64) -> i64;
        let mut total = 0;
        fn count() -> () {
            let mut i = 0;
            while i < 30000 { total = total + 1; i = i + 1; }
        }
        fn work() -> () / {Ask} {
            count();
            total = total + perform Ask!(total);
            count();
        }
        let child = perform Fork!(work);
        work();
        perform Join!(child);
        total";
    let (plain, _) = log_of(source, None, false);
    let (paused, pauses) = log_of(source, None, true);
    assert!(pauses >= 5, "{pauses} pauses");
    assert!(plain == paused, "the logs differ");
}

#[test]
fn a_pause_does_not_move_the_turns_under_memory_pressure() {
    // The last slice inside `crowd` ends with `big` in use. The first `Gc!` ends
    // the next one, so the second shows whether a pause changed what is held.
    // How soon memory runs short then decides the turns of the fibers, which
    // `total` shows.
    let source = "
        host effect Ask(n: i64) -> i64;
        let mut total = 0;
        fn crowd() -> i64 {
            let big: Vec<i64> = [];
            let mut i = 0;
            while i < 2000 { big.push(i); i = i + 1; }
            big.len()
        }
        fn count() -> () / {Ask} {
            let mut i = 0;
            while i < 2000 { total = total + 1; i = i + 1; }
            perform Ask!(total);
        }
        crowd();
        perform Gc!();
        perform Gc!();
        let child = perform Fork!(count);
        count();
        perform Join!(child);
        total";
    // With 30,000, the run also stops because it is out of memory.
    for limit in [30_000, 60_000] {
        let (plain, _) = log_of(source, Some(limit), false);
        let (paused, pauses) = log_of(source, Some(limit), true);
        assert!(pauses >= 5, "{pauses} pauses");
        assert!(plain == paused, "the logs differ with {limit}");
    }
}

#[test]
fn a_pause_stops_a_loop_without_an_end() {
    let mut runtime = Runtime::new();
    let handle = runtime.pause_handle();
    let host = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(20));
        handle.request();
    });
    let outcome = runtime.eval_hosted("while true {}").unwrap();
    host.join().unwrap();
    assert!(matches!(outcome, RunOutcome::Paused), "{outcome:?}");
    assert!(runtime.is_paused());
}

#[test]
fn a_pause_asked_for_while_waiting_is_forgotten() {
    let mut runtime = Runtime::new();
    runtime.grant("Ask").unwrap();
    let source = format!("host effect Ask(n: i64) -> i64; perform Ask!(1); {SEVERAL_SLICES}");
    runtime.eval_hosted(&source).unwrap();

    runtime.pause_handle().request();
    let outcome = runtime.run_hosted_continue().unwrap();
    let RunOutcome::Pending(calls) = outcome else {
        panic!("expected Pending, got {outcome:?}");
    };
    assert!(!runtime.is_paused());
    let error = runtime.resume_paused().unwrap_err().to_string();
    assert!(
        error.contains("resume_paused: the run is not paused"),
        "{error}"
    );

    runtime.resume_with(calls[0].id, HostValue::Int(1)).unwrap();
    let outcome = runtime.run_hosted_continue().unwrap();
    assert!(
        matches!(outcome, RunOutcome::Done(JSValue::Int(10_000))),
        "{outcome:?}"
    );
}

#[test]
fn a_request_does_not_outlive_a_crash() {
    for continues in [false, true] {
        let mut runtime = Runtime::new();
        let handle = runtime.pause_handle();
        handle.request();
        runtime.eval_hosted("let z = 0; 10 / z").unwrap_err();
        if continues {
            handle.request();
            runtime.run_hosted_continue().unwrap_err();
        }
        let outcome = runtime.eval_hosted(SEVERAL_SLICES).unwrap();
        assert!(
            matches!(outcome, RunOutcome::Done(JSValue::Int(10_000))),
            "{outcome:?}"
        );
    }
}

#[test]
fn a_paused_run_takes_no_answer() {
    let storage = MemoryStorage::default();
    let mut runtime = recording(&storage);
    let handle = runtime.pause_handle();
    handle.request();
    let mut outcome = runtime
        .eval_hosted(
            "host effect Ask(n: i64) -> i64;
             perform Fork!(|| perform Ask!(7));
             while true {}",
        )
        .unwrap();
    // The slices of the `Fork!`, of the loop and of the child.
    for _ in 0..2 {
        assert!(matches!(outcome, RunOutcome::Paused), "{outcome:?}");
        assert!(runtime.waiting().is_empty());
        handle.request();
        outcome = runtime.resume_paused().unwrap();
    }
    assert!(matches!(outcome, RunOutcome::Paused), "{outcome:?}");
    let waiting = runtime.waiting();
    assert_eq!(waiting.len(), 1);
    assert_eq!(waiting[0].args, [HostValue::Int(7)]);

    let log = storage.get(LOG).unwrap();
    let error = runtime
        .resume_with(waiting[0].id, HostValue::Int(1))
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("resume_with: the run is paused; answer when it waits for the host"),
        "{error}"
    );
    let error = runtime.run_hosted_continue().unwrap_err().to_string();
    assert!(
        error.contains("run_hosted_continue: the run is paused; use resume_paused"),
        "{error}"
    );
    assert_eq!(runtime.waiting().len(), 1);
    assert!(runtime.is_paused());
    assert!(storage.get(LOG).unwrap() == log, "the log changed");
}

#[test]
fn a_paused_run_takes_no_fuel_or_memory() {
    let storage = MemoryStorage::default();
    let mut runtime = recording(&storage);
    runtime.set_quantum(100).unwrap();
    runtime.set_fuel(Some(300)).unwrap();
    runtime.set_memory_limit(Some(1_000_000)).unwrap();
    let handle = runtime.pause_handle();
    handle.request();
    let mut outcome = runtime.eval_hosted("while true {}").unwrap();
    for _ in 0..2 {
        assert!(matches!(outcome, RunOutcome::Paused), "{outcome:?}");
        handle.request();
        outcome = runtime.resume_paused().unwrap();
    }
    assert!(matches!(outcome, RunOutcome::Paused), "{outcome:?}");

    let log = storage.get(LOG).unwrap();
    let error = runtime.add_fuel(100).unwrap_err().to_string();
    assert!(
        error.contains("add_fuel: the run is paused; use resume_paused first"),
        "{error}"
    );
    let error = runtime
        .raise_memory_limit(2_000_000)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("raise_memory_limit: the run is paused; use resume_paused first"),
        "{error}"
    );
    assert!(storage.get(LOG).unwrap() == log, "the log changed");

    let outcome = runtime.resume_paused().unwrap();
    assert!(
        matches!(outcome, RunOutcome::OutOfFuel { spent: 300 }),
        "{outcome:?}"
    );
    runtime.add_fuel(100).unwrap();
    let outcome = runtime.run_hosted_continue().unwrap();
    assert!(
        matches!(outcome, RunOutcome::OutOfFuel { spent: 400 }),
        "{outcome:?}"
    );

    let (_, replayed) = Runtime::resume_from_log_with_storage(shared(storage), LOG).unwrap();
    assert!(
        matches!(replayed, RunOutcome::OutOfFuel { spent: 400 }),
        "{replayed:?}"
    );
}

#[test]
fn a_paused_run_survives_a_snapshot() {
    let storage = MemoryStorage::default();
    let mut runtime = Runtime::with_storage(shared(storage.clone()));
    runtime.pause_handle().request();
    let outcome = runtime.eval_hosted(SEVERAL_SLICES).unwrap();
    assert!(matches!(outcome, RunOutcome::Paused), "{outcome:?}");
    runtime.snapshot("paused").unwrap();

    let mut restored = Runtime::load_snapshot(shared(storage), "paused").unwrap();
    assert!(restored.is_paused());
    let outcome = restored.resume_paused().unwrap();
    assert!(
        matches!(outcome, RunOutcome::Done(JSValue::Int(10_000))),
        "{outcome:?}"
    );
    assert!(!restored.is_paused());
}

#[test]
fn a_new_program_forgets_the_paused_one() {
    let mut runtime = Runtime::new();
    runtime.grant("Ask").unwrap();
    let handle = runtime.pause_handle();
    handle.request();
    let error = runtime.eval("while true {}").unwrap_err().to_string();
    assert!(error.contains("eval_hosted"), "{error}");
    assert!(runtime.is_paused());
    assert_eq!(runtime.eval("1 + 1").unwrap(), JSValue::Int(2));
    assert!(!runtime.is_paused());

    handle.request();
    let outcome = runtime.eval_hosted("while true {}").unwrap();
    assert!(matches!(outcome, RunOutcome::Paused), "{outcome:?}");
    let outcome = runtime
        .eval_hosted("host effect Ask(n: i64) -> i64; perform Ask!(1)")
        .unwrap();
    let RunOutcome::Pending(calls) = outcome else {
        panic!("expected Pending, got {outcome:?}");
    };
    runtime.resume_with(calls[0].id, HostValue::Int(5)).unwrap();
    let outcome = runtime.run_hosted_continue().unwrap();
    assert!(
        matches!(outcome, RunOutcome::Done(JSValue::Int(5))),
        "{outcome:?}"
    );
}
