//! Durable blob storage used by snapshots and deterministic replay logs.
//!
//! Keys are opaque to the runtime. The filesystem implementation treats a
//! key as a path; a remote implementation can treat it as an object-store
//! key, database row id, or any other durable address.

use std::fmt;
use std::io::Write;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(0);

/// A shared storage backend suitable for attaching to a [`crate::Runtime`].
pub type StorageRef = Arc<dyn DurableStorage>;

/// Error returned by a durable-storage backend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorageError {
    message: String,
}

impl StorageError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for StorageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for StorageError {}

impl From<std::io::Error> for StorageError {
    fn from(error: std::io::Error) -> Self {
        Self::new(error.to_string())
    }
}

/// Storage contract for checkpoints and replay logs.
///
/// `put` must durably replace the complete value before returning success.
/// In particular, readers must observe either the previous value or the new
/// value, never a partially written value. Vuzol relies on that guarantee for
/// write-ahead replay events. A distributed deployment must separately ensure
/// that only one worker owns a run at a time (normally with a fenced lease).
pub trait DurableStorage: Send + Sync + 'static {
    fn get(&self, key: &str) -> std::result::Result<Vec<u8>, StorageError>;

    fn put(&self, key: &str, value: &[u8]) -> std::result::Result<(), StorageError>;
}

/// Filesystem-backed storage used by [`crate::Runtime::new`].
///
/// Values are written to a sibling temporary file, synced, and renamed over
/// the destination so a crash cannot expose a partially written blob.
#[derive(Debug, Default, Clone, Copy)]
pub struct FileSystemStorage;

impl DurableStorage for FileSystemStorage {
    fn get(&self, key: &str) -> std::result::Result<Vec<u8>, StorageError> {
        std::fs::read(key).map_err(StorageError::from)
    }

    fn put(&self, key: &str, value: &[u8]) -> std::result::Result<(), StorageError> {
        // A runtime may have multiple workflows writing different revisions
        // concurrently. Unique siblings avoid temp-file collisions while the
        // final rename still provides atomic replacement of the destination.
        let temp_id = NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed);
        let tmp_key = format!("{key}.tmp.{}.{temp_id}", std::process::id());
        let mut file = std::fs::File::create(&tmp_key).map_err(StorageError::from)?;
        file.write_all(value).map_err(StorageError::from)?;
        file.sync_all().map_err(StorageError::from)?;
        drop(file);
        if let Err(error) = std::fs::rename(&tmp_key, key) {
            let _ = std::fs::remove_file(&tmp_key);
            return Err(StorageError::from(error));
        }
        // Renaming commits the directory entry. Syncing its parent closes
        // the final crash window on Unix filesystems that otherwise may lose
        // a successfully returned rename after power failure.
        #[cfg(unix)]
        {
            let path = std::path::Path::new(key);
            let parent = path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or_else(|| std::path::Path::new("."));
            std::fs::File::open(parent)
                .and_then(|directory| directory.sync_all())
                .map_err(StorageError::from)?;
        }
        Ok(())
    }
}

pub(crate) fn default_storage() -> StorageRef {
    Arc::new(FileSystemStorage)
}
