use async_trait::async_trait;
use std::path::Path;
use std::sync::Mutex;

use chrono::Utc;
use rusqlite::{Connection, OptionalExtension, params, params_from_iter};
use wms_sync::{
    CachedResponse, OutboxEntry, OutboxStatus, ServerOrigin, StorageFailure, SyncStore,
};

pub struct SqliteStore {
    connection: Mutex<Connection>,
}

trait DbResult<T> {
    fn db(self) -> Result<T, StorageFailure>;
}

impl<T> DbResult<T> for rusqlite::Result<T> {
    fn db(self) -> Result<T, StorageFailure> {
        self.map_err(|error| StorageFailure::Storage(error.to_string()))
    }
}

impl SqliteStore {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, StorageFailure> {
        let connection = Connection::open(path).db()?;
        connection
            .execute_batch(
                "PRAGMA journal_mode=WAL;
             PRAGMA foreign_keys=ON;
             CREATE TABLE IF NOT EXISTS outbox (
                 id TEXT PRIMARY KEY,
                 origin TEXT,
                 resource_key TEXT NOT NULL,
                 method TEXT NOT NULL,
                 path TEXT NOT NULL,
                 project_code TEXT,
                 headers TEXT NOT NULL,
                 body BLOB NOT NULL,
                 status TEXT NOT NULL,
                 attempts INTEGER NOT NULL DEFAULT 0,
                 next_retry_at TEXT,
                 last_error TEXT,
                 conflict_json TEXT,
                 created_at TEXT NOT NULL
             );
             CREATE INDEX IF NOT EXISTS idx_outbox_status_retry ON outbox(status, next_retry_at);
             CREATE INDEX IF NOT EXISTS idx_outbox_resource ON outbox(resource_key);
             CREATE TABLE IF NOT EXISTS cache (
                 resource_key TEXT PRIMARY KEY,
                 body BLOB NOT NULL,
                 fetched_at TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS sync_meta (
                 key TEXT PRIMARY KEY,
                 value TEXT NOT NULL
             );",
            )
            .db()?;
        // A sync.db written by an older build has no conflict_json. CREATE TABLE
        // IF NOT EXISTS will not add it, so the column is added here: without it
        // every queue read fails, and the queue is exactly what must still work
        // when the app is upgraded offline.
        Self::ensure_column(&connection, "outbox", "conflict_json", "TEXT")?;
        Self::ensure_column(&connection, "outbox", "project_code", "TEXT")?;
        // Nullable on purpose: a pre-origin queue row must remain readable and
        // visible, but the drain refuses to replay it until its server is known.
        Self::ensure_column(&connection, "outbox", "origin", "TEXT")?;
        Ok(Self {
            connection: Mutex::new(connection),
        })
    }

    /// Adds a column to a table that predates it. SQLite has no
    /// `ADD COLUMN IF NOT EXISTS`, so the table's own description is read first.
    fn ensure_column(
        connection: &Connection,
        table: &str,
        column: &str,
        kind: &str,
    ) -> Result<(), StorageFailure> {
        let mut statement = connection
            .prepare(&format!("PRAGMA table_info({table})"))
            .db()?;
        let existing = statement
            .query_map([], |row| row.get::<_, String>(1))
            .db()?
            .collect::<Result<Vec<_>, _>>()
            .db()?;
        if !existing.iter().any(|name| name == column) {
            connection
                .execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {kind};"))
                .db()?;
        }
        Ok(())
    }

    pub fn open_user(user_id: i64) -> Result<Self, StorageFailure> {
        let base = std::env::var_os("LOCALAPPDATA")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let dir = base.join("WMS").join("users").join(user_id.to_string());
        std::fs::create_dir_all(&dir).map_err(StorageFailure::Io)?;
        Self::open(dir.join("sync.db"))
    }

    pub fn open_default() -> Result<Self, StorageFailure> {
        let base = std::env::var_os("LOCALAPPDATA")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let dir = base.join("WMS");
        std::fs::create_dir_all(&dir).map_err(StorageFailure::Io)?;
        Self::open(dir.join("rust-sync.db"))
    }

