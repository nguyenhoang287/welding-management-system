//! The read-only Weld Summary: one row per weld-map joint with the derived
//! pipeline picture and the QC evidence roll-up.
//!
//! <para>This screen never writes. It reads the project-wide `/weld-summary`
//! document, which is assembled from the same ledger and QC tables the
//! Production board uses. A transport failure may show the last page read on
//! this machine; a real 403/404/500 is shown as that, never as an empty
//! project.</para>

use std::sync::Arc;

use dioxus::prelude::*;
use wms_api::{ApiFailure, WmsApi};
use wms_contract::{PagedResult, StageHolder, WeldSummaryRowDto};
use wms_storage::SqliteStore;
use wms_sync::{SyncStore, cache_keys};

use crate::board::{self, CardView};
use crate::ui::{EmptyState, Forbidden, PageHead, SkeletonRows};

const PAGE_SIZE: i32 = 500;

/// The holder filter is a view over a derived field, not a stored status.
#[derive(Debug, Clone, Copy, PartialEq)]
enum HolderFilter {
    All,
    Construction,
    Qc,
}

impl HolderFilter {
    fn key(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Construction => "construction",
            Self::Qc => "qc",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Construction => "Construction",
            Self::Qc => "QC",
        }
    }
}

fn method_verdict(complete: bool, pending: bool) -> &'static str {
    if complete {
        "Accept"
    } else if pending {
        "Pending"
    } else {
        "Open"
    }
}

fn activity_label(date: Option<chrono::NaiveDate>) -> String {
    let Some(date) = date else {
        return "—".to_string();
    };
    let days = (crate::today::local_today() - date).num_days();
    match days {
        0 => "today".to_string(),
        1 => "yesterday".to_string(),
        n if n > 0 => format!("{n} d ago"),
        _ => date.to_string(),
    }
}

fn holder_text(holder: Option<StageHolder>) -> &'static str {
    match holder {
        Some(StageHolder::Construction) => "Construction",
        Some(StageHolder::Qc) => "QC",
        None => "Done",
    }
}

fn status_text(status: wms_contract::JointStageStatus) -> &'static str {
    match status {
        wms_contract::JointStageStatus::Submitted => "Submitted",
        wms_contract::JointStageStatus::Passed => "Passed",
        wms_contract::JointStageStatus::Failed => "Rejected",
    }
}

