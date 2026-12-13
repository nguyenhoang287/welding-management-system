//! "Waiting to be sent": the outbox the desktop keeps when the server is
//! unreachable. The .NET desktop has the same screen (`PendingWrites.razor`), and
//! its promise is the one that matters here — a change typed during a network drop
//! is kept on THIS computer and sent in the order it was made, exactly once.
//!
//! <para>Four states, and each asks the person for something different. Waiting
//! means the app will send it. Failed means it will not, and says why. A CONFLICT
//! is neither: somebody else changed the same row, and only the person who typed
//! the edit can decide whether theirs should win — which is why this screen offers
//! two buttons for it and one for everything else.</para>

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

#[component]
pub fn PendingWrites(
    api: ReadSignal<Arc<WmsApi>>,
    store: ReadSignal<Arc<SqliteStore>>,
    #[props(!default)] on_error: EventHandler<String>,
    #[props(!default)] on_changed: EventHandler<QueueCounts>,
) -> Element {
    let mut entries = use_signal(Vec::<OutboxEntry>::new);
    let mut notice = use_signal(|| None::<String>);
    let mut reload = use_signal(|| 0u32);
    let mut load_error = use_signal(|| None::<String>);
    let mut discard_id = use_signal(|| None::<String>);

    let loader_store = store.read().clone();
    use_effect(move || {
        let _tick = reload();
        let store = loader_store.clone();
        spawn(async move {
            match store.pending().await {
                Ok(rows) => {
                    entries.set(rows.clone());
                    on_changed.call(QueueCounts::from_entries(&rows));
                    load_error.set(None);
                }
                Err(error) => load_error.set(Some(error.to_string())),
            }
        });
    });

    rsx! {
            div { class: "page",
                crate::ui::PageHead {
                    title: "Waiting to be sent".to_string(),
                    sub: Some(
                        "Changes made while the server was unreachable. They are kept on this computer and sent in the order they were made.".to_string()
                    ),
                    button {
                class: "btn",
                "aria-label": "Refresh",
                title: "Refresh",
                onclick: move |_| reload += 1,
                crate::ui::Icon { name: "refresh-cw".to_string() }
            }
                    button {
                        class: "btn primary",
                        onclick:{
                            let client = api.read().clone();
                            let local = store.read().clone();
                            let on_error = on_error;
                            move|_| {
                                let client = client.clone();
                                let local = local.clone();
                                spawn(async move {
                                    match client.drain_outbox(local.as_ref()).await {
                                        Ok(sent) => {
                                            notice.set(Some(if sent == 0 {
                                                "Nothing could be sent. The queue is unchanged.".into()
                                            } else {
                                                format!("Sent {sent} change(s).")
                                            }));
                                        }
                                        Err(error) => on_error.call(error.to_string()),
                                    }
                                    reload += 1;

                                });
                            }
                        },
                        "Send now"
                    }
                }

                if let Some(message) = notice() {
                    div { class: "banner", role: "status",
                        span { class: "dot", "aria-hidden": "true" }
                        span { "{message}" }
                    }
                }

                if let Some(message) = load_error() {
                    p { class: "field-error", role: "alert", "Could not read the queue: {message}" }
                } else if entries.read().is_empty() {
                    div { class: "card",
                        crate::ui::EmptyState {
                            title: "Nothing is waiting".to_string(),
                            detail: Some(
                                "There are no changes waiting to be sent.".to_string()
                            ),
                        }
                    }
                } else {
                  div { class: "card",
                    div { class: "tbl-wrap",
                    table { class: "tbl",
                        thead { tr { th{"Change"} th{"Made"} th{"State"} th{"Tries"} th{"What happened"} th{"Actions"} } }
                        tbody {
                            for entry in entries.read().clone() {
                                tr { key:"{entry.id}",
                                    td { code { "{entry.method} {entry.path}" } }
                                    td { "{made_at(&entry)}" }
                                    td { StatePill { status: entry.status, retrying: entry.next_retry_at.is_some() } }
                                    td { "{entry.attempts}" }
                                    td {
                                        if entry.status == OutboxStatus::Conflict {
                                            span { class: "row-meta", "{conflict_summary(&entry)}" }
                                        } else if let Some(message) = entry.last_error.clone() {
                                            span { "{message}" }
                                        } else if let Some(next) = entry.next_retry_at {
                                            span { "Will try again at {retry_at(next)}." }
                                        } else {
                                            span { class: "row-meta", "Waiting." }
                                        }
                                    }
                                    td {
                                        if entry.status == OutboxStatus::Conflict {
                                            button {
                                                class: "btn sm primary",
                                                disabled: !can_keep_conflict(&entry),
                                                onclick:{
                                                    let client = api.read().clone();
                                                    let local = store.read().clone();
                                                    let on_error = on_error;
                                                    let id = entry.id.clone();
                                                    move|_| {
                                                        let client = client.clone();
                                                        let local = local.clone();
                                                        let id = id.clone();
                                                        spawn(async move {
                                                            match client.keep_mine(local.as_ref(), &id).await {
                                                                Ok(true) => {
                                                                    notice.set(Some(
                                                                        "Queued your version on top of the change that was made meanwhile.".into(),
                                                                    ));
                                                                    if let Err(error) = client.drain_outbox(local.as_ref()).await {
                                                                        on_error.call(error.to_string());
                                                                    }
                                                                }
                                                                Ok(false) => on_error.call(
                                                                    "This change cannot be sent as-is; discard it and type it again.".into(),
                                                                ),
                                                                Err(error) => on_error.call(error.to_string()),
                                                            }
                                                            reload += 1;
                                                        });
                                                    }
                                                },
                                                "Keep mine"
                                            }
                                            button {
                                                class: "btn sm",
                                                onclick:{
                                                    let client = api.read().clone();
                                                    let local = store.read().clone();
                                                    let on_error = on_error;
                                                    let id = entry.id.clone();
                                                    move|_| {
                                                        let client = client.clone();
                                                        let local = local.clone();
                                                        let id = id.clone();
                                                        spawn(async move {
                                                            match client.use_server_version(local.as_ref(), &id).await {
                                                                Ok(true) => notice.set(Some(
                                                                    "Dropped your edit. The row keeps the server's version.".into(),
                                                                )),
                                                                Ok(false) => on_error.call(
                                                                    "That change is no longer in conflict.".into(),
                                                                ),
                                                                Err(error) => on_error.call(error.to_string()),
                                                            }
                                                            reload += 1;
                                                        });
                                                    }
                                                },
                                                "Use server's"
                                            }
                                        } else {
                                            if entry.status == OutboxStatus::Failed {
                                                button {
                                                    class: "btn sm",
                                                    onclick:{
                                                        let client = api.read().clone();
                                                        let local = store.read().clone();
                                                        let on_error = on_error;
                                                        let id = entry.id.clone();
                                                        move|_| {
                                                            let client = client.clone();
                                                            let local = local.clone();
                                                            let id = id.clone();
                                                            spawn(async move {
                                                                // Clearing the retry time is what makes
                                                                // "try again now" actually try now.
                                                                if let Err(error) = local.reset_retry(&id).await {
                                                                    on_error.call(error.to_string());
                                                                } else if let Err(error) = client.drain_outbox(local.as_ref()).await {
                                                                    on_error.call(error.to_string());
                                                                }
                                                                reload += 1;
                                                            });
                                                        }
                                                    },
                                                    "Try again"
                                                }
                                            }
                                            if entry.status != OutboxStatus::Sending {
                                              if discard_id.read().as_deref() == Some(entry.id.as_str()) {
                                              button {
                                                class: "btn sm danger",
                                                onclick:{
                                                    let local = store.read().clone();
                                                    let on_error = on_error;
                                                    let id = entry.id.clone();
                                                    move|_| {
                                                        let local = local.clone();
                                                        let id = id.clone();
                                                        discard_id.set(None);
                                                        spawn(async move {
                                                            if let Err(error) = local.discard(&id).await {
                                                                on_error.call(error.to_string());
                                                            }
                                                            reload += 1;
                                                        });
                                                    }
                                                },
                                                "Confirm discard"
                                              }
                                              button { class: "btn sm", onclick: move |_| discard_id.set(None), "Cancel" }
                                              } else {
                                                button {
                                                    class: "btn sm danger",
                                                    onclick: {
                                                        let id = entry.id.clone();
                                                        move |_| discard_id.set(Some(id.clone()))
                                                    },
                                                    "Discard"
                                                }
                                              }
                                            }
                                        }
                                    }
                                }
                            }
                          }
                        }
                    }
                }
            }
        }
    }
}

fn can_keep_conflict(entry: &OutboxEntry) -> bool {
    let parsed = entry
        .conflict_json
        .as_deref()
        .and_then(|json| serde_json::from_str::<ConflictBody>(json).ok());
    let Some(conflict) = parsed else {
        return true;
    };
    if conflict.resource != "report_document" {
        return true;
    }
    !entry.path.ends_with(":batch")
        && conflict
            .current
            .as_ref()
            .and_then(|doc| doc["canReapply"].as_bool())
            == Some(true)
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
        let action = if can_keep_conflict(entry) {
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
        OutboxStatus::Pending => ("neutral", "Waiting"),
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
