//! Review the signed-in user's locally stored changes for the active project.
//! A report conflict stays blocked until the user has compared the draft with
//! the server's version and makes a supported, explicit decision.

use std::sync::Arc;

use dioxus::prelude::*;
use serde_json::Value;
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

    fn review_rows(&self, mut rows: Vec<OutboxEntry>) -> Vec<OutboxEntry> {
        rows.retain(|entry| self.contains(entry));
        rows.sort_by_key(|entry| match entry.status {
            OutboxStatus::Conflict => 0,
            OutboxStatus::Failed if entry.next_retry_at.is_none() => 1,
            _ => 2,
        });
        rows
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
    on_changed: EventHandler<()>,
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
                        let rows = scope.review_rows(rows);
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
                if result.is_ok() {
                    // Keeping mine is not delivery: read the actual queued
                    // state instead of briefly making this list look empty.
                    match store.pending().await {
                        Ok(rows) => {
                            entries.set(Some(scope.review_rows(rows)));
                            load_error.set(None);
                        }
                        Err(error) => load_error.set(Some(error.to_string())),
                    }
                    on_changed.call(());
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
                        title: "No local drafts waiting here".to_string(),
                        detail: Some("This list is not a confirmation that the server is up to date.".into()),
                    }
                }
                for entry in rows {
                    DraftCard {
                        key: "{entry.id}",
                        can_keep: Decision::KeepMine.available(&scope, &entry),
                        can_discard: Decision::Discard.available(&scope, &entry),
                        busy: busy(),
                        on_keep: {
                            let entry = entry.clone();
                            move |_| decide.call((Decision::KeepMine, entry.clone()))
                        },
                        on_discard: {
                            let entry = entry.clone();
                            move |_| confirm.set(Some(entry.clone()))
                        },
                        entry,
                    }
                }
            } else {
                p { role: "status", "Reading changes saved on this computer…" }
            }
        }
        } else if let Some(entry) = confirmation {
            div {
                id: "sync-discard-focus-scope",
                tabindex: "-1",
                onmounted: move |_| crate::ui::focus_mounted_modal("sync-discard-focus-scope", "#sync-review-panel, #review-sync-changes, main button"),
                onkeydown: move |event| {
                    if event.key() == Key::Escape && !busy() {
                        event.stop_propagation();
                        confirm.set(None);
                    }
                },
                wms_ui::ConfirmDialog {
                    open: true,
                    title: "Discard this draft?".to_string(),
                    message: "The saved draft will be removed from this computer. This will not undo a change that already reached the server.".to_string(),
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
                class: "dialog sync-review",
                role: "dialog",
                "aria-modal": "true",
                "aria-label": "Review sync changes",
                tabindex: "-1",
                onclick: move |event| event.stop_propagation(),
                header {
                    div {
                        h2 { "Review sync changes" }
                        p { class: "hint", "Project {project_code} on the current server. The banner can also count drafts from other projects or servers." }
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

#[derive(Debug, PartialEq, Eq)]
struct FieldComparison {
    field: &'static str,
    draft: String,
    server: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
struct DraftDetails {
    area: &'static str,
    target: Option<String>,
    report: Option<String>,
    comparisons: Vec<FieldComparison>,
}

fn nonblank(value: &Value) -> Option<&str> {
    value.as_str().filter(|text| !text.trim().is_empty())
}

fn field_text(value: &Value) -> Option<String> {
    match value {
        Value::Null => Some("Blank".to_string()),
        Value::String(text) if text.is_empty() => Some("Blank".to_string()),
        Value::String(text) => Some(text.clone()),
        Value::Bool(_) | Value::Number(_) => Some(value.to_string()),
        _ => None,
    }
}

fn comparable_report_value<'a>(report: &'a Value, kind: &str, field: &str) -> Option<&'a Value> {
    let key = match (kind, field) {
        ("Summary", "summaryReportNo")
        | ("Traceability", "traceabilityReportNo")
        | ("IRN", "irnReportNo")
        | ("Hardness", "hardnessReportNo")
        | ("Lamination", "laminationReportNo") => "reportNo",
        ("Summary", "summaryReportDate")
        | ("IRN", "irnReportDate")
        | ("Lamination", "laminationReportDate") => "reportDate",
        ("Summary", "summaryRemark") => "notes",
        _ => return None,
    };
    report.get(key)
}

fn draft_details(entry: &OutboxEntry) -> DraftDetails {
    let body: Value = serde_json::from_slice(&entry.body).unwrap_or_default();
    let path = entry.path.as_str();
    let single_data_control = path.ends_with("/data-control/rows");
    let area = if path.ends_with("/data-control/rows:batch") {
        "Data Control batch"
    } else if single_data_control {
        "Data Control"
    } else if path.contains("/joint-production") {
        "Production"
    } else if path.contains("/qc/") {
        "Quality control"
    } else if path.contains("/weld-map-rows") {
        "Weld Map"
    } else if path.contains("/drawings") {
        "Drawings"
    } else if path.contains("/materials") {
        "Materials"
    } else if path.contains("/welders") {
        "Welders"
    } else if path.contains("/wps") {
        "WPS"
    } else {
        "Saved change"
    };
    let identity = body.get("joint").unwrap_or(&body);
    let drawing =
        nonblank(&identity["drawingNo"]).or_else(|| nonblank(&identity["weldMapDrawingNo"]));
    let joint = nonblank(&identity["jointNo"]);
    let target = match (drawing, joint) {
        (Some(drawing), Some(joint)) => Some(format!("Drawing {drawing} / Joint {joint}")),
        (Some(drawing), None) => Some(format!("Drawing {drawing}")),
        (None, Some(joint)) => Some(format!("Joint {joint}")),
        (None, None) if area == "Data Control batch" => body["rows"]
            .as_array()
            .map(|rows| crate::ui::counted(rows.len(), "joint change")),
        (None, None) => None,
    };
    let conflict: Option<ConflictBody> = if entry.status == OutboxStatus::Conflict {
        entry
            .conflict_json
            .as_deref()
            .and_then(|json| serde_json::from_str(json).ok())
    } else {
        None
    };
    let report = conflict
        .as_ref()
        .filter(|conflict| conflict.resource == "report_document")
        .and_then(|conflict| conflict.current.as_ref());
    let kind = report
        .and_then(|report| nonblank(&report["reportKind"]))
        .unwrap_or("");
    let report_label = report.map(|report| {
        let label = match kind {
            "Summary" => "Summary report",
            "Traceability" => "Traceability report",
            "IRN" => "IRN report",
            "Hardness" => "Hardness report",
            "Lamination" => "Lamination report",
            _ => "Report",
        };
        match nonblank(&report["reportNo"]) {
            Some(number) => format!("{label} / {number}"),
            None => label.to_string(),
        }
    });
    let comparisons = if entry.status == OutboxStatus::Conflict && single_data_control {
        wms_contract::columns::DATA_CONTROL_COLUMNS
            .iter()
            .filter_map(|column| {
                let draft = field_text(body["values"].get(column.key)?)?;
                let server = report
                    .and_then(|report| comparable_report_value(report, kind, column.key))
                    .and_then(field_text);
                Some(FieldComparison {
                    field: column.header,
                    draft,
                    server,
                })
            })
            .collect()
    } else {
        Vec::new()
    };
    DraftDetails {
        area,
        target,
        report: report_label,
        comparisons,
    }
}

#[component]
fn DraftCard(
    entry: OutboxEntry,
    can_keep: bool,
    can_discard: bool,
    busy: bool,
    on_keep: EventHandler<()>,
    on_discard: EventHandler<()>,
) -> Element {
    let details = draft_details(&entry);
    let retry = scheduled_retry(&entry);
    rsx! {
        article { class: "card sync-draft",
            div { class: "card-body sync-draft-body",
                div { class: "sync-draft-title",
                    h3 { "{details.area}" }
                    StatePill { status: entry.status, retrying: retry.is_some() }
                }
                div {
                    if let Some(target) = details.target {
                        p { class: "sync-draft-target", "{target}" }
                    }
                    if let Some(report) = details.report {
                        p { class: "sync-draft-target", "{report}" }
                    }
                    p { class: "row-meta", "Saved locally {made_at(&entry)}" }
                }
                if entry.status == OutboxStatus::Conflict {
                    if details.comparisons.is_empty() {
                        p { "The server and draft values are not available side by side for this change." }
                    }
                    for item in details.comparisons {
                        dl { class: "sync-compare", key: "{item.field}",
                            dt { class: "sync-field", "{item.field}" }
                            dd {
                                span { class: "sync-value-label", "My draft" }
                                p { class: "sync-value", "{item.draft}" }
                            }
                            dd {
                                span { class: "sync-value-label", "Server" }
                                p { class: "sync-value",
                                    if let Some(server) = item.server {
                                        "{server}"
                                    } else {
                                        "Not provided"
                                    }
                                }
                            }
                        }
                    }
                    p { class: "sync-next-step",
                        if can_keep {
                            "Keep mine queues only this saved report edit. The server will check it again before applying it."
                        } else {
                            "This draft can't be sent as-is. Note the values you want to keep, reload the affected screen and enter them again. Discard this saved draft only when you no longer need it."
                        }
                    }
                } else if let Some(message) = delivery_status(entry.status, retry, chrono::Utc::now()) {
                    p { class: "sync-next-step", "{message}" }
                    if entry.status == OutboxStatus::Failed && retry.is_none()
                        && let Some((code, message)) = entry.last_error.as_deref().and_then(|error| error.split_once(": "))
                        && matches!(code, "validation_failed" | "forbidden" | "not_found" | "idempotency_key_reuse")
                    {
                        p { class: "sync-value", "{message}" }
                    }
                }
                if can_keep || can_discard {
                    div { class: "sync-draft-actions",
                        if can_keep {
                            button {
                                class: "btn sm",
                                r#type: "button",
                                disabled: busy,
                                onclick: move |_| on_keep.call(()),
                                "Keep mine"
                            }
                        }
                        if can_discard {
                            button {
                                class: "btn sm danger",
                                r#type: "button",
                                disabled: busy,
                                onclick: move |_| on_discard.call(()),
                                "Discard draft"
                            }
                        }
                    }
                }
            }
        }
    }
}

fn scheduled_retry(entry: &OutboxEntry) -> Option<chrono::DateTime<chrono::Utc>> {
    // While Sending, next_retry_at is a crash-recovery lease, not a retry time.
    if entry.status == OutboxStatus::Failed {
        entry.next_retry_at
    } else {
        None
    }
}

fn delivery_status(
    status: OutboxStatus,
    retry: Option<chrono::DateTime<chrono::Utc>>,
    now: chrono::DateTime<chrono::Utc>,
) -> Option<String> {
    let message = match status {
        OutboxStatus::Pending => "Waiting to sync. No server confirmation yet.",
        OutboxStatus::Sending => "Sending. Waiting for the server to confirm.",
        OutboxStatus::Conflict => return None,
        OutboxStatus::Failed => match retry {
            Some(next) if next > now => {
                return Some(format!(
                    "Waiting to retry at {}. No server confirmation yet.",
                    retry_at(next)
                ));
            }
            Some(_) => "Ready to retry. No server confirmation yet.",
            None => {
                "This draft will not retry automatically. Check the original screen before entering the change again."
            }
        },
    };
    Some(message.to_string())
}

/// Formats an instant in the machine's own timezone: an outbox entry is a record
/// of something the user typed at their desk, so UTC would read as the wrong hour.
fn made_at(entry: &OutboxEntry) -> String {
    entry
        .created_at
        .with_timezone(&chrono::Local)
        .format("%Y-%m-%d %H:%M")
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
        OutboxStatus::Pending => ("neutral", "Saved locally"),
        OutboxStatus::Sending => ("info", "Sending"),
        OutboxStatus::Conflict => ("warn", "Needs attention"),
        OutboxStatus::Failed if retrying => ("info", "Waiting to retry"),
        OutboxStatus::Failed => ("bad", "Needs attention"),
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
    fn sync_card_pairs_only_comparable_values_and_hides_transport_identifiers() {
        let api = WmsApi::new("http://127.0.0.1:6123").unwrap();
        let mut row = report_conflict(&api.origin());
        let mut body: Value = serde_json::from_slice(&row.body).unwrap();
        body["drawingNo"] = serde_json::json!("DWG/7");
        body["jointNo"] = serde_json::json!("J-18");
        body["values"]["irnReportNo"] = Value::Null;
        row.body = serde_json::to_vec(&body).unwrap();
        let mut conflict: Value =
            serde_json::from_str(row.conflict_json.as_deref().unwrap()).unwrap();
        conflict["current"]["reportNo"] = serde_json::json!("SUM-5");
        row.conflict_json = Some(conflict.to_string());
        let details = draft_details(&row);
        assert_eq!(details.area, "Data Control");
        assert_eq!(
            details.target.as_deref(),
            Some("Drawing DWG/7 / Joint J-18")
        );
        assert_eq!(details.report.as_deref(), Some("Summary report / SUM-5"));
        let remark = details
            .comparisons
            .iter()
            .find(|f| f.field == "Summary Remark")
            .unwrap();
        assert_eq!(remark.draft, "my draft");
        assert_eq!(remark.server.as_deref(), Some("server"));
        assert!(
            details
                .comparisons
                .iter()
                .any(|f| f.draft == "Blank" && f.server.is_none())
        );
        assert!(!format!("{details:?}").contains("/api/v1/"));
        assert!(
            report_draft(&row).is_none(),
            "displayed fields must not relax replay eligibility"
        );
    }

    #[test]
    fn the_sidebar_and_the_queue_agree_on_what_needs_attention() {
        let now = chrono::Utc::now();
        let mut pending = entry(OutboxStatus::Pending);
        pending.next_retry_at = Some(now + chrono::Duration::minutes(5));
        let mut sending = entry(OutboxStatus::Sending);
        sending.next_retry_at = Some(now + chrono::Duration::minutes(5));
        let terminal = entry(OutboxStatus::Failed);
        let mut retryable = entry(OutboxStatus::Failed);
        let deadline = now + chrono::Duration::seconds(30);
        retryable.next_retry_at = Some(deadline);

        let describe = |draft: &OutboxEntry| {
            delivery_status(draft.status, scheduled_retry(draft), now).unwrap()
        };
        assert_eq!(scheduled_retry(&sending), None);
        assert_eq!(
            describe(&sending),
            "Sending. Waiting for the server to confirm."
        );
        assert_eq!(scheduled_retry(&pending), None);
        assert_eq!(
            describe(&pending),
            "Waiting to sync. No server confirmation yet."
        );
        assert_eq!(scheduled_retry(&retryable), Some(deadline));
        assert_eq!(
            describe(&retryable),
            format!(
                "Waiting to retry at {}. No server confirmation yet.",
                retry_at(deadline)
            )
        );
        assert_eq!(
            delivery_status(retryable.status, Some(deadline), deadline).as_deref(),
            Some("Ready to retry. No server confirmation yet.")
        );
        assert_eq!(scheduled_retry(&terminal), None);
        assert_eq!(
            describe(&terminal),
            "This draft will not retry automatically. Check the original screen before entering the change again."
        );

        let rows = vec![
            pending,
            sending,
            entry(OutboxStatus::Conflict),
            terminal,
            retryable,
        ];
        let counts = QueueCounts::from_entries(&rows);
        assert_eq!(counts.pending, 3);
        assert_eq!(counts.blocked, 2);
    }
}