    /// A last-resort store for a machine whose profile directory is unavailable.
    /// It keeps reads usable, but the caller must say that offline writes will
    /// not survive a restart rather than presenting this as persistent storage.
    pub fn open_in_memory() -> Result<Self, StorageFailure> {
        Self::open(":memory:")
    }
}

#[async_trait]
impl SyncStore for SqliteStore {
    async fn enqueue(&self, entry: OutboxEntry) -> Result<(), StorageFailure> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| StorageFailure::Lock("SQLite mutex poisoned".into()))?;
        // Count under the same mutex as the insert. The limit protects the user's
        // unsent work without silently discarding an older change to make room.
        // rusqlite 0.43 no longer decodes COUNTA into usize directly; convert
        // from the signed SQLite integer so a negative value cannot wrap.
        let count: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM outbox WHERE status != 'sent'",
                [],
                |row| row.get(0),
            )
            .db()?;
        let count = usize::try_from(count).unwrap_or(usize::MAX);
        if count >= wms_sync::rules::MAX_QUEUE_LENGTH {
            return Err(StorageFailure::QueueFull(wms_sync::rules::MAX_QUEUE_LENGTH));
        }
        insert_entry(&connection, &entry)
    }

    async fn enqueue_batch(&self, entries: Vec<OutboxEntry>) -> Result<(), StorageFailure> {
        if entries.is_empty() {
            return Ok(());
        }
        let mut connection = self
            .connection
            .lock()
            .map_err(|_| StorageFailure::Lock("SQLite mutex poisoned".into()))?;
        // One count for the whole batch, then one transaction: a 200-row paste
        // used to pay 200 counts and 200 commits.
        let count: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM outbox WHERE status != 'sent'",
                [],
                |row| row.get(0),
            )
            .db()?;
        let count = usize::try_from(count).unwrap_or(usize::MAX);
        if count.saturating_add(entries.len()) > wms_sync::rules::MAX_QUEUE_LENGTH {
            return Err(StorageFailure::QueueFull(wms_sync::rules::MAX_QUEUE_LENGTH));
        }
        let transaction = connection.transaction().db()?;
        for entry in &entries {
            insert_entry(&transaction, entry)?;
        }
        transaction.commit().db()?;
        Ok(())
    }

    async fn pending(&self) -> Result<Vec<OutboxEntry>, StorageFailure> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| StorageFailure::Lock("SQLite mutex poisoned".into()))?;
        let mut statement = connection
            .prepare("SELECT id, origin, resource_key, method, path, project_code, headers, body, status, attempts, next_retry_at, last_error, conflict_json, created_at FROM outbox WHERE status != 'sent' ORDER BY created_at, id")
            .db()?;
        let rows = statement.query_map([], read_outbox_row).db()?;
        rows.collect::<Result<Vec<_>, _>>().db()
    }

    async fn pending_by_keys(&self, keys: &[String]) -> Result<Vec<OutboxEntry>, StorageFailure> {
        if keys.is_empty() {
            return Ok(Vec::new());
        }
        let connection = self
            .connection
            .lock()
            .map_err(|_| StorageFailure::Lock("SQLite mutex poisoned".into()))?;
        let placeholders = vec!["?"; keys.len()].join(", ");
        let sql = format!(
            "SELECT id, origin, resource_key, method, path, project_code, headers, body, status, attempts, next_retry_at, last_error, conflict_json, created_at \
             FROM outbox WHERE status != 'sent' AND resource_key IN ({placeholders}) ORDER BY created_at, id"
        );
        let mut statement = connection.prepare(&sql).db()?;
        let rows = statement
            .query_map(
                params_from_iter(keys.iter().map(|key| key.as_str())),
                read_outbox_row,
            )
            .db()?;
        rows.collect::<Result<Vec<_>, _>>().db()
    }

    async fn claim_sending(
        &self,
        entry: &OutboxEntry,
        now: chrono::DateTime<Utc>,
    ) -> Result<bool, StorageFailure> {
        if !wms_sync::rules::ready_to_claim(entry, now) {
            return Ok(false);
        }
        // A discarded/requeued snapshot must never start HTTP. A lease also
        // allows recovery if the process exits before recording the outcome.
        let lease = (now + chrono::Duration::minutes(5)).to_rfc3339();
        let updated = self
            .connection
            .lock()
            .map_err(|_| StorageFailure::Lock("SQLite mutex poisoned".into()))?
            .execute(
                "UPDATE outbox SET status='sending', attempts=attempts+1, next_retry_at=?6 \
                 WHERE id=?1 AND status=?2 AND attempts=?3 AND next_retry_at IS ?4 AND body=?5",
                params![
                    entry.id,
                    status_name(entry.status),
                    entry.attempts,
                    entry.next_retry_at.map(|at| at.to_rfc3339()),
                    entry.body,
                    lease
                ],
            )
            .db()?;
        Ok(updated == 1)
    }

    async fn mark_sent(&self, id: &str) -> Result<(), StorageFailure> {
        self.connection
            .lock()
            .map_err(|_| StorageFailure::Lock("SQLite mutex poisoned".into()))?
            .execute(
                "UPDATE outbox SET status='sent', last_error=NULL, next_retry_at=NULL WHERE id=?1",
                [id],
            )
            .db()?;
        Ok(())
    }

    async fn mark_failed(
        &self,
        id: &str,
        error: &str,
        next_retry_at: Option<chrono::DateTime<chrono::Utc>>,
    ) -> Result<(), StorageFailure> {
        self.connection
            .lock()
            .map_err(|_| StorageFailure::Lock("SQLite mutex poisoned".into()))?
            .execute(
                "UPDATE outbox SET status='failed', last_error=?2, next_retry_at=?3 WHERE id=?1",
                params![id, error, next_retry_at.map(|at| at.to_rfc3339())],
            )
            .db()?;
        Ok(())
    }

    async fn reset_retry(&self, id: &str) -> Result<(), StorageFailure> {
        self.connection
            .lock()
            .map_err(|_| StorageFailure::Lock("SQLite mutex poisoned".into()))?
            .execute(
                "UPDATE outbox SET status='pending', attempts=0, next_retry_at=NULL WHERE id=?1 AND status='failed'",
                params![id],
            )
            .db()?;
        Ok(())
    }

    async fn mark_conflict(
        &self,
        id: &str,
        message: &str,
        conflict_json: Option<String>,
    ) -> Result<(), StorageFailure> {
        self.connection
            .lock()
            .map_err(|_| StorageFailure::Lock("SQLite mutex poisoned".into()))?
            .execute(
                "UPDATE outbox SET status='conflict', last_error=?2, next_retry_at=NULL, conflict_json=?3 WHERE id=?1",
                params![id, message, conflict_json],
            )
            .db()?;
        Ok(())
    }

    async fn requeue_with_body(&self, id: &str, body: Vec<u8>) -> Result<(), StorageFailure> {
        // attempts resets because this is a NEW request in the user's terms: the
        // stale version was the reason it was refused, and it is gone now.
        self.connection
            .lock()
            .map_err(|_| StorageFailure::Lock("SQLite mutex poisoned".into()))?
            .execute(
                "UPDATE outbox SET body=?2, status='pending', attempts=0, next_retry_at=NULL, last_error=NULL, conflict_json=NULL WHERE id=?1 AND status='conflict'",
                params![id, body],
            )
            .db()?;
        Ok(())
    }

    async fn discard(&self, id: &str) -> Result<(), StorageFailure> {
        let removed = self
            .connection
            .lock()
            .map_err(|_| StorageFailure::Lock("SQLite mutex poisoned".into()))?
            .execute(
                "DELETE FROM outbox WHERE id=?1 AND status IN ('pending','failed','conflict')",
                params![id],
            )
            .db()?;
        if removed == 0 {
            return Err(StorageFailure::Storage(
                "The queued change is being sent, has already reached the server, or no longer exists.".into(),
            ));
        }
        Ok(())
    }

    async fn cache_get(
        &self,
        resource_key: &str,
    ) -> Result<Option<CachedResponse>, StorageFailure> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| StorageFailure::Lock("SQLite mutex poisoned".into()))?;
        connection
            .query_row(
                "SELECT body, fetched_at FROM cache WHERE resource_key=?1",
                [resource_key],
                |row| {
                    Ok(CachedResponse {
                        resource_key: resource_key.to_string(),
                        body: row.get(0)?,
                        fetched_at: chrono::DateTime::parse_from_rfc3339(&row.get::<_, String>(1)?)
                            .map_err(|e| {
                                rusqlite::Error::FromSqlConversionFailure(
                                    1,
                                    rusqlite::types::Type::Text,
                                    Box::new(e),
                                )
                            })?
                            .with_timezone(&Utc),
                    })
                },
            )
            .optional()
            .db()
    }

    async fn cache_put(&self, response: CachedResponse) -> Result<(), StorageFailure> {
        let mut connection = self
            .connection
            .lock()
            .map_err(|_| StorageFailure::Lock("SQLite mutex poisoned".into()))?;
        let transaction = connection.transaction().db()?;
        if response.body.len() <= wms_sync::MAX_CACHED_PAYLOAD_BYTES {
            transaction.execute(
                "INSERT INTO cache(resource_key, body, fetched_at) VALUES (?1, ?2, ?3) ON CONFLICT(resource_key) DO UPDATE SET body=excluded.body, fetched_at=excluded.fetched_at",
                params![response.resource_key, response.body, response.fetched_at.to_rfc3339()],
            ).db()?;
        } else {
            transaction
                .execute(
                    "DELETE FROM cache WHERE resource_key=?1",
                    [response.resource_key],
                )
                .db()?;
        }
        prune_cache_tx(
            &transaction,
            wms_sync::MAX_CACHE_ENTRIES,
            wms_sync::MAX_CACHE_BYTES,
        )?;
        transaction.commit().db()
    }

    async fn cache_drop_prefix(&self, prefix: &str) -> Result<usize, StorageFailure> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| StorageFailure::Lock("SQLite mutex poisoned".into()))?;
        // LIKE with an escaped pattern, not a substring match: the prefix is a URL
        // path, and an unescaped `%` or `_` in a project code would swallow other
        // projects' cached reads.
        let mut pattern = String::with_capacity(prefix.len() + 1);
        for ch in prefix.chars() {
            if matches!(ch, '%' | '_' | '\\') {
                pattern.push('\\');
            }
            pattern.push(ch);
        }
        pattern.push('%');
        let dropped = connection
            .execute(
                "DELETE FROM cache WHERE resource_key LIKE ?1 ESCAPE '\\'",
                params![pattern],
            )
            .db()?;
        Ok(dropped)
    }

    async fn cache_prune(
        &self,
        max_entries: usize,
        max_bytes: usize,
    ) -> Result<(), StorageFailure> {
        let mut connection = self
            .connection
            .lock()
            .map_err(|_| StorageFailure::Lock("SQLite mutex poisoned".into()))?;
        let transaction = connection.transaction().db()?;
        prune_cache_tx(&transaction, max_entries, max_bytes)?;
        transaction.commit().db()?;
        Ok(())
    }

    async fn meta_get(&self, key: &str) -> Result<Option<String>, StorageFailure> {
        self.connection
            .lock()
            .map_err(|_| StorageFailure::Lock("SQLite mutex poisoned".into()))?
            .query_row("SELECT value FROM sync_meta WHERE key=?1", [key], |row| {
                row.get(0)
            })
            .optional()
            .db()
    }

    async fn meta_set(&self, key: &str, value: &str) -> Result<(), StorageFailure> {
        self.connection
            .lock()
            .map_err(|_| StorageFailure::Lock("SQLite mutex poisoned".into()))?
            .execute(
                "INSERT INTO sync_meta(key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                params![key, value],
            )
            .db()?;
        Ok(())
    }

    async fn clear(&self) -> Result<(), StorageFailure> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| StorageFailure::Lock("SQLite mutex poisoned".into()))?;
        connection
            .execute_batch("DELETE FROM outbox; DELETE FROM cache; DELETE FROM sync_meta;")
            .db()?;
        Ok(())
    }
}

