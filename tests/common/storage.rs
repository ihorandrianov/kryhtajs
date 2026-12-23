//! Storage in memory that a test can look into and break.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use vuzol::{DurableStorage, StorageError, StorageRef};

#[derive(Clone, Default)]
pub struct MemoryStorage {
    pub blobs: Arc<Mutex<HashMap<String, Vec<u8>>>>,
    pub reject_puts: Arc<AtomicBool>,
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

pub fn shared(storage: MemoryStorage) -> StorageRef {
    Arc::new(storage)
}
