//! Storage in memory that a test can look into and break.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use vuzol::{DurableStorage, StorageError, StorageRef};

#[derive(Clone, Default)]
pub struct MemoryStorage {
    pub blobs: Arc<Mutex<HashMap<String, Vec<u8>>>>,
    /// How many puts still work. `None` is no limit.
    pub puts_left: Arc<Mutex<Option<usize>>>,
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
        if let Some(left) = self.puts_left.lock().unwrap().as_mut() {
            if *left == 0 {
                return Err(StorageError::new("injected put failure"));
            }
            *left -= 1;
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