fn prune_cache_tx(
    transaction: &rusqlite::Transaction<'_>,
    max_entries: usize,
    max_bytes: usize,
) -> Result<(), StorageFailure> {
    let sizes: Vec<(String, i64)> = transaction
        .prepare(
            "SELECT resource_key, length(body) FROM cache ORDER BY fetched_at DESC, resource_key",
        )
        .db()?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .db()?
        .collect::<Result<Vec<_>, _>>()
        .db()?;
    let mut kept = 0usize;
    let mut bytes = 0i64;
    for (key, size) in sizes {
        let keep = size <= wms_sync::MAX_CACHED_PAYLOAD_BYTES as i64
            && kept < max_entries
            && bytes.saturating_add(size) <= i64::try_from(max_bytes).unwrap_or(i64::MAX);
        if keep {
            kept += 1;
            bytes += size;
        } else {
            transaction
                .execute("DELETE FROM cache WHERE resource_key=?1", params![key])
                .db()?;
        }
    }
    Ok(())
}

fn status_name(status: OutboxStatus) -> &'static str {
    match status {
        OutboxStatus::Pending => "pending",
        OutboxStatus::Sending => "sending",
        OutboxStatus::Conflict => "conflict",
        OutboxStatus::Failed => "failed",
    }
}

fn parse_status(value: &str) -> OutboxStatus {
    match value {
        "sending" => OutboxStatus::Sending,
        "conflict" => OutboxStatus::Conflict,
        "failed" => OutboxStatus::Failed,
        _ => OutboxStatus::Pending,
    }
}

