use futures_util::{StreamExt, TryStreamExt};
use reqwest::Method;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, from_value};
use uuid::Uuid;

use crate::{ApiFailure, CachedRead, DRAIN_CONCURRENCY, WmsApi, WriteOutcome, project_from_path};

impl WmsApi {
    pub fn origin(&self) -> wms_sync::ServerOrigin {
        // `new` has already parsed this absolute URL, so canonicalising its origin
        // cannot fail. Keeping one value here makes cache, queue and feed agree.
        wms_sync::ServerOrigin::parse(self.base_url.as_str()).expect("WmsApi base URL is valid")
    }

    /// Stamp a locally built queue entry with this client's origin.
    ///
    /// Screens compose an `OutboxEntry` before they have a client (the
    /// queue-first design saves the edit before touching the network), so the
    /// entry arrives without an origin. The drain refuses an origin it would
    /// have to guess, because replaying a write against the wrong server is
    /// worse than leaving it queued; this is the one place that fills it in.
    pub fn stamp_entry(&self, mut entry: wms_sync::OutboxEntry) -> wms_sync::OutboxEntry {
        if entry.origin.is_none() {
            entry.origin = Some(self.origin());
        }
        entry
    }

    /// Sends the queue, oldest first, and classifies each refusal the way the
    /// contract does:
    /// - transient (network, 429, 5xx): park behind a backoff and try again.
    /// - conflict (409 with a version body): stop for user resolution.
    /// - refused (400/403/422...): permanent failure, show why and stop.
    ///
    /// A blocked head holds back later edits to the same resource.
    /// Independent rows drain concurrently up to [`DRAIN_CONCURRENCY`].
    pub async fn drain_outbox(&self, store: &dyn wms_sync::SyncStore) -> Result<usize, ApiFailure> {
        // The production screen, QC form and Waiting screen can all decide to
        // drain at once. Sending the same entry twice is safe only because of the
        // server key; ordering is not, so one owner per API client serialises the
        // queue and dependent writes stay in the order the person typed them.
        let _guard = self.drain_lock.lock().await;
        let origin = self.origin();
        let mut pending = store
            .pending()
            .await
            .map_err(|e| ApiFailure::Invalid(e.to_string()))?;
        // A queue can contain work for several servers after a settings change.
        // Never move an edit to the currently selected backend by accident; legacy
        // rows with no origin stay visible but require explicit reconciliation.
        for entry in &pending {
            if entry.origin.as_ref().is_some_and(|saved| saved != &origin) {
                return Err(ApiFailure::Invalid(
                    wms_sync::StorageFailure::OriginMismatch.to_string(),
                ));
            }
            if entry.origin.is_none() {
                return Err(ApiFailure::Invalid(
                    "A queued write has no server origin and cannot be replayed safely.".into(),
                ));
            }
        }
        pending.retain(|entry| entry.origin.as_ref() == Some(&origin));

        // One chain per resource key, in queue order. A chain is sent strictly in
        // sequence; chains are independent of each other.
        let mut chains: Vec<Vec<wms_sync::OutboxEntry>> = Vec::new();
        let mut chain_of: std::collections::BTreeMap<String, usize> =
            std::collections::BTreeMap::new();
        let mut stopped = std::collections::BTreeSet::new();
        let now = chrono::Utc::now();
        for entry in pending {
            if stopped.contains(&entry.resource_key) {
                continue;
            }
            if !wms_sync::rules::ready_to_claim(&entry, now) {
                stopped.insert(entry.resource_key.clone());
                continue;
            }
            match chain_of.get(&entry.resource_key) {
                Some(&index) => chains[index].push(entry),
                None => {
                    chain_of.insert(entry.resource_key.clone(), chains.len());
                    chains.push(vec![entry]);
                }
            }
        }

        let sent = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let transport_stopped = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let concurrency = DRAIN_CONCURRENCY.max(1).min(chains.len().max(1));
        futures_util::stream::iter(chains.into_iter().map(|chain| {
            let sent = std::sync::Arc::clone(&sent);
            let transport_stopped = std::sync::Arc::clone(&transport_stopped);
            async move {
                self.drain_chain(store, chain, &sent, &transport_stopped)
                    .await
            }
        }))
        .buffer_unordered(concurrency)
        .try_collect::<Vec<()>>()
        .await?;
        Ok(sent.load(std::sync::atomic::Ordering::SeqCst))
    }

