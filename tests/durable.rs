//! Runs that are interrupted and go on.

#[path = "common/storage.rs"]
mod storage_double;

use std::time::Duration;

use storage_double::{MemoryStorage, shared};
use vuzol::error::FaultKind;
use vuzol::{DurableStorage, HostValue, JSError, JSValue, RunOutcome, Runtime};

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

/// Crashes once its `Ask` is answered with 1.
const CRASHING: &str = "host effect Ask(n: i64) -> i64; let n = perform Ask!(1); 10 / (n - 1)";

/// Runs `source` and answers every `Ask` with 1.
fn run_to_the_end(runtime: &mut Runtime, source: &str) -> Result<JSValue, JSError> {
    let mut outcome = runtime.eval_hosted(source)?;
    loop {
        let calls = match outcome {
            RunOutcome::Done(value) => return Ok(value),
            RunOutcome::Pending(calls) => calls,
            other => panic!("{other:?}"),
        };
        for call in calls {
            runtime.resume_with(call.id, HostValue::Int(1)).unwrap();
        }
        outcome = runtime.run_hosted_continue()?;
    }
}

fn replayed(storage: &MemoryStorage) -> Result<RunOutcome, JSError> {
    Runtime::resume_from_log_with_storage(shared(storage.clone()), LOG).map(|(_, outcome)| outcome)
}

fn position(log: &[u8], text: &str) -> Option<usize> {
    log.windows(text.len())
        .position(|part| part == text.as_bytes())
}

#[track_caller]
fn assert_divides_by_zero(error: &JSError) {
    assert_eq!(error.fault_kind(), FaultKind::DivisionByZero, "{error}");
    assert_eq!(error.to_string(), "division by zero in 10 / 0");
}

#[test]
fn a_crash_is_the_last_event_of_the_log() {
    let storage = MemoryStorage::default();
    let error = run_to_the_end(&mut recording(&storage), CRASHING).unwrap_err();
    assert_divides_by_zero(&error);
    let log = storage.get(LOG).unwrap();
    assert!(
        log.ends_with(b"division by zero in 10 / 0"),
        "no crash in the log"
    );

    // The log is complete, so a replay only reads it.
    *storage.puts_left.lock().unwrap() = Some(0);
    assert_divides_by_zero(&replayed(&storage).unwrap_err());
    assert!(storage.get(LOG).unwrap() == log, "the log changed");
}

#[test]
fn a_changed_crash_is_a_divergence() {
    let storage = MemoryStorage::default();
    run_to_the_end(&mut recording(&storage), CRASHING).unwrap_err();
    let mut log = storage.get(LOG).unwrap();
    let message = position(&log, "division by zero").expect("a recorded message");
    log[message] = b'D';
    storage.put(LOG, &log).unwrap();
    let error = replayed(&storage).unwrap_err().to_string();
    assert!(error.contains("replay diverged"), "{error}");
}

#[test]
fn a_failed_child_is_no_crash() {
    let storage = MemoryStorage::default();
    let mut runtime = recording(&storage);
    let source = "
        let child = perform Fork!(|| { let z = 0; 10 / z });
        match perform Join!(child) {
            Result::Err(Fault::DivisionByZero) => 5,
            _ => 0,
        }";
    assert_eq!(
        run_to_the_end(&mut runtime, source).unwrap(),
        JSValue::Int(5)
    );
    assert!(runtime.crash().is_none());
    let log = storage.get(LOG).unwrap();
    assert_eq!(position(&log, "division by zero"), None);
    let outcome = replayed(&storage).unwrap();
    assert!(
        matches!(outcome, RunOutcome::Done(JSValue::Int(5))),
        "{outcome:?}"
    );
}

#[test]
fn a_crash_shows_even_if_the_log_cannot_be_written() {
    let source = "let z = 0; 10 / z";
    let storage = MemoryStorage::default();
    // The header.
    *storage.puts_left.lock().unwrap() = Some(1);
    let mut runtime = recording(&storage);
    let error = runtime.eval_hosted(source).unwrap_err();
    assert_eq!(error.fault_kind(), FaultKind::DivisionByZero);
    let text = error.to_string();
    assert!(text.contains("division by zero"), "{text}");
    assert!(text.contains("cannot append to"), "{text}");
    assert_divides_by_zero(runtime.crash().unwrap());

    // The storage works again. The crash gets into the log once, and alone.
    *storage.puts_left.lock().unwrap() = None;
    let healthy = MemoryStorage::default();
    recording(&healthy).eval_hosted(source).unwrap_err();
    for _ in 0..2 {
        assert_divides_by_zero(&runtime.run_hosted_continue().unwrap_err());
        assert!(
            storage.get(LOG).unwrap() == healthy.get(LOG).unwrap(),
            "the logs differ"
        );
    }
}

#[test]
fn a_log_that_cannot_be_created_is_no_crash() {
    let storage = MemoryStorage::default();
    *storage.puts_left.lock().unwrap() = Some(0);
    let mut runtime = recording(&storage);
    let error = runtime.eval_hosted("let z = 0; 10 / z").unwrap_err();
    assert!(error.to_string().contains("cannot create log"), "{error}");
    assert!(runtime.crash().is_none());
}

