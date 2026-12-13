//! Modal dialog for recording a production stage submission or QC verdict
//! through the offline-first outbox.

use dioxus::prelude::*;
use wms_contract::{JointProductionDto, JointStage, JointStageStatus, RecordStageRequest};
use wms_sync::{OutboxStatus, SyncStore};

use crate::pending::PendingStageWrite;

use super::helpers::{ClientHandle, StoreHandle, will_reach_server};

/// Steps the dialog offers: the current step whose turn it is, or every judged
/// step when a finished joint needs a reopening failure.
pub(super) fn recordable_stages(flow: &wms_core::JointFlow) -> Vec<JointStage> {
    match flow.current_stage {
        Some(current) => vec![current],
        None => JointStage::ALL
            .into_iter()
            .filter(|stage| wms_core::judged(*stage))
            .collect(),
    }
}

#[component]
pub(super) fn RecordDialog(
    row: JointProductionDto,
    project_code: String,
    api: ClientHandle,
    store: StoreHandle,
    #[props(!default)] on_optimistic: EventHandler<RecordStageRequest>,
    #[props(!default)] on_close: EventHandler<()>,
    #[props(!default)] on_done: EventHandler<bool>,
    #[props(!default)] on_pending: EventHandler<usize>,
    #[props(!default)] on_blocked: EventHandler<usize>,
    #[props(!default)] on_error: EventHandler<String>,
) -> Element {
    let flow = wms_core::derive_flow_states(&row.stages);
    let current_stage = flow.current_stage;
    let default_stage = current_stage
        .or_else(|| JointStage::ALL.last().copied())
        .unwrap_or(JointStage::Cutting);
    let offered = recordable_stages(&flow);
    let options: Vec<(String, String)> = offered
        .iter()
        .map(|candidate| {
            let label = if Some(*candidate) == current_stage {
                format!("{} (the joint is here)", crate::stage_label(*candidate))
            } else {
                crate::stage_label(*candidate).to_string()
            };
            (format!("{candidate:?}"), label)
        })
        .collect();

    let mut stage = use_signal(|| default_stage);
    let initial_status = if current_stage.is_none() {
        JointStageStatus::Failed
    } else if current_stage
        .is_some_and(|stage| wms_core::owner(stage) == wms_core::StageOwner::Construction)
    {
        JointStageStatus::Submitted
    } else {
        JointStageStatus::Passed
    };
    let mut status = use_signal(|| initial_status);
    let initial_date = use_hook(crate::today::local_today_text);
    let mut work_date = use_signal(|| initial_date.clone());
    let mut notes = use_signal(String::new);
    let mut busy = use_signal(|| false);
    let mut problem = use_signal(|| None::<String>);

    let mut discard = use_signal(|| false);
    let request_close = use_callback(move |_: ()| {
        if busy() {
            return;
        }
        if !notes.read().is_empty()
            || work_date() != initial_date
            || stage() != default_stage
            || status() != initial_status
        {
            discard.set(true);
        } else {
            on_close.call(());
        }
    });

    let drawing = row.weld_map_drawing_no.clone();
    let joint = row.joint_no.clone();

    rsx! {
        div { class: "scrim", onclick: move |_| request_close.call(()),
            div {
                id: "production-record-panel",
                onmounted: move |_| crate::ui::focus_mounted_modal("production-record-panel", ".dc-scroll"),
                class: "dialog",
                role: "dialog",
                "aria-modal": "true",
                "aria-label": "Record a production step",
                tabindex: "-1",
                onkeydown: move |event| {
                    if event.key() == Key::Escape {
                        event.stop_propagation();
                        if discard() {
                            discard.set(false);
                        } else {
                            request_close.call(());
                        }
                    }
                },
                onclick: move |event| event.stop_propagation(),

                header {
                    div {
                        h2 { "Record a step" }
                        p { class: "page-sub", "{drawing} · {joint}" }
                    }
                }

                div { class: "dialog-body",
                    div { class: "field",
                        label { "Step" }
                        crate::ui::Select {
                            value: format!("{:?}", stage()),
                            options,
                            on_change: move |next: String| {
                                let Some(next) = JointStage::parse(&next) else {
                                    return;
                                };
                                stage.set(next);
                                problem.set(None);
                                status.set(if current_stage == Some(next)
                                    && wms_core::owner(next)
                                        == wms_core::StageOwner::Construction
                                {
                                    JointStageStatus::Submitted
                                } else if current_stage.is_none() {
                                    JointStageStatus::Failed
                                } else {
                                    JointStageStatus::Passed
                                });
                            },
                        }
                        if current_stage.is_none() {
                            p { class: "page-sub",
                                "Every step has passed. A failed verdict re-opens the pipeline at the step where the problem was found."
                            }
                        } else if Some(stage()) != current_stage {
                            p { class: "page-sub",
                                "This step has already passed. A failed verdict re-opens the pipeline here."
                            }
                        }
                    }

                    div { class: "field",
                        span { class: "field-label", "Result" }
                        if wms_core::owner(stage()) == wms_core::StageOwner::Construction
                            && current_stage == Some(stage())
                        {
                            div { class: "seg",
                                button {
                                    class: "seg-item",
                                    r#type: "button",
                                    "aria-pressed": "true",
                                    onclick: move |_| status.set(JointStageStatus::Submitted),
                                    "Submit for QC"
                                }
                            }
                        } else {
                            div { class: "seg",
                                button {
                                    class: "seg-item",
                                    r#type: "button",
                                    disabled: current_stage != Some(stage()),
                                    "aria-pressed": if status() == JointStageStatus::Passed { "true" } else { "false" },
                                    onclick: move |_| status.set(JointStageStatus::Passed),
                                    "Passed"
                                }
                                button {
                                    class: "seg-item",
                                    r#type: "button",
                                    "aria-pressed": if status() == JointStageStatus::Failed { "true" } else { "false" },
                                    onclick: move |_| status.set(JointStageStatus::Failed),
                                    "Failed"
                                }
                            }
                        }
                        p { class: "page-sub", "Will be recorded as: {status_label(status())}" }
                    }

                    div { class: "field",
                        label { "Work date" }
                        crate::ui::DateField {
                            value: work_date(),
                            opens_up: true,
                            on_change: move |next: String| work_date.set(next),
                        }
                    }

                    div { class: "field",
                        label { r#for: "record-notes", "Notes (optional)" }
                        textarea {
                            id: "record-notes",
                            class: "inp",
                            placeholder: "What the inspector should know",
                            value: "{notes}",
                            oninput: move |event| notes.set(event.value()),
                        }
                    }

                    if let Some(message) = problem() {
                        p { class: "field-error", role: "alert", "{message}" }
                    }

                    p { class: "page-sub",
                        "The change is queued on this computer first and sent when the server is "
                        "reachable, so a dropped connection does not lose it."
                    }
                }

                div { class: "dialog-actions",
                    if discard() {
                        span { class: "draft-discard-message", role: "alert", "Close and discard the unsaved step?" }
                        button { class: "btn", disabled: busy(), onclick: move |_| discard.set(false), "Keep editing" }
                        button { class: "btn danger-solid", disabled: busy(), onclick: move |_| if !busy() { on_close.call(()) }, "Discard draft" }
                    } else {
                    button {
                        class: "btn",
                        disabled: busy(),
                        onclick: move |_| request_close.call(()),
                        "Cancel"
                    }
                    button {
                        class: "btn primary",
                        disabled: busy(),
                        onclick: {
                            let project_code = project_code.clone();
                            let drawing = drawing.clone();
                            let joint = joint.clone();
                            move |_| {
                                if busy() {
                                    return;
                                }
                                let chosen = stage();
                                let verdict = if status() == JointStageStatus::Submitted {
                                    wms_core::can_submit(chosen, &flow)
                                } else if flow.all_passed {
                                    if status() == JointStageStatus::Failed
                                        && wms_core::judged(chosen)
                                    {
                                        Ok(())
                                    } else {
                                        Err("A finished joint can only be re-opened by a failed verdict on a judged step.".to_string())
                                    }
                                } else {
                                    wms_core::can_judge(chosen, &flow)
                                };
                                if let Err(message) = verdict {
                                    problem.set(Some(message));
                                    return;
                                }
                                let Ok(event_date) = chrono::NaiveDate::parse_from_str(
                                    &work_date(), "%Y-%m-%d"
                                ) else {
                                    problem.set(Some("Enter a valid work date before recording.".into()));
                                    return;
                                };
                                problem.set(None);
                                busy.set(true);
                                let request = RecordStageRequest {
                                    weld_map_drawing_no: drawing.clone(),
                                    joint_no: joint.clone(),
                                    stage: chosen,
                                    status: status(),
                                    event_date: Some(event_date),
                                    welder_id: None,
                                    notes: {
                                        let trimmed = notes().trim().to_string();
                                        (!trimmed.is_empty()).then_some(trimmed)
                                    },
                                };
                                let client = api.0.clone();
                                let local = store.0.clone();
                                let project_code = project_code.clone();
                                let optimistic = request.clone();
                                spawn(async move {
                                    let write = match PendingStageWrite::new(project_code, request) {
                                        Ok(write) => write,
                                        Err(error) => {
                                            busy.set(false);
                                            on_error.call(format!(
                                                "This change could not be prepared for the queue. {error}"
                                            ));
                                            return;
                                        }
                                    };
                                    let entry_id = write.id.clone();
                                    if let Err(error) = local.enqueue(client.stamp_entry(write.to_entry())).await {
                                        busy.set(false);
                                        on_error.call(format!(
                                            "This change could not be saved on this computer, so the row was left as it was. {error}"
                                        ));
                                        return;
                                    }
                                    let drained = match client.drain_outbox(local.as_ref()).await {
                                        Ok(_) => true,
                                        Err(error) => {
                                            on_error.call(error.to_string());
                                            false
                                        }
                                    };
                                    let entries = match local.pending().await {
                                        Ok(entries) => entries,
                                        Err(error) => {
                                            busy.set(false);
                                            on_error.call(format!("The change was queued locally, but its server status could not be confirmed. Check Waiting to be sent before retrying: {error}"));
                                            return;
                                        }
                                    };
                                    let blocked = entries
                                        .iter()
                                        .filter(|entry| {
                                            matches!(entry.status, OutboxStatus::Conflict)
                                                || (entry.status == OutboxStatus::Failed
                                                    && entry.next_retry_at.is_none())
                                        })
                                        .count();
                                    on_pending.call(entries.len().saturating_sub(blocked));
                                    on_blocked.call(blocked);

                                    let remaining = entries.iter().find(|entry| entry.id == entry_id);
                                    busy.set(false);
                                    if let Some(entry) = remaining
                                        && !will_reach_server(entry.status, entry.next_retry_at)
                                    {
                                        on_error.call(entry.last_error.clone().unwrap_or_else(|| "The server refused the recorded stage.".into()));
                                        return;
                                    }
                                    on_optimistic.call(optimistic);
                                    on_done.call(drained && remaining.is_none());
                                });
                            }
                        },
                        if status() == JointStageStatus::Submitted {
                            "Submit {crate::stage_label(stage())}"
                        } else {
                            "Record {crate::stage_label(stage())}"
                        }
                    }
                    }
                }
            }
        }
    }
}

fn status_label(status: JointStageStatus) -> &'static str {
    match status {
        JointStageStatus::Submitted => "submitted for QC",
        JointStageStatus::Passed => "passed",
        JointStageStatus::Failed => "failed",
    }
}