    /// Sends ONE row's queued edits, in order, stopping at the first refusal that
    /// holds the row back. Runs concurrently with the other rows' chains.
    async fn drain_chain(
        &self,
        store: &dyn wms_sync::SyncStore,
        chain: Vec<wms_sync::OutboxEntry>,
        sent: &std::sync::atomic::AtomicUsize,
        transport_stopped: &std::sync::atomic::AtomicBool,
    ) -> Result<(), ApiFailure> {
        use std::sync::atomic::Ordering;
        for entry in chain {
            // A transport drop stops the pass: the remaining rows wait for the
            // next connectivity tick instead of each spending 30 seconds timing
            // out. Requests already in flight are allowed to finish.
            if transport_stopped.load(Ordering::SeqCst) {
                break;
            }
            let method = Method::from_bytes(entry.method.as_bytes())
                .map_err(|e| ApiFailure::Invalid(e.to_string()))?;
            if !store
                .claim_sending(&entry, chrono::Utc::now())
                .await
                .map_err(|e| ApiFailure::Invalid(e.to_string()))?
            {
                break;
            }
            let body = if entry.body.is_empty() {
                None
            } else {
                Some(entry.body)
            };
            // Do not outlive the storage claim, even when waiting for token refresh.
            let result = tokio::time::timeout(
                std::time::Duration::from_secs(120),
                self.send_with_refresh(
                    method,
                    &entry.path,
                    body,
                    entry.headers.get("Idempotency-Key").cloned(),
                ),
            )
            .await
            .unwrap_or_else(|_| {
                Err(ApiFailure::Invalid(
                    "Sending the queued change timed out.".into(),
                ))
            });
            match result {
                Ok(_) => {
                    store
                        .mark_sent(&entry.id)
                        .await
                        .map_err(|e| ApiFailure::Invalid(e.to_string()))?;
                    self.invalidate_write(
                        store,
                        &entry.method,
                        &entry.path,
                        entry.project_code.as_deref(),
                    )
                    .await?;
                    sent.fetch_add(1, Ordering::SeqCst);
                }
                Err(failure) => {
                    let status = failure.status();
                    let code = failure
                        .error()
                        .map(|error| error.code.as_str())
                        .unwrap_or("");
                    // A DELETE whose row is already gone means the work is done.
                    if status.is_some_and(|s| wms_sync::rules::is_already_applied(&entry.method, s))
                    {
                        store
                            .mark_sent(&entry.id)
                            .await
                            .map_err(|e| ApiFailure::Invalid(e.to_string()))?;
                        sent.fetch_add(1, Ordering::SeqCst);
                        continue;
                    }
                    // Key reuse is a 409 but NOT a version conflict: re-reading
                    // cannot fix a client that reused a key for different bytes.
                    // It is parked as refused, never as "keep mine or theirs".
                    if wms_sync::rules::is_idempotency_reuse(code) {
                        store
                            .mark_failed(&entry.id, &failure.to_string(), None)
                            .await
                            .map_err(|e| ApiFailure::Invalid(e.to_string()))?;
                        break;
                    }
                    if status.is_some_and(wms_sync::rules::is_conflict) {
                        let conflict_json = failure
                            .error()
                            .and_then(|error| error.conflict.as_ref())
                            .and_then(|conflict| serde_json::to_string(conflict).ok());
                        store
                            .mark_conflict(&entry.id, &failure.to_string(), conflict_json)
                            .await
                            .map_err(|e| ApiFailure::Invalid(e.to_string()))?;
                        break;
                    }
                    if (status.is_none() || status.is_some_and(wms_sync::rules::is_retryable))
                        && !wms_sync::rules::exhausted(entry.attempts.saturating_add(1))
                    {
                        let delay = wms_sync::rules::next_attempt_delay(entry.attempts);
                        let retry = chrono::Utc::now()
                            + chrono::Duration::from_std(delay)
                                .unwrap_or_else(|_| chrono::Duration::seconds(30));
                        store
                            .mark_failed(&entry.id, &failure.to_string(), Some(retry))
                            .await
                            .map_err(|e| ApiFailure::Invalid(e.to_string()))?;
                        if status.is_none() {
                            transport_stopped.store(true, Ordering::SeqCst);
                        }
                        // A blip is not a reason to stop the whole queue: the next
                        // row may well succeed. It DOES stop later edits of THIS
                        // row, though: those were typed against a state the failed
                        // request never established on the server.
                        break;
                    }
                    // Everything else is a refusal that will not heal: bad data,
                    // lost permission, or attempts exhausted.
                    store
                        .mark_failed(&entry.id, &failure.to_string(), None)
                        .await
                        .map_err(|e| ApiFailure::Invalid(e.to_string()))?;
                    break;
                }
            }
        }
        Ok(())
    }