#[test]
fn a_program_snapshot_that_cannot_be_stored_is_no_crash() {
    let storage = MemoryStorage::default();
    // The header.
    *storage.puts_left.lock().unwrap() = Some(1);
    let mut runtime = recording(&storage);
    let error = runtime
        .eval_hosted("perform Snapshot!(\"x\"); 7")
        .unwrap_err();
    assert_eq!(error.fault_kind(), FaultKind::HostError, "{error}");
    assert!(runtime.crash().is_none());

    *storage.puts_left.lock().unwrap() = None;
    let log = storage.get(LOG).unwrap();
    let error = runtime.run_hosted_continue().unwrap_err();
    assert_eq!(error.fault_kind(), FaultKind::HostError, "{error}");
    assert!(storage.get(LOG).unwrap() == log, "the log changed");

    let outcome = replayed(&storage).unwrap();
    assert!(
        matches!(outcome, RunOutcome::Done(JSValue::Int(7))),
        "{outcome:?}"
    );
}

#[test]
fn a_replay_adds_the_crash_that_the_log_lacks() {
    let storage = MemoryStorage::default();
    run_to_the_end(&mut recording(&storage), CRASHING).unwrap_err();
    let complete = storage.get(LOG).unwrap();

    let storage = MemoryStorage::default();
    // The header, the answer and the `Continue`.
    *storage.puts_left.lock().unwrap() = Some(3);
    run_to_the_end(&mut recording(&storage), CRASHING).unwrap_err();
    let continued = storage.get(LOG).unwrap();
    let error = replayed(&storage).unwrap_err();
    assert_eq!(error.fault_kind(), FaultKind::DivisionByZero);
    let text = error.to_string();
    assert!(text.contains("division by zero"), "{text}");
    assert!(text.contains("injected put failure"), "{text}");

    let storage = MemoryStorage::default();
    let mut runtime = recording(&storage);
    runtime.eval_hosted(CRASHING).unwrap();
    let call = runtime.waiting()[0].id;
    runtime.resume_with(call, HostValue::Int(1)).unwrap();
    let answered = storage.get(LOG).unwrap();

    let torn = complete[..complete.len() - 1].to_vec();
    for log in [answered, continued, torn] {
        assert!(log.len() < complete.len());
        storage.put(LOG, &log).unwrap();
        assert_divides_by_zero(&replayed(&storage).unwrap_err());
        assert!(storage.get(LOG).unwrap() == complete, "the logs differ");
    }
}

#[test]
fn a_run_whose_program_failed_takes_no_answer() {
    // The storage takes the header, the answer and the `Continue`, then not the
    // file of `Snapshot!`.
    for (end, puts_left) in [
        ("let z = 0; 10 / z", None),
        ("perform Snapshot!(\"x\"); 1", Some(3)),
    ] {
        let storage = MemoryStorage::default();
        *storage.puts_left.lock().unwrap() = puts_left;
        let mut runtime = recording(&storage);
        let source = format!(
            "host effect Ask(n: i64) -> i64;
             perform Fork!(|| perform Ask!(7));
             perform Ask!(1);
             {end}"
        );
        runtime.eval_hosted(&source).unwrap();
        let of_root = runtime.waiting()[0].id;
        runtime.resume_with(of_root, HostValue::Int(1)).unwrap();
        runtime.run_hosted_continue().unwrap_err();
        *storage.puts_left.lock().unwrap() = None;

        let of_child = runtime.waiting()[0].id;
        let log = storage.get(LOG).unwrap();
        let error = runtime
            .resume_with(of_child, HostValue::Int(1))
            .expect_err(end)
            .to_string();
        assert!(
            error.contains("resume_with: the program has failed"),
            "{error}"
        );
        assert!(storage.get(LOG).unwrap() == log, "the log changed");
        match (runtime.crash(), replayed(&storage)) {
            (Some(crash), Err(error)) => assert_eq!(error.to_string(), crash.to_string()),
            // It goes on past the `Snapshot!`, and the child still waits.
            (None, Ok(RunOutcome::Pending(_))) => {}
            (_, other) => panic!("{other:?}"),
        }
    }
}

#[test]
fn a_crash_on_the_last_step_of_the_fuel_takes_no_more() {
    // The step before a failed effect is paid for, so it can use up the fuel.
    let source = "perform ForkWith!(|| 1, ForkOptions { fuel: Option::Some(1000) }); 1";
    for fuel in 1..100 {
        let storage = MemoryStorage::default();
        let mut runtime = recording(&storage);
        runtime.set_fuel(Some(fuel)).unwrap();
        let Err(crash) = runtime.eval_hosted(source) else {
            continue;
        };
        let error = runtime.add_fuel(100).unwrap_err().to_string();
        assert!(
            error.contains("add_fuel: the program has failed"),
            "{error}"
        );
        assert_eq!(
            replayed(&storage).unwrap_err().to_string(),
            crash.to_string()
        );
        return;
    }
    panic!("the program never gets to its `ForkWith!`");
}

#[test]
fn a_crash_survives_a_snapshot() {
    let storage = MemoryStorage::default();
    let mut runtime = Runtime::with_storage(shared(storage.clone()));
    assert!(runtime.crash().is_none());
    runtime.eval("let z = 0; 10 / z").unwrap_err();
    runtime.snapshot("crashed").unwrap();
    let restored = Runtime::load_snapshot(shared(storage), "crashed").unwrap();
    assert_divides_by_zero(restored.crash().unwrap());
}
