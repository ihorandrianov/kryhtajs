use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use vuzol::{DurableStorage, HostValue, RunOutcome, Runtime, StorageError, StorageRef};

#[derive(Clone, Default)]
struct MemoryStorage {
    blobs: Arc<Mutex<HashMap<String, Vec<u8>>>>,
    reject_puts: Arc<AtomicBool>,
}

impl DurableStorage for MemoryStorage {
    fn get(&self, key: &str) -> std::result::Result<Vec<u8>, StorageError> {
        self.blobs
            .lock()
            .unwrap()
            .get(key)
            .cloned()
            .ok_or_else(|| StorageError::new(format!("missing key {key}")))
    }

    fn put(&self, key: &str, value: &[u8]) -> std::result::Result<(), StorageError> {
        if self.reject_puts.load(Ordering::Relaxed) {
            return Err(StorageError::new("injected put failure"));
        }
        self.blobs
            .lock()
            .unwrap()
            .insert(key.to_string(), value.to_vec());
        Ok(())
    }
}

fn shared(storage: MemoryStorage) -> StorageRef {
    Arc::new(storage)
}

#[test]
fn snapshot_effect_and_restore_use_configured_storage() {
    let backend = MemoryStorage::default();
    let storage = shared(backend.clone());
    let mut runtime = Runtime::with_storage(storage.clone());

    let result = runtime
        .eval(
            r#"
            struct State { mut count: i64 }
            let state = State { count: 41 };
            let outcome = perform Snapshot!("runs/7/checkpoint");
            state.count = state.count + 1;
            (outcome, state.count)
            "#,
        )
        .unwrap();
    assert_eq!(
        runtime.interpreter.to_string(result),
        "(SnapshotState::Saved, 42)"
    );

    assert!(backend
        .blobs
        .lock()
        .unwrap()
        .contains_key("runs/7/checkpoint"));

    let mut restored = Runtime::load_snapshot(storage, "runs/7/checkpoint").unwrap();
    let RunOutcome::Done(result) = restored.run_resumed().unwrap() else {
        panic!("expected the restored run to finish");
    };
    assert_eq!(
        restored.interpreter.to_string(result),
        "(SnapshotState::Restored, 42)"
    );
}

#[test]
fn replay_log_records_and_recovers_through_configured_storage() {
    let backend = MemoryStorage::default();
    let storage = shared(backend.clone());
    let mut runtime = Runtime::with_storage(storage.clone());
    runtime.grant("Ask").unwrap();
    runtime.record_to("runs/9/replay").unwrap();

    let RunOutcome::Pending(calls) = runtime.eval_hosted("host effect Ask(question: str) -> str; perform Ask!(\"ready?\")").unwrap()
    else {
        panic!("expected a pending host call");
    };
    runtime
        .resume_with(calls[0].id, HostValue::Str("yes".to_string()))
        .unwrap();
    let RunOutcome::Done(_) = runtime.run_hosted_continue().unwrap() else {
        panic!("expected the recorded run to finish");
    };

    assert!(backend.blobs.lock().unwrap().contains_key("runs/9/replay"));

    let (replayed, outcome) =
        Runtime::resume_from_log_with_storage(storage, "runs/9/replay").unwrap();
    let RunOutcome::Done(vuzol::JSValue::String(id)) = outcome else {
        panic!("expected replay to finish");
    };
    assert_eq!(replayed.interpreter.strings.get(id), Some("yes"));
}

#[test]
fn failed_replay_commit_does_not_apply_the_host_answer() {
    let backend = MemoryStorage::default();
    let storage = shared(backend.clone());
    let mut runtime = Runtime::with_storage(storage);
    runtime.grant("Ask").unwrap();
    runtime.record_to("runs/10/replay").unwrap();

    let RunOutcome::Pending(calls) = runtime.eval_hosted("host effect Ask(question: str) -> str; perform Ask!(\"ready?\")").unwrap()
    else {
        panic!("expected a pending host call");
    };
    let call_id = calls[0].id;

    backend.reject_puts.store(true, Ordering::Relaxed);
    let error = runtime
        .resume_with(call_id, HostValue::Str("yes".to_string()))
        .unwrap_err();
    assert!(error.to_string().contains("injected put failure"));

    // The write-ahead commit failed, so the call must still be pending and
    // safely answerable after storage recovers.
    backend.reject_puts.store(false, Ordering::Relaxed);
    runtime
        .resume_with(call_id, HostValue::Str("yes".to_string()))
        .unwrap();
    assert!(matches!(
        runtime.run_hosted_continue().unwrap(),
        RunOutcome::Done(_)
    ));
}