    /// Reads JSON through the server and keeps the last good response for this
    /// origin. Only transport/timeout failures fall back; an HTTP refusal is an
    /// answer and must reach the caller unchanged.
    pub async fn cached_get<T: DeserializeOwned + Serialize>(
        &self,
        store: &dyn wms_sync::SyncStore,
        path: &str,
    ) -> Result<CachedRead<T>, ApiFailure> {
        if !wms_sync::origin::is_cacheable_get(path) {
            let data = self.get(path).await?;
            return Ok(CachedRead::live(data));
        }

        let key = self.cache_key(path);
        match self.get::<T>(path).await {
            Ok(data) => {
                let bytes = serde_json::to_vec(&data)?;
                // A cache failure must not hide a successful live read. The
                // storage layer applies the same limits to every writer.
                let _ = store
                    .cache_put(wms_sync::CachedResponse {
                        resource_key: key,
                        body: bytes,
                        fetched_at: chrono::Utc::now(),
                    })
                    .await;
                Ok(CachedRead::live(data))
            }
            Err(failure) if failure.is_offline() => {
                let Some(cached) = store
                    .cache_get(&key)
                    .await
                    .map_err(|error| ApiFailure::Invalid(error.to_string()))?
                else {
                    return Err(failure);
                };
                match serde_json::from_slice::<T>(&cached.body) {
                    Ok(data) => Ok(CachedRead::offline(data, cached.fetched_at)),
                    Err(_) => {
                        // One broken JSON document must not poison every later read
                        // on the same resource key. Drop just this entry and report
                        // the original transport failure honestly.
                        let _ = store.cache_drop_prefix(&key).await;
                        Err(failure)
                    }
                }
            }
            Err(failure) => Err(failure),
        }
    }

    /// Sends a JSON write once, or stores the exact request for `drain_outbox`.
    /// The idempotency key exists before the first attempt and is reused on every
    /// retry, including a 401 refresh replay.
    pub async fn send_or_queue<T: DeserializeOwned>(
        &self,
        store: &dyn wms_sync::SyncStore,
        method: &str,
        path: &str,
        body: &[u8],
        project_code: Option<&str>,
        idempotency_key: Option<&str>,
    ) -> Result<WriteOutcome<T>, ApiFailure> {
        let method = method.to_ascii_uppercase();
        let http_method = Method::from_bytes(method.as_bytes())
            .map_err(|error| ApiFailure::Invalid(error.to_string()))?;
        if !wms_sync::origin::is_queueable_write(&method, path) {
            return Err(ApiFailure::Invalid(
                "This request is auth/file traffic and cannot be queued.".into(),
            ));
        }
        // Validate JSON before touching the network. Replaying malformed bytes
        // later would only turn a local mistake into a permanent queued failure.
        if !body.is_empty() {
            serde_json::from_slice::<Value>(body)?;
        }
        let generated_key;
        let key = match idempotency_key {
            Some(key) => key,
            None => {
                generated_key = Uuid::new_v4().to_string();
                generated_key.as_str()
            }
        };
        let payload = (!body.is_empty()).then(|| body.to_vec());

        // A caller retrying Save with the same key gets the existing queue entry,
        // never a second request with different generated bytes.
        if let Some(existing) = self.find_queued_by_key(store, key).await? {
            return Ok(WriteOutcome::Queued {
                operation_id: existing.id,
            });
        }

        match self
            .send_with_refresh(http_method, path, payload, Some(key.to_string()))
            .await
        {
            Ok(value) => {
                let data = from_value(value).map_err(ApiFailure::Serialization)?;
                self.invalidate_write(store, &method, path, project_code)
                    .await?;
                Ok(WriteOutcome::Applied(data))
            }
            Err(failure) if failure.is_offline() => {
                let origin = self.origin();
                let entry = wms_sync::OutboxEntry {
                    id: Uuid::new_v4().to_string(),
                    origin: Some(origin),
                    resource_key: wms_sync::resource_keys::for_write(&method, path),
                    method,
                    path: path.to_string(),
                    project_code: project_code.map(str::to_string),
                    headers: [("Idempotency-Key".to_string(), key.to_string())]
                        .into_iter()
                        .collect(),
                    body: body.to_vec(),
                    status: wms_sync::OutboxStatus::Pending,
                    attempts: 0,
                    next_retry_at: None,
                    last_error: None,
                    conflict_json: None,
                    created_at: chrono::Utc::now(),
                };
                // A failed enqueue is NOT a queued success. The caller must show
                // that the edit was not kept rather than trusting a lost write.
                store
                    .enqueue(entry.clone())
                    .await
                    .map_err(|error| ApiFailure::Invalid(error.to_string()))?;
                Ok(WriteOutcome::Queued {
                    operation_id: entry.id,
                })
            }
            Err(failure) => Err(failure),
        }
    }