/// One outbox row as the queue stores it. `pending` and `pending_by_keys`
/// read through the same mapper so their shapes cannot drift.
fn read_outbox_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<OutboxEntry> {
    let origin = row
        .get::<_, Option<String>>(1)?
        .map(|value| {
            ServerOrigin::parse(&value).map_err(|error| {
                rusqlite::Error::FromSqlConversionFailure(
                    1,
                    rusqlite::types::Type::Text,
                    Box::new(std::io::Error::new(std::io::ErrorKind::InvalidData, error)),
                )
            })
        })
        .transpose()?;
    Ok(OutboxEntry {
        id: row.get(0)?,
        origin,
        resource_key: row.get(2)?,
        method: row.get(3)?,
        path: row.get(4)?,
        project_code: row.get(5)?,
        headers: serde_json::from_str(&row.get::<_, String>(6)?).map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(6, rusqlite::types::Type::Text, Box::new(e))
        })?,
        body: row.get(7)?,
        status: parse_status(&row.get::<_, String>(8)?),
        attempts: row.get(9)?,
        next_retry_at: row
            .get::<_, Option<String>>(10)?
            .map(|d| chrono::DateTime::parse_from_rfc3339(&d).map(|d| d.with_timezone(&Utc)))
            .transpose()
            .map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(
                    10,
                    rusqlite::types::Type::Text,
                    Box::new(e),
                )
            })?,
        last_error: row.get(11)?,
        conflict_json: row.get(12)?,
        created_at: chrono::DateTime::parse_from_rfc3339(&row.get::<_, String>(13)?)
            .map(|value| value.with_timezone(&Utc))
            .map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(
                    13,
                    rusqlite::types::Type::Text,
                    Box::new(e),
                )
            })?,
    })
}

