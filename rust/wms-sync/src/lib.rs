pub mod cache_keys;
pub mod change_cursor;
pub mod origin;
pub mod register_write;
pub mod resource_keys;
pub mod rules;

use async_trait::async_trait;
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

pub const MAX_CACHED_PAYLOAD_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_CACHE_ENTRIES: usize = 300;
pub const MAX_CACHE_BYTES: usize = 40 * 1024 * 1024;

pub use origin::ServerOrigin;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum OutboxStatus {
    Pending,
    Sending,
    /// The server refused the write because somebody else changed the row first.
    /// A person must choose: overwrite with mine, or throw my edit away. The queue
    /// never retries this on its own — the same bytes would be refused again.
    Conflict,
    /// The server refused for a reason that will not heal (bad data, lost
    /// permission) or the attempts ran out. Parked until a person looks.
    Failed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OutboxEntry {
    pub id: String,
    /// The server this write was composed for. `None` is accepted only for legacy
    /// rows; new writes always carry it and the drain refuses to guess an origin.
    #[serde(default)]
    pub origin: Option<ServerOrigin>,
    pub resource_key: String,
    pub method: String,
    pub path: String,
    /// The project whose registers this write makes stale — required for writes
    /// that go through a GLOBAL address (`PATCH /api/v1/materials/12`), whose path
    /// does not name a project. Without it the project register keeps serving the
    /// pre-edit row, which reads as "my edit did not save".
    pub project_code: Option<String>,
    pub headers: BTreeMap<String, String>,
    pub body: Vec<u8>,
    pub status: OutboxStatus,
    pub attempts: i32,
    pub next_retry_at: Option<chrono::DateTime<chrono::Utc>>,
    pub last_error: Option<String>,
    /// The server's 409 body, kept verbatim. It is what lets the queue screen
    /// name who changed the row, and what "keep mine" re-stamps the body with —
    /// without it the retry would carry the same stale version and be refused
    /// again.
    pub conflict_json: Option<String>,
    pub created_at: chrono::DateTime<chrono::Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CachedResponse {
    pub resource_key: String,
    pub body: Vec<u8>,
    pub fetched_at: chrono::DateTime<chrono::Utc>,
}

#[async_trait]
pub trait SyncStore: Send + Sync {
    async fn enqueue(&self, entry: OutboxEntry) -> Result<(), StorageFailure>;
    /// Queues many entries in ONE transaction. All-or-nothing: when the queue
    /// would pass its limit nothing is inserted, so a rejected paste never
    /// leaves half of its rows behind.
    async fn enqueue_batch(&self, entries: Vec<OutboxEntry>) -> Result<(), StorageFailure>;
    async fn pending(&self) -> Result<Vec<OutboxEntry>, StorageFailure>;
    /// The queued entries whose `resource_key` is in `keys`, without reading
    /// (and deserializing) the whole queue.
    async fn pending_by_keys(&self, keys: &[String]) -> Result<Vec<OutboxEntry>, StorageFailure>;
    /// Claims the same snapshot atomically. False means it was discarded or changed.
    async fn claim_sending(
        &self,
        entry: &OutboxEntry,
        now: chrono::DateTime<chrono::Utc>,
    ) -> Result<bool, StorageFailure>;
    async fn mark_sent(&self, id: &str) -> Result<(), StorageFailure>;
    /// Parks an entry with the reason it failed.
    ///
    /// <para>`next_retry_at` is `Option` on purpose: a transient failure has a
    /// time to come back to, while a refusal that will never heal (bad data, lost
    /// permission, attempts exhausted) has none. Encoding "never" as a far-future
    /// date would make the queue screen print a retry time nobody will ever
    /// reach.</para>
    async fn mark_failed(
        &self,
        id: &str,
        error: &str,
        next_retry_at: Option<chrono::DateTime<chrono::Utc>>,
    ) -> Result<(), StorageFailure>;
    /// Parks an entry on a version conflict, keeping the server's 409 body.
    ///
    /// <para>Kept apart from `mark_failed` because the two ask the user for
    /// different things: a failure is "the server will not take this", a conflict
    /// is "somebody else changed it — keep yours or theirs?". A single state
    /// would make the queue offer "try again" for an edit that will be refused
    /// the same way every time.</para>
    async fn mark_conflict(
        &self,
        id: &str,
        message: &str,
        conflict_json: Option<String>,
    ) -> Result<(), StorageFailure>;
    /// Clears the backoff so the next drain tries this entry immediately. The
    /// "Try again" button means *now*; without this it would look like it did
    /// nothing until the 30-second retry elapsed.
    async fn reset_retry(&self, id: &str) -> Result<(), StorageFailure>;
    /// Puts an entry back in the queue with a NEW body — what "keep mine" does
    /// after re-stamping the stale version. The idempotency key is untouched: the
    /// request is still the same request, only corrected.
    async fn requeue_with_body(&self, id: &str, body: Vec<u8>) -> Result<(), StorageFailure>;
    /// Removes an entry the user chose to abandon. A discarded change is gone —
    /// there is no undo, which is why the screen asks before calling this.
    async fn discard(&self, id: &str) -> Result<(), StorageFailure>;
    async fn cache_get(&self, resource_key: &str)
    -> Result<Option<CachedResponse>, StorageFailure>;
    async fn cache_put(&self, response: CachedResponse) -> Result<(), StorageFailure>;
    /// Drops every cached read whose key starts with `prefix`. Returns how many
    /// entries went away, so a caller can log "the write invalidated nothing"
    /// instead of silently believing it did.
    async fn cache_drop_prefix(&self, prefix: &str) -> Result<usize, StorageFailure>;
    /// Bounds the read cache by both entry count and total bytes. Both limits are
    /// enforced in one transaction so a concurrent writer cannot slip past them.
    async fn cache_prune(&self, max_entries: usize, max_bytes: usize)
    -> Result<(), StorageFailure>;
    /// Reads a small origin-scoped metadata value, such as a change-feed cursor.
    /// Cursor bytes must survive .NET/Rust backend switches in the strangler phase.
    async fn meta_get(&self, key: &str) -> Result<Option<String>, StorageFailure>;
    async fn meta_set(&self, key: &str, value: &str) -> Result<(), StorageFailure>;
    async fn clear(&self) -> Result<(), StorageFailure>;
}

#[derive(Debug, thiserror::Error)]
pub enum StorageFailure {
    #[error("{0}")]
    Storage(String),
    #[error("{0}")]
    Serialization(#[from] serde_json::Error),
    #[error("{0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Lock(String),
    #[error(
        "The offline queue is full ({0} changes). Reconnect and send changes before adding more."
    )]
    QueueFull(usize),
    #[error("Queued write belongs to a different server and cannot be sent here.")]
    OriginMismatch,
}

pub fn cache_key(path: &str, query: &[(String, String)]) -> String {
    let mut sorted = query.to_vec();
    sorted.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
    let query = sorted
        .into_iter()
        .map(|(key, value)| format!("{key}={value}"))
        .collect::<Vec<_>>()
        .join("&");
    if query.is_empty() {
        path.to_string()
    } else {
        format!("{path}?{query}")
    }
}

pub fn resource_key(method: &str, path: &str) -> String {
    format!("{}:{}", method.to_uppercase(), path)
}

pub fn idempotency_hash(method: &str, path: &str, body: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    hash.update(method.as_bytes());
    hash.update([0]);
    hash.update(path.as_bytes());
    hash.update([0]);
    hash.update(body);
    hex::encode(hash.finalize())
}
