//! Poll remote change notices without treating them as rows or overwriting
//! anything queued locally. A cursor is saved only after its cache work.
use std::collections::BTreeSet;

use chrono::{DateTime, SecondsFormat, TimeDelta, Utc};
use serde::{Deserialize, Serialize};
use wms_contract::{ChangeEntry, ChangesResult};
use wms_sync::SyncStore;

use crate::{ApiFailure, WmsApi, encode, encode_query};

const PAGE_SIZE: usize = 500;
const PAGE_BUDGET: usize = 8;
const MAX_SEEN: usize = 8_192;
const OVERLAP: TimeDelta = TimeDelta::minutes(2);

#[derive(Debug, Clone, Serialize, Deserialize, PartialOrd, Ord, PartialEq, Eq)]
struct Notice {
    stamp: DateTime<Utc>,
    entity: String,
    id: i64,
    deleted: bool,
}

impl From<ChangeEntry> for Notice {
    fn from(entry: ChangeEntry) -> Self {
        Self {
            stamp: entry.updated_at,
            entity: entry.entity,
            id: entry.id,
            deleted: entry.deleted,
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct Backlog {
    since: DateTime<Utc>,
    cursor: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Checkpoint {
    observed_at: Option<DateTime<Utc>>,
    seen: BTreeSet<Notice>,
    backlog: Option<Backlog>,
}

impl WmsApi {
    /// Poll one scope, return whether visible data may have changed. This does
    /// not read, replay, discard, or overwrite anything in the outbox.
    pub async fn poll_change_feed(
        &self,
        store: &dyn SyncStore,
        project: Option<&str>,
    ) -> Result<bool, ApiFailure> {
        let _guard = self.feed_lock.lock().await;
        let session = self
            .session_tokens()
            .await
            .ok_or(ApiFailure::Unauthorized)?;
        let code = project.map(encode);
        let route = match &code {
            Some(code) => format!("/api/v1/projects/{code}/changes"),
            None => "/api/v1/changes".into(),
        };
        let origin = self.origin();
        let key = format!(
            "feed-v1|{origin}|{}|{}|{route}",
            session.org_id, session.user_id
        );
        let mut state = match store.meta_get(&key).await.map_err(storage)? {
            Some(raw) => serde_json::from_str::<Checkpoint>(&raw).unwrap_or_default(),
            None => Checkpoint::default(),
        };
        let initial = state.observed_at.is_none() && state.backlog.is_none();
        let (since, mut cursor) = if let Some(saved) = state.backlog.take() {
            (Some(saved.since), Some(saved.cursor))
        } else {
            (state.observed_at.map(|stamp| stamp - OVERLAP), None)
        };

        let mut prefixes = BTreeSet::new();
        for index in 0..PAGE_BUDGET {
            let mut query = vec![("limit".into(), PAGE_SIZE.to_string())];
            if let Some(since) = since {
                query.push((
                    "since".into(),
                    since.to_rfc3339_opts(SecondsFormat::Micros, true),
                ));
            }
            if let Some(cursor) = &cursor {
                query.push(("cursor".into(), cursor.clone()));
            }
            let response: ChangesResult = self
                .get(&format!("{route}?{}", encode_query(&query)))
                .await?;
            for change in response.changes {
                let notice = Notice::from(change);
                if state.seen.insert(notice.clone()) {
                    prefixes.extend(wms_sync::cache_keys::invalidate_for_entity(
                        &notice.entity,
                        code.as_deref(),
                    ));
                }
            }
            if !response.has_more {
                let now = response.server_time;
                state.observed_at = Some(now);
                state.seen.retain(|notice| notice.stamp >= now - OVERLAP);
                break;
            }
            let next = response
                .next_cursor
                .filter(|value| !value.is_empty() && Some(value) != cursor.as_ref())
                .ok_or_else(|| {
                    ApiFailure::Invalid("The change feed returned no advancing cursor.".into())
                })?;
            cursor = Some(next.clone());
            if index + 1 == PAGE_BUDGET {
                state.backlog = Some(Backlog {
                    since: since.unwrap_or(response.server_time - OVERLAP),
                    cursor: next,
                });
            }
        }

        // Old entries can be replayed once after an unusually large burst,
        // but keeping an unbounded checkpoint in the offline store is worse.
        while state.seen.len() > MAX_SEEN {
            state.seen.pop_first();
        }
        // A token refresh keeps the same user; a logout or account switch does
        // not. Never apply a completed pull for a stale session.
        if !self
            .session_tokens()
            .await
            .is_some_and(|now| (now.org_id, now.user_id) == (session.org_id, session.user_id))
        {
            return Err(ApiFailure::Unauthorized);
        }
        for prefix in &prefixes {
            let scoped = wms_sync::origin::scoped_cache_key(&origin, prefix);
            store.cache_drop_prefix(&scoped).await.map_err(storage)?;
        }
        store
            .meta_set(&key, &serde_json::to_string(&state)?)
            .await
            .map_err(storage)?;
        // On first contact, refresh any pre-feed screen snapshot without
        // replaying the database's entire history.
        Ok(initial || !prefixes.is_empty())
    }
}

fn storage(error: wms_sync::StorageFailure) -> ApiFailure {
    ApiFailure::Invalid(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{http_server, session};
    use chrono::Duration;
    use serde_json::json;
    use wms_storage::SqliteStore;
    use wms_sync::CachedResponse;

    fn page(time: &str, changes: Vec<serde_json::Value>, next: Option<&str>) -> Vec<u8> {
        serde_json::to_vec(&json!({
            "changes": changes,
            "serverTime": time,
            "hasMore": next.is_some(),
            "nextCursor": next,
        }))
        .unwrap()
    }

    fn change(entity: &str, id: i64, deleted: bool) -> serde_json::Value {
        json!({
            "entity": entity, "id": id, "deleted": deleted,
            "projectCode": "A_1", "updatedAt": "2026-12-13T03:01:00Z",
        })
    }

    #[tokio::test]
    async fn a_second_client_catches_up_and_does_not_replay_after_restart() {
        let weld = change("weld_map_row", 1, false);
        let report = change("report_document", 9, false);
        let (address, server) = http_server(vec![
            ("200 OK", page("2026-12-13T03:00:00Z", vec![], None)),
            ("503 Service Unavailable", vec![]),
            (
                "200 OK",
                page("2026-12-13T03:01:03Z", vec![weld.clone()], Some("page-1")),
            ),
            (
                "200 OK",
                page("2026-12-13T03:01:03Z", vec![report.clone()], None),
            ),
            (
                "200 OK",
                page("2026-12-13T03:01:24Z", vec![weld, report], None),
            ),
        ]);
        let api = WmsApi::new(&address).unwrap();
        api.restore_session(&session("refresh", "access")).await;
        let temp = tempfile::tempdir().unwrap();
        let db = temp.path().join("client-b.db");
        let store = SqliteStore::open(&db).unwrap();
        let key = api.cache_key("/api/v1/projects/A_1/data-control?page=1");
        let neighbor = api.cache_key("/api/v1/projects/A-1/data-control?page=1");
        let old_origin = "https://staging.example|/api/v1/projects/A_1/data-control?page=1";
        let queue = wms_sync::OutboxEntry {
            id: "local-draft".to_owned(),
            origin: Some(api.origin()),
            resource_key: key.clone(),
            method: "PATCH".into(),
            path: "/api/v1/projects/A_1/data-control/rows".into(),
            project_code: Some("A_1".into()),
            headers: Default::default(),
            body: b"local unsent text".to_vec(),
            status: wms_sync::OutboxStatus::Pending,
            attempts: 0,
            next_retry_at: None,
            last_error: None,
            conflict_json: None,
            created_at: Utc::now(),
        };
        assert!(api.poll_change_feed(&store, Some("A_1")).await.unwrap());
        for resource_key in [key.as_str(), neighbor.as_str(), old_origin] {
            store
                .cache_put(CachedResponse {
                    resource_key: resource_key.to_owned(),
                    body: b"old grid".to_vec(),
                    fetched_at: Utc::now() - Duration::seconds(30),
                })
                .await
                .unwrap();
        }
        store.enqueue(queue.clone()).await.unwrap();
        let before = store
            .meta_get(&format!(
                "feed-v1|{}|1|1|/api/v1/projects/A_1/changes",
                api.origin()
            ))
            .await
            .unwrap();
        assert!(api.poll_change_feed(&store, Some("A_1")).await.is_err());
        assert!(store.cache_get(&key).await.unwrap().is_some());
        assert_eq!(
            store
                .meta_get(&format!(
                    "feed-v1|{}|1|1|/api/v1/projects/A_1/changes",
                    api.origin()
                ))
                .await
                .unwrap(),
            before
        );

        assert!(api.poll_change_feed(&store, Some("A_1")).await.unwrap());
        assert!(store.cache_get(&key).await.unwrap().is_none());
        assert!(store.cache_get(&neighbor).await.unwrap().is_some());
        assert!(store.cache_get(old_origin).await.unwrap().is_some());
        assert_eq!(store.pending().await.unwrap()[0].body, queue.body);
        store
            .cache_put(CachedResponse {
                resource_key: key.clone(),
                body: b"new grid".to_vec(),
                fetched_at: Utc::now(),
            })
            .await
            .unwrap();
        drop(store);
        let restarted = WmsApi::new(&address).unwrap();
        restarted
            .restore_session(&session("refresh2", "access2"))
            .await;
        let store = SqliteStore::open(&db).unwrap();
        assert!(
            !restarted
                .poll_change_feed(&store, Some("A_1"))
                .await
                .unwrap()
        );
        assert_eq!(
            store.cache_get(&key).await.unwrap().unwrap().body,
            b"new grid"
        );

        let requests = server.join().unwrap();
        let line = |index: usize| {
            String::from_utf8_lossy(&requests[index])
                .lines()
                .next()
                .unwrap()
                .to_owned()
        };
        assert!(!line(0).contains("since="));
        assert_eq!(line(1), line(2));
        assert!(line(3).contains("cursor=page-1"));
        assert!(!line(4).contains("cursor="));
    }
}

#[cfg(test)]
#[path = "changes_smoke.rs"]
mod smoke;
