//! Runs that are interrupted and go on.

#[path = "common/storage.rs"]
mod storage_double;

use std::time::Duration;

use storage_double::{MemoryStorage, shared};
use vuzol::error::FaultKind;
use vuzol::snapshot::write_runtime;
use vuzol::{DurableStorage, HostValue, JSError, JSValue, ProgramSnapshots, RunOutcome, Runtime};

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

/// Two fibers with several slices before each of their six calls. What they ask
/// shows how they took turns.
const ASKING: &str = "
    host effect Ask(n: i64) -> i64;
    let mut total = 0;
    fn work() -> () / {Ask} {
        let mut round = 0;
        while round < 3 {
            let mut i = 0;
            while i < 300 { total = total + 1; i = i + 1; }
            total = total * 2 + perform Ask!(total);
            round = round + 1;
        }
    }
    let child = perform Fork!(work);
    work();
    perform Join!(child);
    total";

const SNAPSHOT: &str = "snapshot";

/// Goes on in a new runtime, as after a restart of the host.
fn reloaded(mut runtime: Runtime, storage: &MemoryStorage) -> Runtime {
    runtime.snapshot(SNAPSHOT).unwrap();
    Runtime::load_recorded(shared(storage.clone()), SNAPSHOT, LOG).unwrap()
}

