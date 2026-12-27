//! Blob storage behind a trait (plan §4.2 "R2"): R2 (`BLOBS`) in the Worker, [`MemoryBlobs`]
//! natively. Keys are plain strings; the service decides them (org-scoped, see `service`).

use std::collections::HashMap;
use std::future::Future;
use std::sync::Mutex;

/// A failed R2 call. Carries the backend's message; never a URL or a key's secret part.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlobError(pub String);

/// One stored object: its bytes and the content type it was written with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stored {
    pub bytes: Vec<u8>,
    pub content_type: String,
}

/// Async access to one bucket. A `put` replaces the object at `key`.
pub trait Blobs {
    fn put(
        &self,
        key: &str,
        bytes: Vec<u8>,
        content_type: &str,
    ) -> impl Future<Output = Result<(), BlobError>>;

    /// `None` when no object is stored at `key`.
    fn get(&self, key: &str) -> impl Future<Output = Result<Option<Stored>, BlobError>>;

    /// `length` bytes from `offset`, both inside the object; `None` when nothing is stored there.
    fn get_part(
        &self,
        key: &str,
        offset: u64,
        length: u64,
    ) -> impl Future<Output = Result<Option<Stored>, BlobError>>;

    /// Removes the object at `key`; nothing stored there is not an error.
    fn delete(&self, key: &str) -> impl Future<Output = Result<(), BlobError>>;

    /// The keys that start with `prefix`.
    fn keys_under(&self, prefix: &str) -> impl Future<Output = Result<Vec<String>, BlobError>>;

    /// Removes the objects at `keys`.
    fn delete_all(&self, keys: Vec<String>) -> impl Future<Output = Result<(), BlobError>>;
}

/// The in-memory fake for native tests: the same semantics as the bucket.
#[derive(Debug, Default)]
pub struct MemoryBlobs {
    objects: Mutex<HashMap<String, Stored>>,
}

impl MemoryBlobs {
    pub fn new() -> Self {
        Self::default()
    }

    /// Every stored key, sorted.
    pub fn keys(&self) -> Vec<String> {
        let mut keys: Vec<String> = self.lock().keys().cloned().collect();
        keys.sort();
        keys
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Stored>> {
        self.objects
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl Blobs for MemoryBlobs {
    async fn put(&self, key: &str, bytes: Vec<u8>, content_type: &str) -> Result<(), BlobError> {
        let stored = Stored {
            bytes,
            content_type: content_type.to_owned(),
        };
        self.lock().insert(key.to_owned(), stored);
        Ok(())
    }

    async fn get(&self, key: &str) -> Result<Option<Stored>, BlobError> {
        Ok(self.lock().get(key).cloned())
    }

    async fn get_part(
        &self,
        key: &str,
        offset: u64,
        length: u64,
    ) -> Result<Option<Stored>, BlobError> {
        let at = |n: u64| usize::try_from(n).unwrap_or(usize::MAX);
        let Some(whole) = self.lock().get(key).cloned() else {
            return Ok(None);
        };
        let part = whole.bytes.get(at(offset)..at(offset + length));
        Ok(Some(Stored {
            bytes: part
                .ok_or_else(|| BlobError("the range is past the end".to_owned()))?
                .to_vec(),
            ..whole
        }))
    }

    async fn delete(&self, key: &str) -> Result<(), BlobError> {
        self.lock().remove(key);
        Ok(())
    }

    async fn keys_under(&self, prefix: &str) -> Result<Vec<String>, BlobError> {
        let mut keys = self.keys();
        keys.retain(|key| key.starts_with(prefix));
        Ok(keys)
    }

    async fn delete_all(&self, keys: Vec<String>) -> Result<(), BlobError> {
        self.lock().retain(|key, _| !keys.contains(key));
        Ok(())
    }
}
