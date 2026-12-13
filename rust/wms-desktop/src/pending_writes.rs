//! Review the signed-in user's locally stored changes for the active project.
//! A report conflict stays blocked until the user has compared the draft with
//! the server's version and makes a supported, explicit decision.

use std::sync::Arc;

use dioxus::prelude::*;
use wms_api::WmsApi;
use wms_contract::ConflictBody;
use wms_storage::SqliteStore;
use wms_sync::{OutboxEntry, OutboxStatus, SyncStore};

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct QueueCounts {
    pub pending: usize,
    pub blocked: usize,
}

impl QueueCounts {
    pub fn from_entries(entries: &[OutboxEntry]) -> Self {
        let blocked = entries
            .iter()
            .filter(|entry| {
                matches!(entry.status, OutboxStatus::Conflict)
                    || (entry.status == OutboxStatus::Failed && entry.next_retry_at.is_none())
            })
            .count();
        Self {
            pending: entries.len() - blocked,
            blocked,
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
struct QueueScope {
    origin: wms_sync::ServerOrigin,
    project_code: String,
}

impl QueueScope {
    fn contains(&self, entry: &OutboxEntry) -> bool {
        // A legacy origin/project may not be guessed. The queue is already
        // per-account because the app supplies that signed-in user's store.
        entry.origin.as_ref() == Some(&self.origin)
            && entry.project_code.as_deref() == Some(self.project_code.as_str())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Decision {
    KeepMine,
    Discard,
}

impl Decision {
    fn available(self, scope: &QueueScope, entry: &OutboxEntry) -> bool {
        scope.contains(entry)
            && match self {
                Self::KeepMine => report_draft(entry).is_some(),
                Self::Discard => !matches!(entry.status, OutboxStatus::Sending),
            }
    }
}

async fn apply_decision(
    api: &WmsApi,
    store: &dyn SyncStore,
    scope: &QueueScope,
    expected: &OutboxEntry,
    decision: Decision,
) -> Result<&'static str, String> {
    // Do not act on a stale button, stale confirmation or previous scope.
    // Storage independently refuses to discard an already claimed write.
    if api.origin() != scope.origin || !decision.available(scope, expected) {
        return Err("That change is no longer available in this project.".into());
    }
    if !store
        .pending()
        .await
        .map_err(|err| err.to_string())?
        .iter()
        .any(|current| current == expected)
    {
        return Err(
            "That change has already moved. Review its current state before deciding.".into(),
        );
    }
    match decision {
        Decision::KeepMine => {
            // This makes only the chosen entry eligible. The normal background
            // sender owns delivery, checks origin, and respects resource order.
            match api.keep_mine(store, &expected.id).await {
                Ok(true) => Ok(
                    "Your version was queued for sending. The server still checks it before saving.",
                ),
                Ok(false) => Err(
                    "This draft could not be reapplied safely. It remains on this computer.".into(),
                ),
                Err(err) => Err(err.to_string()),
            }
        }
        Decision::Discard if expected.status == OutboxStatus::Conflict => {
            match api.use_server_version(store, &expected.id).await {
                Ok(true) => {
                    Ok("Your queued draft was discarded. The server version was not changed.")
                }
                Ok(false) => Err("The change is no longer in conflict.".into()),
                Err(err) => Err(err.to_string()),
            }
        }
        Decision::Discard => {
            store
                .discard(&expected.id)
                .await
                .map_err(|err| err.to_string())?;
            Ok("Your queued draft was discarded.")
        }
    }
}

#[component]
pub fn PendingWrites(
    api: ReadSignal<Arc<WmsApi>>,
    store: ReadSignal<Arc<SqliteStore>>,
    project_code: String,
    on_close: EventHandler<()>,
) -> Element {
    let api = api.read().clone();
    let store = store.read().clone();
    let scope = QueueScope {
        origin: api.origin(),
        project_code,
    };
    let mut entries = use_signal(|| None::<Vec<OutboxEntry>>);
    let mut notice = use_signal(|| None::<Result<&'static str, String>>);
    let mut load_error = use_signal(|| None::<String>);
    let mut confirm = use_signal(|| None::<OutboxEntry>);
    let mut busy = use_signal(|| false);

    let (watch_store, watch_scope) = (store.clone(), scope.clone());
    use_future(move || {
        let (store, scope) = (watch_store.clone(), watch_scope.clone());
        async move {
            let mut timer = tokio::time::interval(std::time::Duration::from_secs(2));
            timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                timer.tick().await;
                match store.pending().await {
                    Ok(rows) => {
                        let mut rows: Vec<_> =
                            rows.into_iter().filter(|e| scope.contains(e)).collect();
                        rows.sort_by_key(|e| match e.status {
                            OutboxStatus::Conflict => 0,
                            OutboxStatus::Failed if e.next_retry_at.is_none() => 1,
                            _ => 2,
                        });
                        if entries.peek().as_ref() != Some(&rows) {
                            entries.set(Some(rows));
                        }
                        if load_error.peek().is_some() {
                            load_error.set(None);
                        }
                    }
                    Err(error) => {
                        let msg = error.to_string();
                        if load_error.peek().as_deref() != Some(&msg) {
                            load_error.set(Some(msg));
                        }
                    }
                }
            }
        }
    });

    let decide = EventHandler::new({
        let scope = scope.clone();
        move |(decision, entry): (Decision, OutboxEntry)| {
            if busy() {
                return;
            }
            busy.set(true);
            notice.set(None);
            let (api, store, scope) = (api.clone(), store.clone(), scope.clone());
            spawn(async move {
                let result = apply_decision(&api, store.as_ref(), &scope, &entry, decision).await;
                // Hide the just-acted-on snapshot immediately. The timer
                // reloads the true state (including a possible second 409).
                if result.is_ok() {
                    entries.with_mut(|rows| {
                        if let Some(rows) = rows {
                            rows.retain(|row| row.id != entry.id);
                        }
                    });
                }
                notice.set(Some(result));
                confirm.set(None);
                busy.set(false);
            });
        }
    });

    let confirmation = confirm();
    let closing = move |_| {
        if !busy() {
            on_close.call(());
        }
    };
    rsx! {
        if confirmation.is_none() {
        QueuePanel {
            project_code: scope.project_code.clone(),
            on_close: closing,
            if let Some(result) = notice() {
                match result {
                    Ok(text) => rsx! { p { role: "status", "{text}" } },
                    Err(text) => rsx! { p { class: "field-error", role: "alert", "{text}" } },
                }
            }
            if let Some(message) = load_error() {
                p { class: "field-error", role: "alert", "Could not read changes on this computer: {message}" }
            } else if let Some(rows) = entries() {
                if rows.is_empty() {
                    crate::ui::EmptyState {
                        title: "No queued changes for this project".to_string(),
                        detail: Some("The banner can also include changes for another project or server.".into()),
                    }
                }
                for entry in rows {
                    div { class: "card", key: "{entry.id}",
                        div { class: "card-body",
                            StatePill { status: entry.status, retrying: entry.next_retry_at.is_some() }
                            p { class: "row-meta", "{entry.method} {entry.path} / {made_at(&entry)}" }
                            if entry.status == OutboxStatus::Conflict {
                                p { "{conflict_summary(&entry)}" }
                                if let Some(draft) = report_draft(&entry) {
                                    p { "Your draft: {draft}" }
                                }
                            } else if let Some(next) = entry.next_retry_at {
                                p { "Will try again at {retry_at(next)}." }
                            } else if let Some(message) = entry.last_error.as_ref() {
                                p { "{message}" }
                            }
                            div { class: "toolbar",
                                if Decision::KeepMine.available(&scope, &entry) {
                                    button {
                                        class: "btn sm",
                                        r#type: "button",
                                        disabled: busy(),
                                        onclick: {
                                            let entry = entry.clone();
                                            move |_| decide.call((Decision::KeepMine, entry.clone()))
                                        },
                                        "Keep mine"
                                    }
                                }
                                if Decision::Discard.available(&scope, &entry) {
                                    button {
                                        class: "btn sm danger",
                                        r#type: "button",
                                        disabled: busy(),
                                        onclick: move |_| confirm.set(Some(entry.clone())),
                                        "Discard draft"
                                    }
                                }
                            }
                        }
                    }
                }
            } else {
                p { role: "status", "Reading changes saved on this computer…" }
            }
        }
        } else if let Some(entry) = confirmation {
            wms_ui::ConfirmDialog {
                open: true,
                title: "Discard this draft?".to_string(),
                message: "This removes the saved draft from this computer. It does not undo a change already on the server.".to_string(),
                confirm_label: "Discard draft".to_string(),
                danger: true,
                busy: busy(),
                on_confirm: move |_| decide.call((Decision::Discard, entry.clone())),
                on_cancel: move |_| {
                    if !busy() { confirm.set(None); }
                }
            }
        }
    }
}

#[component]
fn QueuePanel(project_code: String, on_close: EventHandler<()>, children: Element) -> Element {
    rsx! {
        div { class: "scrim",
            onclick: move |_| on_close.call(()),
            onkeydown: move |event| {
                if event.key() == Key::Escape {
                    event.stop_propagation();
                    on_close.call(());
                }
            },
            div {
                id: "sync-review-panel",
                onmounted: move |_| crate::ui::focus_mounted_modal("sync-review-panel", "#review-sync-changes, main button"),
                class: "dialog",
                role: "dialog",
                "aria-modal": "true",
                "aria-label": "Review sync changes",
                tabindex: "-1",
                onclick: move |event| event.stop_propagation(),
                header {
                    div {
                        h2 { "Review sync changes" }
                        p { class: "hint", "Project {project_code}. Waiting changes are saved on this computer and have not been confirmed on the server." }
                    }
                    button { class: "btn sm", r#type: "button", onclick: move |_| on_close.call(()), "Close" }
                }
                div { class: "dialog-body", {children} }
            }
        }
    }
}

fn report_draft(entry: &OutboxEntry) -> Option<String> {
    if entry.status != OutboxStatus::Conflict
        || entry.method != "PATCH"
        || !entry.path.ends_with("/data-control/rows")
    {
        return None;
    }
    let conflict: ConflictBody = serde_json::from_str(entry.conflict_json.as_deref()?).ok()?;
    let current = conflict.current.as_ref()?;
    if conflict.resource != "report_document"
        || conflict.current_version <= 0
        || conflict.id <= 0
        || current["canReapply"].as_bool() != Some(true)
    {
        return None;
    }
    let body: serde_json::Value = serde_json::from_slice(&entry.body).ok()?;
    let kind = current["reportKind"].as_str()?;
    let saved = body["reportVersions"].get(kind)?;
    if saved["reportId"].as_i64() != Some(conflict.id) {
        return None;
    }
    let values = body["values"].as_object()?;
    // Do not reapply unrelated fields that the panel cannot compare.
    if values
        .keys()
        .any(|key| !conflict.changed_fields.contains(key))
    {
        return None;
    }
    let changes: Vec<_> = conflict
        .changed_fields
        .iter()
        .filter_map(|field| {
            let value = values.get(field)?;
            Some(format!(
                "{field}: {}",
                value
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .unwrap_or("(clear)")
            ))
        })
        .collect();
    (!changes.is_empty()).then(|| changes.join("; "))
}

/// Names who changed the row, when the 409 body told us. A conflict the person
/// cannot see the other side of is a conflict they cannot decide.
fn conflict_summary(entry: &OutboxEntry) -> String {
    let fallback = "Somebody else changed this row first.".to_string();
    let Some(json) = entry.conflict_json.as_deref() else {
        return fallback;
    };
    let Ok(conflict) = serde_json::from_str::<ConflictBody>(json) else {
        return fallback;
    };

    if conflict.resource == "report_document" {
        let current = conflict.current.as_ref();
        let number = current
            .and_then(|doc| doc["reportNo"].as_str())
            .unwrap_or("not linked");
        let date = current
            .and_then(|doc| doc["reportDate"].as_str())
            .unwrap_or("no date");
        let notes = current
            .and_then(|doc| doc["notes"].as_str())
            .unwrap_or("no notes");
        let action = if report_draft(entry).is_some() {
            "Review the current values before choosing Keep mine."
        } else {
            "Reload the joint before editing that report again. Your queued draft is still here."
        };
        return format!("Current report: {number}, {date}, {notes}. {action}");
    }

    let who = conflict
        .changed_by
        .as_ref()
        .map(|user| user.display_name.clone())
        .unwrap_or_else(|| "Somebody else".into());
    let when = conflict
        .changed_at
        .map(|at| {
            at.with_timezone(&chrono::Local)
                .format(" on %d-%m-%Y at %H:%M")
                .to_string()
        })
        .unwrap_or_default();

    format!(
        "{who} changed this row{when}. Yours was written against version {}; the server is on {}.",
        conflict.expected_version, conflict.current_version
    )
}

/// Formats an instant in the machine's own timezone: an outbox entry is a record
/// of something the user typed at their desk, so UTC would read as the wrong hour.
fn made_at(entry: &OutboxEntry) -> String {
    entry
        .created_at
        .with_timezone(&chrono::Local)
        .format("%d-%m-%Y %H:%M")
        .to_string()
}

fn retry_at(next: chrono::DateTime<chrono::Utc>) -> String {
    next.with_timezone(&chrono::Local)
        .format("%H:%M:%S")
        .to_string()
}

/// The queue's four states, each a pill so the word and the colour always travel
/// together: waiting is neutral, sending is in progress, a conflict and a failure
/// both need a person and both read red.
#[component]
fn StatePill(status: OutboxStatus, #[props(default = false)] retrying: bool) -> Element {
    let (tone, label) = match status {
        OutboxStatus::Pending => ("neutral", "Saved here, waiting to sync"),
        OutboxStatus::Sending => ("info", "Sending"),
        OutboxStatus::Conflict => ("warn", "Needs your decision"),
        OutboxStatus::Failed if retrying => ("info", "Waiting to retry"),
        OutboxStatus::Failed => ("bad", "Needs review"),
    };
    rsx! {
        crate::ui::Pill { tone: tone.to_string(), label: label.to_string() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(status: OutboxStatus) -> OutboxEntry {
        OutboxEntry {
            id: "1".into(),
            origin: None,
            resource_key: "POST:/x".into(),
            method: "POST".into(),
            path: "/x".into(),
            project_code: None,
            headers: Default::default(),
            body: b"{}".to_vec(),
            status,
            attempts: 0,
            next_retry_at: None,
            last_error: None,
            conflict_json: None,
            created_at: chrono::Utc::now(),
        }
    }

    fn report_conflict(origin: &wms_sync::ServerOrigin) -> OutboxEntry {
        let mut row = entry(OutboxStatus::Conflict);
        row.origin = Some(origin.clone());
        row.project_code = Some("P".into());
        row.method = "PATCH".into();
        row.path = "/api/v1/projects/P/data-control/rows".into();
        row.body = serde_json::to_vec(&serde_json::json!({
            "reportVersions": {"Summary": {"reportId": 18, "version": 5}},
            "values": {"summaryRemark": "my draft"}
        }))
        .unwrap();
        row.conflict_json = Some(
            serde_json::json!({
                "resource": "report_document", "id": 18, "expectedVersion": 5,
                "currentVersion": 7, "changedFields": ["summaryRemark"],
                "current": {"reportKind": "Summary", "canReapply": true, "notes": "server"}
            })
            .to_string(),
        );
        row
    }

    #[test]
    fn keep_mine_is_only_offered_for_a_valid_single_shared_report_draft() {
        let api = WmsApi::new("http://127.0.0.1:6123").unwrap();
        let scope = QueueScope {
            origin: api.origin(),
            project_code: "P".into(),
        };
        let row = report_conflict(&scope.origin);
        assert_eq!(
            report_draft(&row).as_deref(),
            Some("summaryRemark: my draft")
        );
        assert!(Decision::KeepMine.available(&scope, &row));

        let mut batch = row.clone();
        batch.path.push_str(":batch");
        assert!(!Decision::KeepMine.available(&scope, &batch));
        let mut malformed = row.clone();
        malformed.conflict_json = None;
        assert!(!Decision::KeepMine.available(&scope, &malformed));
        let mut changed_link = row.clone();
        let conflict = changed_link.conflict_json.take().unwrap();
        changed_link.conflict_json = Some(conflict.replace(r#""id":18"#, r#""id":22"#));
        assert!(!Decision::KeepMine.available(&scope, &changed_link));
        let mut forbidden = row.clone();
        let conflict = forbidden.conflict_json.take().unwrap();
        forbidden.conflict_json =
            Some(conflict.replace(r#""canReapply":true"#, r#""canReapply":false"#));
        assert!(!Decision::KeepMine.available(&scope, &forbidden));
        let mut mixed = row.clone();
        let mut mixed_body: serde_json::Value = serde_json::from_slice(&mixed.body).unwrap();
        mixed_body["values"]["location"] = serde_json::json!("not reviewed by this panel");
        mixed.body = serde_json::to_vec(&mixed_body).unwrap();
        assert!(!Decision::KeepMine.available(&scope, &mixed));
    }

    #[tokio::test]
    async fn decisions_recheck_current_project_origin_and_saved_snapshot_before_writing() {
        let api = WmsApi::new("http://127.0.0.1:6123").unwrap();
        let other = WmsApi::new("http://127.0.0.1:6124").unwrap();
        let scope = QueueScope {
            origin: api.origin(),
            project_code: "P".into(),
        };
        let store = SqliteStore::open_in_memory().unwrap();
        let row = report_conflict(&api.origin());
        store.enqueue(row.clone()).await.unwrap();
        let mut wrong_project = row.clone();
        wrong_project.project_code = Some("OTHER".into());
        let mut wrong_origin = row.clone();
        wrong_origin.origin = Some(other.origin());
        let mut unknown_origin = row.clone();
        unknown_origin.origin = None;
        let mut stale = row.clone();
        stale.body.push(b' ');
        for invalid in [&wrong_project, &wrong_origin, &unknown_origin, &stale] {
            assert!(
                apply_decision(&api, &store, &scope, invalid, Decision::KeepMine)
                    .await
                    .is_err()
            );
            assert!(
                apply_decision(&api, &store, &scope, invalid, Decision::Discard)
                    .await
                    .is_err()
            );
        }
        assert!(
            apply_decision(&other, &store, &scope, &row, Decision::KeepMine)
                .await
                .is_err()
        );
        assert_eq!(store.pending().await.unwrap(), vec![row.clone()]);

        apply_decision(&api, &store, &scope, &row, Decision::KeepMine)
            .await
            .unwrap();
        let queued = store.pending().await.unwrap().pop().unwrap();
        assert_eq!(queued.status, OutboxStatus::Pending);
        assert_eq!(queued.headers, row.headers);
        let body: serde_json::Value = serde_json::from_slice(&queued.body).unwrap();
        assert_eq!(body["reportVersions"]["Summary"]["version"], 7);
        assert!(
            apply_decision(&api, &store, &scope, &row, Decision::Discard)
                .await
                .is_err()
        );
        apply_decision(&api, &store, &scope, &queued, Decision::Discard)
            .await
            .unwrap();
        assert!(store.pending().await.unwrap().is_empty());
    }

    #[test]
    fn the_sidebar_and_the_queue_agree_on_what_needs_attention() {
        let mut retryable = entry(OutboxStatus::Failed);
        retryable.next_retry_at = Some(chrono::Utc::now() + chrono::Duration::seconds(30));
        let rows = vec![
            entry(OutboxStatus::Pending),
            entry(OutboxStatus::Sending),
            entry(OutboxStatus::Conflict),
            entry(OutboxStatus::Failed),
            retryable,
        ];
        let counts = QueueCounts::from_entries(&rows);
        assert_eq!(counts.pending, 3);
        assert_eq!(counts.blocked, 2);
    }
}