#[component]
pub fn WeldSummary(
    project_code: String,
    api: ReadSignal<Arc<WmsApi>>,
    store: ReadSignal<Arc<SqliteStore>>,
    #[props(!default)] on_error: EventHandler<String>,
    #[props(default)] on_notice: EventHandler<String>,
) -> Element {
    let mut rows = use_signal(Vec::<WeldSummaryRowDto>::new);
    let mut loading = use_signal(|| true);
    let mut offline = use_signal(|| false);
    let mut failure = use_signal(|| None::<WmsFailure>);
    let mut holder = use_signal(|| HolderFilter::All);
    let mut stage_filter = use_signal(|| "All".to_string());
    let mut search = use_signal(String::new);
    let mut selected = use_signal(|| None::<WeldSummaryRowDto>);
    let mut reload = use_signal(|| 0u32);
    let folder = use_signal(|| crate::files::ExportFolder(None));
    let exporting = use_signal(|| false);
    let mut grid_view = use_signal(|| true);

    let loader_code = project_code.clone();

    use_effect(move || {
        let _tick = reload();
        let held = holder();
        let term = search();
        let code = loader_code.clone();
        let client = api.read().clone();
        let local = store.read().clone();
        spawn(async move {
            loading.set(true);
            let mut query = String::new();
            if held != HolderFilter::All {
                query.push_str(&format!("&holder={}", held.key()));
            }
            let term = term.trim();
            if !term.is_empty() {
                query.push_str(&format!("&q={}", urlencoding::encode(term)));
            }
            let key = cache_keys::key_for(
                &format!("/api/v1/projects/{code}/weld-summary"),
                Some(&format!("page=1&pageSize={PAGE_SIZE}{query}")),
            );
            let page = match client.weld_summary(&code, 1, PAGE_SIZE, &query).await {
                Ok(page) => {
                    if let Ok(bytes) = serde_json::to_vec(&page) {
                        let _ = local
                            .cache_put(wms_sync::CachedResponse {
                                resource_key: key.clone(),
                                body: bytes,
                                fetched_at: chrono::Utc::now(),
                            })
                            .await;
                    }
                    offline.set(false);
                    failure.set(None);
                    Some(page)
                }
                Err(error) if error.is_offline() => {
                    offline.set(true);
                    failure.set(None);
                    match local.cache_get(&key).await {
                        Ok(Some(cached)) => {
                            serde_json::from_slice::<PagedResult<WeldSummaryRowDto>>(&cached.body)
                                .ok()
                        }
                        _ => None,
                    }
                }
                Err(error) => {
                    offline.set(false);
                    failure.set(Some(WmsFailure::from(&error)));
                    on_error.call(error.to_string());
                    rows.set(Vec::new());
                    None
                }
            };
            if let Some(page) = page {
                rows.set(page.items);
            }
            loading.set(false);
        });
    });

    let term = search().trim().to_ascii_lowercase();
    let visible: Vec<WeldSummaryRowDto> = rows()
        .into_iter()
        .filter(|row| {
            term.is_empty()
                || row.weld_map_drawing_no.to_ascii_lowercase().contains(&term)
                || row.joint_no.to_ascii_lowercase().contains(&term)
                || row
                    .wps_no
                    .as_deref()
                    .is_some_and(|wps| wps.to_ascii_lowercase().contains(&term))
        })
        .collect();
    let stage_options: Vec<(String, String)> = {
        let mut options = vec![
            ("All".to_string(), "All steps".to_string()),
            ("Done".to_string(), "Done".to_string()),
        ];
        for stage in board::STAGES {
            options.push((format!("{stage:?}"), crate::stage_label(stage).to_string()));
        }
        options
    };
    let chosen_stage = stage_filter();
    let visible: Vec<WeldSummaryRowDto> = visible
        .into_iter()
        .filter(|row| {
            if chosen_stage == "All" {
                true
            } else if chosen_stage == "Done" {
                row.all_passed
            } else {
                wms_contract::JointStage::parse(&chosen_stage)
                    .is_some_and(|stage| row.current_stage == Some(stage))
            }
        })
        .collect();
    let (lanes, counts) = board::build_lanes(
        &visible,
        |row| &row.weld_map_drawing_no,
        |row| &row.joint_no,
        |row| {
            if row.all_passed {
                board::STAGES.len()
            } else {
                row.current_stage
                    .and_then(|stage| {
                        board::STAGES
                            .iter()
                            .position(|candidate| *candidate == stage)
                    })
                    .unwrap_or(0)
            }
        },
        |row| {
            let flow = wms_core::derive_flow_states(&row.stages);
            let (state, tone) = if row.all_passed {
                ("Done", "ok")
            } else if row.any_failed {
                ("Failed", "bad")
            } else if flow.rework {
                ("Rework", "warn")
            } else if flow.current_stage.is_some_and(|stage| {
                row.stages.iter().any(|item| {
                    item.stage == stage && item.status == wms_contract::JointStageStatus::Submitted
                })
            }) {
                ("Submitted", "info")
            } else {
                ("In progress", "info")
            };
            let badge = if row.open_hold_count > 0 {
                format!("Hold {}", row.open_hold_count)
            } else if row.qc_complete {
                "QC complete".to_string()
            } else if row.qc_methods.iter().any(|method| method.pending) {
                "QC pending".to_string()
            } else {
                String::new()
            };
            let sub = row
                .wps_no
                .clone()
                .or_else(|| row.piece_mark_no.clone())
                .unwrap_or_default();
            CardView {
                key: format!("{}/{}", row.weld_map_drawing_no, row.joint_no),
                joint: row.joint_no.clone(),
                sub,
                state: state.to_string(),
                tone: tone.to_string(),
                holder: holder_text(row.holder).to_string(),
                activity: activity_label(row.last_activity_date),
                rework: flow.rework,
                badge,
                action: String::new(),
            }
        },
    );
    let shown = visible.len();
    let total = rows().len();
    let failure_now = failure();
    let chosen = selected();
    let dimensions = chosen.as_ref().map(|row| {
        format!(
            "Length: {} · Thickness: {}",
            row.length_weld.as_deref().unwrap_or("—"),
            row.thickness_weld.as_deref().unwrap_or("—")
        )
    });

    rsx! {
        PageHead {
            title: "Weld Summary".to_string(),
            sub: Some(format!("{shown} of {total} joints · read-only roll-up")),
            button {
                class: "btn",
                onclick: move |_| reload += 1,
                if offline() { "Retry (offline)" } else { "Reload" }
            }
            for format in ["xlsx", "pdf", "docx"] {
                button {
                    key: "{format}",
                    class: "btn",
                    onclick: {
                        let client = api.read().clone();
                        let code = project_code.clone();
                        let path = format!(
                            "/api/v1/projects/{}/weld-summary:report?format={format}",
                            urlencoding::encode(&code)
                        );
                        let on_error = on_error;
                        move |_| crate::files::save_download(
                            client.clone(), path.clone(), folder, exporting, on_notice, on_error,
                        )
                    },
                    "Export {format}"
                }
            }
        }

        div { class: "toolbar",
            div { class: "seg",
                button {
                    class: "seg-item",
                    r#type: "button",
                    "aria-pressed": if grid_view() { "true" } else { "false" },
                    onclick: move |_| grid_view.set(true),
                    "Grid"
                }
                button {
                    class: "seg-item",
                    r#type: "button",
                    "aria-pressed": if !grid_view() { "true" } else { "false" },
                    onclick: move |_| grid_view.set(false),
                    "Board"
                }
            }
        }

        if grid_view() {
            crate::qc_grid::QcGrid {
                kind: crate::qc_grid::QcGridKind::WeldSummary,
                project_code: project_code.clone(),
                api: api.read().clone(),
                store: store.read().clone(),
                on_error,
                on_notice,
            }
        } else {
        div { class: "toolbar",
            div { class: "seg",
                for filter in [HolderFilter::All, HolderFilter::Construction, HolderFilter::Qc] {
                    button {
                        key: "{filter.key()}",
                        class: "seg-item",
                        r#type: "button",
                        "aria-pressed": if holder() == filter { "true" } else { "false" },
                        onclick: move |_| holder.set(filter),
                        {filter.label()}
                    }
                }
            }
            crate::ui::Select {
                value: stage_filter(),
                options: stage_options,
                on_change: move |next| stage_filter.set(next),
            }
            input {
                class: "inp",
                r#type: "search",
                placeholder: "Search drawing, joint, WPS",
                value: "{search}",
                oninput: move |event| search.set(event.value()),
            }
        }

        if let Some(ref failure) = failure_now {
            Forbidden { title: failure.message.clone() }
        }

        if loading() && rows().is_empty() {
            SkeletonRows { rows: 6 }
        } else if shown == 0 && failure_now.is_none() {
            EmptyState {
                title: "No joints on this Weld Summary".to_string(),
                detail: Some("Import a Weld Map or check the filter.".to_string()),
            }
        } else {
            div { class: "card",
                board::StageBoard {
                    lanes,
                    counts,
                    on_card: move |key: String| {
                        if let Some(row) = rows
                            .read()
                            .iter()
                            .find(|row| format!("{}/{}", row.weld_map_drawing_no, row.joint_no) == key)
                            .cloned()
                        {
                            selected.set(Some(row));
                        }
                    },
                }
            }
        }

        }

        if let Some(row) = chosen {
            div { class: "scrim", onclick: move |_| selected.set(None),
                div {
                    class: "dialog",
                    role: "dialog",
                    "aria-modal": "true",
                    onclick: move |event| event.stop_propagation(),
                    header {
                        div {
                            h2 { "Weld Summary" }
                            p { class: "page-sub", "{row.weld_map_drawing_no} · {row.joint_no}" }
                        }
                    }
                    div { class: "dialog-body",
                        if let Some(dimensions) = dimensions.clone() {
                            p { class: "page-sub", "{dimensions}" }
                        }
                        h3 { "Pipeline" }
                        ul {
                            for state in row.stages.clone() {
                                li { key: "{state.stage:?}",
                                    "{crate::stage_label(state.stage)}: {status_text(state.status)}"
                                }
                            }
                        }
                        h3 { "QC evidence" }
                        ul {
                            for method in row.qc_methods.clone() {
                                li { key: "{method.method}",
                                    "{method.method} — {method_verdict(method.complete, method.pending)}"
                                }
                            }
                        }
                    }
                    div { class: "dialog-actions",
                        button { class: "btn", onclick: move |_| selected.set(None), "Close" }
                    }
                }
            }
        }
    }
}

#[derive(Debug, Clone)]
struct WmsFailure {
    message: String,
}

impl From<&ApiFailure> for WmsFailure {
    fn from(error: &ApiFailure) -> Self {
        Self {
            message: error.to_string(),
        }
    }
}