    /// "Keep mine": re-stamp the queued body with the version the server reported
    /// in its 409 and put it back in the queue.
    ///
    /// Returns false when the entry is not in conflict, or when its body is not
    /// a JSON object.
    pub async fn keep_mine(
        &self,
        store: &dyn wms_sync::SyncStore,
        id: &str,
    ) -> Result<bool, ApiFailure> {
        let Some(entry) = find_entry(store, id).await? else {
            return Ok(false);
        };
        let Some(conflict_json) = entry.conflict_json.as_deref() else {
            return Ok(false);
        };
        let Ok(conflict) = serde_json::from_str::<wms_contract::ConflictBody>(conflict_json) else {
            return Ok(false);
        };
        let restamped = if conflict.resource == "report_document" {
            restamp_report_version(&entry.body, &conflict)
        } else {
            wms_sync::rules::restamp_version(&entry.body, conflict.current_version)
        };
        let Some(body) = restamped else {
            return Ok(false);
        };
        store
            .requeue_with_body(&entry.id, body)
            .await
            .map_err(|e| ApiFailure::Invalid(e.to_string()))?;
        Ok(true)
    }

    /// "Use the server's": drop the queued edit. The row on the server is already
    /// the winner, so there is nothing to send — the screen reloads and shows it.
    pub async fn use_server_version(
        &self,
        store: &dyn wms_sync::SyncStore,
        id: &str,
    ) -> Result<bool, ApiFailure> {
        let Some(entry) = find_entry(store, id).await? else {
            return Ok(false);
        };
        if entry.status != wms_sync::OutboxStatus::Conflict {
            return Ok(false);
        }
        store
            .discard(&entry.id)
            .await
            .map_err(|e| ApiFailure::Invalid(e.to_string()))?;
        // The server's version won, so every cached read of that row is stale in
        // the other direction: the screen must not keep showing the edit that was
        // just thrown away.
        let _ = self
            .invalidate_write(
                store,
                &entry.method,
                &entry.path,
                entry.project_code.as_deref(),
            )
            .await;
        Ok(true)
    }

    /// The server-scoped key that outbox writes and pull invalidation use.
    pub fn cache_key(&self, path: &str) -> String {
        wms_sync::origin::scoped_cache_key(&self.origin(), &wms_sync::origin::request_key(path))
    }

    async fn invalidate_write(
        &self,
        store: &dyn wms_sync::SyncStore,
        method: &str,
        path: &str,
        project_code: Option<&str>,
    ) -> Result<(), ApiFailure> {
        let project = project_code
            .map(str::to_string)
            .or_else(|| project_from_path(path));
        let prefixes = wms_sync::origin::scoped_prefixes(
            &self.origin(),
            &wms_sync::cache_keys::invalidate_for(method, path, project.as_deref()),
        );
        for prefix in prefixes {
            store
                .cache_drop_prefix(&prefix)
                .await
                .map_err(|error| ApiFailure::Invalid(error.to_string()))?;
        }
        Ok(())
    }

    async fn find_queued_by_key(
        &self,
        store: &dyn wms_sync::SyncStore,
        key: &str,
    ) -> Result<Option<wms_sync::OutboxEntry>, ApiFailure> {
        let origin = self.origin();
        Ok(store
            .pending()
            .await
            .map_err(|error| ApiFailure::Invalid(error.to_string()))?
            .into_iter()
            .find(|entry| {
                entry.origin.as_ref() == Some(&origin)
                    && entry
                        .headers
                        .get("Idempotency-Key")
                        .is_some_and(|saved| saved == key)
            }))
    }
}

/// Finds one queued entry by id. `pending()` already returns everything the queue
/// holds, conflict and failed entries included, so the lookup needs no new store
/// method — and a method that could disagree with `pending()` about what "queued"
/// means would be a second truth.
async fn find_entry(
    store: &dyn wms_sync::SyncStore,
    id: &str,
) -> Result<Option<wms_sync::OutboxEntry>, ApiFailure> {
    Ok(store
        .pending()
        .await
        .map_err(|e| ApiFailure::Invalid(e.to_string()))?
        .into_iter()
        .find(|entry| entry.id == id))
}

// Re-applying a draft may override a later revision of the SAME report only.
// Never change the weld-map version or replay a draft onto a new link.
pub(crate) fn restamp_report_version(
    body: &[u8],
    conflict: &wms_contract::ConflictBody,
) -> Option<Vec<u8>> {
    let report = conflict.current.as_ref()?;
    if report["canReapply"].as_bool() != Some(true) || conflict.current_version <= 0 {
        return None;
    }
    let kind = report["reportKind"].as_str()?;
    let mut value: serde_json::Value = serde_json::from_slice(body).ok()?;
    // Batch retries need a whole-batch review. Never silently advance one row.
    let seen = value.get_mut("reportVersions")?.get_mut(kind)?;
    if seen["reportId"].as_i64() != Some(conflict.id) {
        return None;
    }
    seen["version"] = serde_json::json!(conflict.current_version);
    serde_json::to_vec(&value).ok()
}