/// Insert one queued entry. The caller owns the transaction and the
/// queue-limit check, so a batch pays for both once.
fn insert_entry(connection: &Connection, entry: &OutboxEntry) -> Result<(), StorageFailure> {
    connection.execute(
        "INSERT INTO outbox(id, origin, resource_key, method, path, project_code, headers, body, status, attempts, next_retry_at, last_error, conflict_json, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
        params![
            entry.id.as_str(),
            entry.origin.as_ref().map(ServerOrigin::as_str),
            entry.resource_key.as_str(),
            entry.method.as_str(),
            entry.path.as_str(),
            entry.project_code.as_deref(),
            serde_json::to_string(&entry.headers)?,
            entry.body.as_slice(),
            status_name(entry.status),
            entry.attempts,
            entry.next_retry_at.map(|at| at.to_rfc3339()),
            entry.last_error.as_deref(),
            entry.conflict_json.as_deref(),
            entry.created_at.to_rfc3339(),
        ],
    )
    .db()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // The failure this guards against is silent: a write succeeds, the cached
    // list keeps answering with the pre-write row, and the user reports "my edit
    // vanished". Prefix matching must also be exact enough that one project's
    // code never drops another project's cache.
    #[tokio::test]
    async fn the_emergency_store_still_has_a_working_queue_and_cache() {
        let store = SqliteStore::open_in_memory().unwrap();
        let now = Utc::now();
        store
            .cache_put(CachedResponse {
                resource_key: "GET:/projects".into(),
                body: b"[]".to_vec(),
                fetched_at: now,
            })
            .await
            .unwrap();
        assert!(store.cache_get("GET:/projects").await.unwrap().is_some());
        assert!(store.pending().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn dropping_a_prefix_removes_only_matching_cache_entries() {
        let store = SqliteStore::open(":memory:").unwrap();
        let now = Utc::now();
        for key in [
            "/api/v1/welders",
            "/api/v1/welders?page=1&pageSize=200",
            "/api/v1/certificates",
        ] {
            store
                .cache_put(CachedResponse {
                    resource_key: key.into(),
                    body: b"[]".to_vec(),
                    fetched_at: now,
                })
                .await
                .unwrap();
        }

        let dropped = store.cache_drop_prefix("/api/v1/welders").await.unwrap();
        assert_eq!(dropped, 2, "both welder keys must go");

        assert!(store.cache_get("/api/v1/welders").await.unwrap().is_none());
        assert!(
            store
                .cache_get("/api/v1/welders?page=1&pageSize=200")
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            store
                .cache_get("/api/v1/certificates")
                .await
                .unwrap()
                .is_some(),
            "an unrelated register must survive"
        );
    }

    #[tokio::test]
    async fn a_wildcard_in_a_project_code_does_not_widen_the_drop() {
        // A project code is user data. If it contains % or _, an unescaped LIKE
        // would turn "drops this project's cache" into "drops everything".
        let store = SqliteStore::open(":memory:").unwrap();
        let now = Utc::now();
        store
            .cache_put(CachedResponse {
                resource_key: "/api/v1/projects/A_B/materials".into(),
                body: b"[]".to_vec(),
                fetched_at: now,
            })
            .await
            .unwrap();
        store
            .cache_put(CachedResponse {
                resource_key: "/api/v1/projects/AXB/materials".into(),
                body: b"[]".to_vec(),
                fetched_at: now,
            })
            .await
            .unwrap();

        let dropped = store
            .cache_drop_prefix("/api/v1/projects/A_B/materials")
            .await
            .unwrap();
        assert_eq!(dropped, 1, "the underscore is literal, not a wildcard");
        assert!(
            store
                .cache_get("/api/v1/projects/AXB/materials")
                .await
                .unwrap()
                .is_some()
        );
    }

    #[tokio::test]
    async fn discard_and_send_cannot_both_win_a_claim() {
        let store = SqliteStore::open_in_memory().unwrap();
        let now = Utc::now();
        let pending = |id: &str| OutboxEntry {
            id: id.into(),
            origin: None,
            resource_key: "K".into(),
            method: "PATCH".into(),
            path: "/api/v1/welders/7".into(),
            project_code: None,
            headers: Default::default(),
            body: b"{}".to_vec(),
            status: OutboxStatus::Pending,
            attempts: 0,
            next_retry_at: None,
            last_error: None,
            conflict_json: None,
            created_at: now,
        };

        let removed = pending("removed");
        store.enqueue(removed.clone()).await.unwrap();
        store.discard(&removed.id).await.unwrap();
        assert!(!store.claim_sending(&removed, now).await.unwrap());

        let claimed = pending("claimed");
        store.enqueue(claimed.clone()).await.unwrap();
        assert!(store.claim_sending(&claimed, now).await.unwrap());
        assert!(!store.claim_sending(&claimed, now).await.unwrap());
        assert!(store.discard(&claimed.id).await.is_err());

        let sent = pending("sent");
        store.enqueue(sent.clone()).await.unwrap();
        assert!(store.claim_sending(&sent, now).await.unwrap());
        store.mark_sent(&sent.id).await.unwrap();
        assert!(store.discard(&sent.id).await.is_err());

        let in_flight = store.pending().await.unwrap().remove(0);
        assert!(!store.claim_sending(&in_flight, now).await.unwrap());
        assert!(
            store
                .claim_sending(&in_flight, now + chrono::Duration::minutes(6))
                .await
                .unwrap()
        );
    }

    #[tokio::test]
    async fn a_full_queue_refuses_a_new_change_without_losing_the_old_ones() {
        let store = SqliteStore::open(":memory:").unwrap();
        let now = Utc::now();
        let entry = |id: String| OutboxEntry {
            id: id.clone(),
            origin: None,
            resource_key: format!("POST:/x/{id}"),
            method: "POST".into(),
            path: "/x".into(),
            project_code: None,
            headers: Default::default(),
            body: b"{}".to_vec(),
            status: OutboxStatus::Pending,
            attempts: 0,
            next_retry_at: None,
            last_error: None,
            conflict_json: None,
            created_at: now,
        };
        for index in 0..wms_sync::rules::MAX_QUEUE_LENGTH {
            store
                .enqueue(entry(format!("queued-{index:04}")))
                .await
                .unwrap();
        }

        let failure = store.enqueue(entry("overflow".into())).await.unwrap_err();
        assert!(matches!(failure, StorageFailure::QueueFull(1000)));
        assert_eq!(store.pending().await.unwrap().len(), 1000);

        store.mark_sent("queued-0000").await.unwrap();
        store.enqueue(entry("after-send".into())).await.unwrap();
        assert_eq!(store.pending().await.unwrap().len(), 1000);
        assert!(
            store
                .pending()
                .await
                .unwrap()
                .iter()
                .any(|row| row.id == "after-send")
        );
    }

    #[tokio::test]
    async fn trying_again_clears_the_backoff_and_discarding_removes_the_row() {
        let store = SqliteStore::open(":memory:").unwrap();
        let now = Utc::now();
        let entry = |id: &str| OutboxEntry {
            id: id.into(),
            origin: None,
            resource_key: format!("POST:/x/{id}"),
            method: "POST".into(),
            path: "/x".into(),
            project_code: None,
            headers: Default::default(),
            body: b"{}".to_vec(),
            status: OutboxStatus::Pending,
            attempts: 0,
            next_retry_at: None,
            last_error: None,
            conflict_json: None,
            created_at: now,
        };
        store.enqueue(entry("a")).await.unwrap();
        store.enqueue(entry("b")).await.unwrap();

        // A failed entry is parked until its retry time; "Try again" must clear
        // that parking or the button looks like it did nothing.
        store
            .mark_failed("a", "boom", Some(now + chrono::Duration::seconds(600)))
            .await
            .unwrap();
        let failed = store.pending().await.unwrap();
        let a = failed.iter().find(|e| e.id == "a").unwrap();
        assert_eq!(a.status, OutboxStatus::Failed);
        assert!(a.next_retry_at.is_some());

        store.reset_retry("a").await.unwrap();
        let reset = store.pending().await.unwrap();
        let a = reset.iter().find(|e| e.id == "a").unwrap();
        assert_eq!(a.status, OutboxStatus::Pending);
        assert!(a.next_retry_at.is_none());

        store.discard("b").await.unwrap();
        let left = store.pending().await.unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].id, "a");
    }

    fn queued(id: &str, resource_key: &str) -> OutboxEntry {
        OutboxEntry {
            id: id.into(),
            origin: None,
            resource_key: resource_key.into(),
            method: "PATCH".into(),
            path: "/x".into(),
            project_code: None,
            headers: Default::default(),
            body: b"{}".to_vec(),
            status: OutboxStatus::Pending,
            attempts: 0,
            next_retry_at: None,
            last_error: None,
            conflict_json: None,
            created_at: Utc::now(),
        }
    }

    #[tokio::test]
    async fn a_batch_is_all_or_nothing_when_the_queue_would_overflow() {
        let store = SqliteStore::open(":memory:").unwrap();
        let too_many: Vec<_> = (0..wms_sync::rules::MAX_QUEUE_LENGTH + 1)
            .map(|index| queued(&format!("batch-{index:04}"), &format!("PATCH:/x/{index}")))
            .collect();
        let failure = store.enqueue_batch(too_many).await.unwrap_err();
        assert!(matches!(failure, StorageFailure::QueueFull(1000)));
        assert!(
            store.pending().await.unwrap().is_empty(),
            "a refused batch must not leave its first rows behind"
        );

        store
            .enqueue_batch(vec![
                queued("one", "PATCH:/x/1"),
                queued("two", "PATCH:/x/2"),
                queued("three", "PATCH:/x/3"),
            ])
            .await
            .unwrap();
        assert_eq!(store.pending().await.unwrap().len(), 3);
        assert!(store.enqueue_batch(Vec::new()).await.is_ok());
    }

    #[tokio::test]
    async fn pending_by_keys_reads_only_the_named_rows() {
        let store = SqliteStore::open(":memory:").unwrap();
        store
            .enqueue(queued("a", "PATCH:/projects/W2M/joint:1"))
            .await
            .unwrap();
        store
            .enqueue(queued("b", "PATCH:/projects/W2M/joint:2"))
            .await
            .unwrap();
        store
            .enqueue(queued("c", "PATCH:/projects/W2M/joint:1"))
            .await
            .unwrap();

        let rows = store
            .pending_by_keys(&["PATCH:/projects/W2M/joint:1".to_string()])
            .await
            .unwrap();
        assert_eq!(rows.len(), 2, "both queued edits of the same row");
        assert!(
            rows.iter()
                .all(|row| row.resource_key == "PATCH:/projects/W2M/joint:1")
        );
        assert!(store.pending_by_keys(&[]).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn cache_and_outbox_roundtrip() {
        let store = SqliteStore::open(":memory:").unwrap();
        let now = Utc::now();
        store
            .cache_put(CachedResponse {
                resource_key: "GET:/projects".into(),
                body: b"{}".to_vec(),
                fetched_at: now,
            })
            .await
            .unwrap();
        assert_eq!(
            store
                .cache_get("GET:/projects")
                .await
                .unwrap()
                .unwrap()
                .body,
            b"{}"
        );
        store
            .enqueue(OutboxEntry {
                id: "1".into(),
                origin: None,
                resource_key: "POST:/joints/1".into(),
                method: "POST".into(),
                path: "/joints/1".into(),
                project_code: None,
                headers: Default::default(),
                body: b"{}".to_vec(),
                status: OutboxStatus::Pending,
                attempts: 0,
                next_retry_at: None,
                last_error: None,
                conflict_json: None,
                created_at: now,
            })
            .await
            .unwrap();
        assert_eq!(store.pending().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_conflict_keeps_the_server_body_and_keeping_mine_clears_it() {
        // The 409 body is the only thing that can name who changed the row and
        // which version to re-stamp with. Losing it here would leave the screen
        // able to say "conflict" and nothing else.
        let store = SqliteStore::open(":memory:").unwrap();
        let now = Utc::now();
        store
            .enqueue(OutboxEntry {
                id: "c1".into(),
                origin: None,
                resource_key: "welders:7".into(),
                method: "PATCH".into(),
                path: "/api/v1/welders/7".into(),
                project_code: None,
                headers: Default::default(),
                body: br#"{"version":3,"name":"A"}"#.to_vec(),
                status: OutboxStatus::Pending,
                attempts: 1,
                next_retry_at: None,
                last_error: None,
                conflict_json: None,
                created_at: now,
            })
            .await
            .unwrap();

        store
            .mark_conflict(
                "c1",
                "Somebody changed it",
                Some(r#"{"currentVersion":9}"#.into()),
            )
            .await
            .unwrap();
        let parked = store.pending().await.unwrap();
        assert_eq!(parked[0].status, OutboxStatus::Conflict);
        assert_eq!(
            parked[0].conflict_json.as_deref(),
            Some(r#"{"currentVersion":9}"#)
        );
        // A conflict is not a retry: parking it behind a backoff would make the
        // queue try the same refused bytes again by itself.
        assert!(parked[0].next_retry_at.is_none());

        store
            .requeue_with_body("c1", br#"{"version":9,"name":"A"}"#.to_vec())
            .await
            .unwrap();
        let kept = store.pending().await.unwrap();
        assert_eq!(kept[0].status, OutboxStatus::Pending);
        assert_eq!(kept[0].attempts, 0, "a re-stamped request starts over");
        assert!(kept[0].conflict_json.is_none());
        assert_eq!(kept[0].body, br#"{"version":9,"name":"A"}"#);
    }

    #[tokio::test]
    async fn an_older_database_gains_the_conflict_column() {
        // An upgraded offline machine has a sync.db written before conflicts
        // existed. If the column were only in CREATE TABLE, every queue read on
        // that machine would fail — on the one screen that has to keep working.
        let path =
            std::env::temp_dir().join(format!("wms-storage-migrate-{}.db", uuid_like_for_test()));
        {
            let old = Connection::open(&path).unwrap();
            old.execute_batch(
                "CREATE TABLE outbox (
                     id TEXT PRIMARY KEY, resource_key TEXT NOT NULL, method TEXT NOT NULL,
                     path TEXT NOT NULL, headers TEXT NOT NULL, body BLOB NOT NULL,
                     status TEXT NOT NULL, attempts INTEGER NOT NULL DEFAULT 0,
                     next_retry_at TEXT, last_error TEXT, created_at TEXT NOT NULL
                 );",
            )
            .unwrap();
        }

        let store = SqliteStore::open(&path).unwrap();
        store
            .enqueue(OutboxEntry {
                id: "old".into(),
                origin: None,
                resource_key: "tasks:1".into(),
                method: "PATCH".into(),
                path: "/api/v1/tasks/1".into(),
                project_code: None,
                headers: Default::default(),
                body: b"{}".to_vec(),
                status: OutboxStatus::Pending,
                attempts: 0,
                next_retry_at: None,
                last_error: None,
                conflict_json: None,
                created_at: Utc::now(),
            })
            .await
            .expect("an upgraded store must accept writes");
        assert_eq!(store.pending().await.unwrap().len(), 1);

        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("db-wal"));
        let _ = std::fs::remove_file(path.with_extension("db-shm"));
    }

    #[tokio::test]
    async fn origin_scoped_cache_and_queue_are_isolated_between_servers() {
        let store = SqliteStore::open_in_memory().unwrap();
        let a = ServerOrigin::parse("http://server-a:5232").unwrap();
        let b = ServerOrigin::parse("http://server-b:5232").unwrap();
        let now = Utc::now();
        for (origin, body) in [(&a, b"A"), (&b, b"B")] {
            store
                .cache_put(CachedResponse {
                    resource_key: wms_sync::origin::scoped_cache_key(
                        origin,
                        "/api/v1/welders?page=1",
                    ),
                    body: body.to_vec(),
                    fetched_at: now,
                })
                .await
                .unwrap();
            store
                .enqueue(OutboxEntry {
                    id: origin.as_str().to_string(),
                    origin: Some(origin.clone()),
                    resource_key: "tasks:17".into(),
                    method: "PATCH".into(),
                    path: "/api/v1/tasks/17".into(),
                    project_code: None,
                    headers: [("Idempotency-Key".into(), origin.to_string())]
                        .into_iter()
                        .collect(),
                    body: body.to_vec(),
                    status: OutboxStatus::Pending,
                    attempts: 0,
                    next_retry_at: None,
                    last_error: None,
                    conflict_json: None,
                    created_at: now,
                })
                .await
                .unwrap();
        }

        let a_key = wms_sync::origin::scoped_cache_key(&a, "/api/v1/welders?page=1");
        let b_key = wms_sync::origin::scoped_cache_key(&b, "/api/v1/welders?page=1");
        assert_eq!(store.cache_get(&a_key).await.unwrap().unwrap().body, b"A");
        assert_eq!(store.cache_get(&b_key).await.unwrap().unwrap().body, b"B");
        let a_prefix = wms_sync::origin::scoped_cache_key(&a, "/api/v1/welders");
        assert_eq!(store.cache_drop_prefix(&a_prefix).await.unwrap(), 1);
        assert!(store.cache_get(&a_key).await.unwrap().is_none());
        assert!(store.cache_get(&b_key).await.unwrap().is_some());

        let pending = store.pending().await.unwrap();
        assert_eq!(pending.len(), 2);
        assert!(pending.iter().any(|entry| entry.origin == Some(a.clone())));
        assert!(pending.iter().any(|entry| entry.origin == Some(b.clone())));
    }

    #[tokio::test]
    async fn cursor_metadata_roundtrips_and_clear_removes_it() {
        let store = SqliteStore::open_in_memory().unwrap();
        store.meta_set("cursor", "opaque").await.unwrap();
        assert_eq!(
            store.meta_get("cursor").await.unwrap().as_deref(),
            Some("opaque")
        );
        store.meta_set("cursor", "next").await.unwrap();
        assert_eq!(
            store.meta_get("cursor").await.unwrap().as_deref(),
            Some("next")
        );
        store.clear().await.unwrap();
        assert!(store.meta_get("cursor").await.unwrap().is_none());
    }

    #[tokio::test]
    async fn a_pre_origin_database_upgrades_without_losing_its_queue_or_cache() {
        let path = std::env::temp_dir().join(format!(
            "wms-storage-origin-migrate-{}.db",
            uuid_like_for_test()
        ));
        {
            let old = Connection::open(&path).unwrap();
            old.execute_batch(
                "CREATE TABLE outbox (
                     id TEXT PRIMARY KEY, resource_key TEXT NOT NULL, method TEXT NOT NULL,
                     path TEXT NOT NULL, headers TEXT NOT NULL, body BLOB NOT NULL,
                     status TEXT NOT NULL, attempts INTEGER NOT NULL DEFAULT 0,
                     next_retry_at TEXT, last_error TEXT, created_at TEXT NOT NULL
                 );
                 CREATE TABLE cache (resource_key TEXT PRIMARY KEY, body BLOB NOT NULL, fetched_at TEXT NOT NULL);
                 INSERT INTO outbox VALUES ('legacy', 'tasks:1', 'PATCH', '/api/v1/tasks/1', '{}', X'7B7D', 'pending', 0, NULL, NULL, '2026-11-29T09:00:00Z');
                 INSERT INTO cache VALUES ('/api/v1/welders', X'5B5D', '2026-11-29T09:00:00Z');",
            )
            .unwrap();
        }

        let store = SqliteStore::open(&path).unwrap();
        let legacy = store.pending().await.unwrap();
        assert_eq!(legacy.len(), 1);
        assert!(legacy[0].origin.is_none(), "legacy origin is not guessed");
        assert_eq!(legacy[0].body, b"{}");
        assert!(store.cache_get("/api/v1/welders").await.unwrap().is_some());
        assert!(store.meta_get("cursor").await.unwrap().is_none());

        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("db-wal"));
        let _ = std::fs::remove_file(path.with_extension("db-shm"));
    }

    fn uuid_like_for_test() -> String {
        use std::time::{SystemTime, UNIX_EPOCH};
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        format!("{nanos:x}")
    }
}