#[test]
fn a_restored_run_goes_on_with_its_log() {
    let (plain, _) = log_of(ASKING, None, false);
    let storage = MemoryStorage::default();
    let mut runtime = recording(&storage);
    runtime.set_quantum(1_000).unwrap();
    runtime.eval_hosted(ASKING).unwrap();
    let mut answers = 0;
    loop {
        runtime = reloaded(runtime, &storage);
        for call in runtime.waiting() {
            runtime.resume_with(call.id, HostValue::Int(1)).unwrap();
            answers += 1;
            runtime = reloaded(runtime, &storage);
        }
        match runtime.run_hosted_continue().unwrap() {
            RunOutcome::Pending(_) => {}
            RunOutcome::Done(_) => break,
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(answers, 6);
    assert!(storage.get(LOG).unwrap() == plain, "the logs differ");
    let outcome = replayed(&storage).unwrap();
    assert!(matches!(outcome, RunOutcome::Done(_)), "{outcome:?}");
}

#[test]
fn a_paused_recorded_run_moves_to_another_storage() {
    let (plain, _) = log_of(ASKING, None, false);
    let mut storage = MemoryStorage::default();
    let mut runtime = recording(&storage);
    runtime.set_quantum(1_000).unwrap();
    runtime.pause_handle().request();
    let mut outcome = runtime.eval_hosted(ASKING).unwrap();
    let mut moves = 0;
    loop {
        outcome = match outcome {
            RunOutcome::Paused => {
                runtime.snapshot(SNAPSHOT).unwrap();
                let target = MemoryStorage::default();
                for key in [SNAPSHOT, LOG] {
                    target.put(key, &storage.get(key).unwrap()).unwrap();
                }
                storage = target;
                runtime = Runtime::load_recorded(shared(storage.clone()), SNAPSHOT, LOG).unwrap();
                moves += 1;
                assert!(runtime.is_paused());
                // Also after the last slice, the end is not in the log yet.
                assert!(storage.get(LOG).unwrap().len() < plain.len());
                runtime.pause_handle().request();
                runtime.resume_paused().unwrap()
            }
            RunOutcome::Pending(calls) => {
                for call in calls {
                    runtime.resume_with(call.id, HostValue::Int(1)).unwrap();
                }
                runtime.pause_handle().request();
                runtime.run_hosted_continue().unwrap()
            }
            RunOutcome::Done(_) => break,
            other => panic!("{other:?}"),
        };
    }
    assert!(moves >= 5, "{moves} moves");
    assert!(storage.get(LOG).unwrap() == plain, "the logs differ");
}

/// Loads a snapshot with a log, which must write nothing.
fn loaded(snapshot: &[u8], log: &[u8]) -> Result<Runtime, JSError> {
    let storage = MemoryStorage::default();
    storage.put(SNAPSHOT, snapshot).unwrap();
    storage.put(LOG, log).unwrap();
    *storage.puts_left.lock().unwrap() = Some(1);
    let loaded = Runtime::load_recorded(shared(storage.clone()), SNAPSHOT, LOG);
    assert_eq!(*storage.puts_left.lock().unwrap(), Some(1), "a put");
    assert!(
        storage.get(SNAPSHOT).unwrap() == snapshot,
        "the snapshot changed"
    );
    assert!(storage.get(LOG).unwrap() == log, "the log changed");
    loaded
}

/// Runs a program up to its second call.
fn answered_once(mut runtime: Runtime, answer: i64) -> Runtime {
    let source = "
        host effect Ask(n: i64) -> i64;
        perform Snapshot!(\"own\");
        perform Ask!(1) + perform Ask!(2)";
    runtime.eval_hosted(source).unwrap();
    let call = runtime.waiting()[0].id;
    runtime.resume_with(call, HostValue::Int(answer)).unwrap();
    runtime.run_hosted_continue().unwrap();
    runtime
}

#[test]
fn a_snapshot_needs_its_own_log() {
    const FOREIGN: &str = "does not belong to this log";
    const UNRECORDED: &str = "the run was not being recorded";

    let storage = MemoryStorage::default();
    let mut runtime = answered_once(recording(&storage), 1);
    runtime.snapshot(SNAPSHOT).unwrap();
    let snapshot = storage.get(SNAPSHOT).unwrap();
    let by_program = storage.get("own").unwrap();
    let by_hand = write_runtime(&runtime, &runtime.ready_queue);
    let log = storage.get(LOG).unwrap();
    assert!(loaded(&snapshot, &log).is_ok());

    let call = runtime.waiting()[0].id;
    runtime.resume_with(call, HostValue::Int(1)).unwrap();
    let grown = storage.get(LOG).unwrap();

    let other = MemoryStorage::default();
    answered_once(recording(&other), 2);
    let of_other = other.get(LOG).unwrap();
    assert_eq!(of_other.len(), log.len());

    let mut unrecorded = Runtime::with_storage(shared(other.clone()));
    unrecorded.grant("Ask").unwrap();
    answered_once(unrecorded, 1).snapshot("unrecorded").unwrap();
    let unrecorded = other.get("unrecorded").unwrap();
    recording(&other).snapshot("not started").unwrap();
    let not_started = other.get("not started").unwrap();

    let cut = &log[..log.len() - 1];
    for (case, snapshot, log, expected) in [
        ("the log of another run", &snapshot, &of_other[..], FOREIGN),
        ("a log that has grown", &snapshot, &grown, FOREIGN),
        ("a log that is cut", &snapshot, cut, FOREIGN),
        ("a run without a log", &unrecorded, &log, UNRECORDED),
        ("a run that has not started", &not_started, &log, UNRECORDED),
        ("a snapshot by the program", &by_program, &log, UNRECORDED),
        ("a snapshot by hand", &by_hand, &log, UNRECORDED),
    ] {
        let error = loaded(snapshot, log).err().expect(case).to_string();
        assert!(error.contains(expected), "{case}: {error}");
    }
}

#[test]
fn a_damaged_log_position_is_an_error() {
    let storage = MemoryStorage::default();
    let mut runtime = answered_once(recording(&storage), 1);
    runtime.snapshot(SNAPSHOT).unwrap();
    let snapshot = storage.get(SNAPSHOT).unwrap();
    let log = storage.get(LOG).unwrap();
    // The position is the last field: a bool, the length and the digest.
    for at in snapshot.len() - 17..snapshot.len() {
        assert!(loaded(&snapshot[..at], &log).is_err(), "cut at {at}");
        let mut changed = snapshot.clone();
        changed[at] ^= 1;
        assert!(loaded(&changed, &log).is_err(), "changed at {at}");
    }
}

#[test]
fn a_run_that_is_over_stays_over_after_a_restore() {
    for source in ["1 + 1", CRASHING] {
        let storage = MemoryStorage::default();
        let mut runtime = recording(&storage);
        let end = run_to_the_end(&mut runtime, source).map_err(|error| error.to_string());
        let log = storage.get(LOG).unwrap();
        runtime = reloaded(runtime, &storage);
        assert_eq!(
            runtime.crash().map(JSError::to_string),
            end.as_ref().err().cloned()
        );

        *storage.puts_left.lock().unwrap() = Some(1);
        for _ in 0..2 {
            let again = match runtime.run_hosted_continue() {
                Ok(RunOutcome::Done(value)) => Ok(value),
                Ok(other) => panic!("{other:?}"),
                Err(error) => Err(error.to_string()),
            };
            assert_eq!(again, end);
        }
        assert_eq!(*storage.puts_left.lock().unwrap(), Some(1), "a put");
        assert!(storage.get(LOG).unwrap() == log, "the log changed");
    }
}

#[test]
fn a_snapshot_fits_the_log_after_a_rejected_event() {
    let healthy = MemoryStorage::default();
    run_to_the_end(&mut recording(&healthy), CRASHING).unwrap_err();

    let storage = MemoryStorage::default();
    let mut runtime = recording(&storage);
    runtime.eval_hosted(CRASHING).unwrap();
    let call = runtime.waiting()[0].id;
    *storage.puts_left.lock().unwrap() = Some(0);
    runtime.resume_with(call, HostValue::Int(1)).unwrap_err();
    *storage.puts_left.lock().unwrap() = None;

    runtime = reloaded(runtime, &storage);
    runtime.resume_with(call, HostValue::Int(1)).unwrap();
    assert_divides_by_zero(&runtime.run_hosted_continue().unwrap_err());
    assert!(
        storage.get(LOG).unwrap() == healthy.get(LOG).unwrap(),
        "the logs differ"
    );
}

#[test]
fn a_plain_load_leaves_the_log_alone() {
    let storage = MemoryStorage::default();
    let mut runtime = answered_once(recording(&storage), 1);
    runtime.snapshot(SNAPSHOT).unwrap();
    let log = storage.get(LOG).unwrap();

    let mut restored = Runtime::load_snapshot(shared(storage.clone()), SNAPSHOT).unwrap();
    let call = restored.waiting()[0].id;
    restored.resume_with(call, HostValue::Int(1)).unwrap();
    let outcome = restored.run_hosted_continue().unwrap();
    assert!(
        matches!(outcome, RunOutcome::Done(JSValue::Int(2))),
        "{outcome:?}"
    );
    assert!(storage.get(LOG).unwrap() == log, "the log changed");
}

/// Its snapshots leave garbage, which decides when memory gets short and so how the
/// two fibers take turns. `total` depends on that order, and `Ask` logs it.
const SNAPSHOTTING: &str = "
    host effect Ask(n: i64) -> i64;
    let mut total = 0;
    let mut i = 0;
    while i < 20 { perform Snapshot!(\"x\"); i = i + 1; }
    fn work(id: i64) {
        let mut i = 0;
        while i < 300 { total = (total * 3 + id) % 1000003; i = i + 1; }
    }
    let child = perform Fork!(|| work(1));
    work(2);
    perform Join!(child);
    perform Ask!(total);
    match perform Snapshot!(\"x\") {
        SnapshotState::Saved => 1,
        SnapshotState::Restored => 2,
    }";

/// Records `SNAPSHOTTING`. Returns the storage and the number of puts.
fn with_program_snapshots(mode: ProgramSnapshots) -> (MemoryStorage, usize) {
    const PUTS: usize = 1_000;
    let storage = MemoryStorage::default();
    *storage.puts_left.lock().unwrap() = Some(PUTS);
    let mut runtime = recording(&storage);
    runtime.set_quantum(100).unwrap();
    runtime.set_memory_limit(Some(20_000)).unwrap();
    runtime.set_program_snapshots(mode);
    let result = run_to_the_end(&mut runtime, SNAPSHOTTING).unwrap();
    assert_eq!(result, JSValue::Int(1), "{mode:?}");
    let left = storage.puts_left.lock().unwrap().unwrap();
    (storage, PUTS - left)
}

#[test]
fn ignored_program_snapshots_write_nothing() {
    let (stored, stored_puts) = with_program_snapshots(ProgramSnapshots::Store);
    let (ignored, ignored_puts) = with_program_snapshots(ProgramSnapshots::Ignore);
    assert!(stored.get("x").is_ok());
    assert!(ignored.get("x").is_err());
    // Not even tried, so a storage that takes only the log is enough.
    assert_eq!(stored_puts - ignored_puts, 21);
    assert!(
        stored.get(LOG).unwrap() == ignored.get(LOG).unwrap(),
        "the logs differ"
    );
}
