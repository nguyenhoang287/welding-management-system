//! The project dashboard: how far along the work is, and what is stuck.
//!
//! <para>This screen answers the engineer's first question of the day in one
//! glance, so the pipeline owns the top of it. Nothing here is stored: every
//! figure is derived by the server on each read from `joint_stage_event` and the
//! weld map, and the client only chooses how to say it.</para>
//!
//! <para>The two tiles about certificates and tasks are COMPANY-WIDE — those
//! tables carry no project — so the screen says so rather than pretending they
//! belong to the project in view.</para>

use std::sync::Arc;

use dioxus::prelude::*;
use wms_api::WmsApi;
use wms_contract::ProjectDashboardDto;
use wms_storage::SqliteStore;
use wms_sync::SyncStore;

use crate::Route;
use crate::ui::{self, EmptyState, Forbidden, PageHead, SkeletonRows};

#[component]
pub fn Dashboard(
    project_code: String,
    api: ReadSignal<Arc<WmsApi>>,
    store: ReadSignal<Arc<SqliteStore>>,
    #[props(!default)] on_open_production: EventHandler<()>,
    #[props(!default)] on_go: EventHandler<Route>,
    #[props(default)] on_pop_out: Option<EventHandler<()>>,
) -> Element {
    let mut data = use_signal(|| None::<ProjectDashboardDto>);
    let mut loading = use_signal(|| true);
    let mut forbidden = use_signal(|| false);
    let mut failure = use_signal(|| None::<String>);
    let mut offline = use_signal(|| false);
    let mut reload = use_signal(|| 0u32);

    let api_value = api.read().clone();
    let store_value = store.read().clone();
    let code = project_code.clone();

    use_effect(move || {
        let _tick = reload();
        let api = api_value.clone();
        let store = store_value.clone();
        let code = code.clone();
        loading.set(true);
        spawn(async move {
            let key = wms_sync::cache_keys::key_for(
                &format!("/api/v1/projects/{}/dashboard", urlencoding::encode(&code)),
                None,
            );
            match api.dashboard(&code).await {
                Ok(fresh) => {
                    if let Ok(bytes) = serde_json::to_vec(&fresh) {
                        let _ = store
                            .cache_put(wms_sync::CachedResponse {
                                resource_key: key,
                                body: bytes,
                                fetched_at: chrono::Utc::now(),
                            })
                            .await;
                    }
                    data.set(Some(fresh));
                    failure.set(None);
                    forbidden.set(false);
                    offline.set(false);
                }
                // Only a transport failure falls back to the cache. A 403 means
                // access was withdrawn, and serving yesterday's numbers over that
                // would hide exactly the fact the person needs to see.
                Err(error) if error.is_offline() => {
                    match store.cache_get(&key).await {
                        Ok(Some(cached)) => data.set(serde_json::from_slice(&cached.body).ok()),
                        _ => data.set(None),
                    }
                    offline.set(true);
                    failure.set(None);
                }
                Err(error) if matches!(error.status(), Some(403)) => {
                    forbidden.set(true);
                    data.set(None);
                    // The server answered, so whatever connection trouble the
                    // previous attempt had is over. Leaving the flag up would
                    // show "no server connection" beside a refusal that came
                    // from the server itself.
                    offline.set(false);
                    failure.set(None);
                }
                Err(error) => {
                    failure.set(Some(error.to_string()));
                    data.set(None);
                    offline.set(false);
                }
            }
            loading.set(false);
        });
    });

    if forbidden() {
        return rsx! {
            Forbidden {
                title: "This dashboard is for project members with production access.".to_string(),
                detail: Some(
                    "Ask an administrator if you need to see the project's production progress.".to_string()
                ),
            }
        };
    }

    let snapshot = data();
    let head_sub = snapshot
        .as_ref()
        .map(|row| {
            let mut parts = vec![row.project_code.clone(), row.project_name.clone()];
            if !row.client.is_empty() {
                parts.push(row.client.clone());
            }
            if !row.location.is_empty() {
                parts.push(row.location.clone());
            }
            parts.join(" · ")
        })
        .unwrap_or_else(|| project_code.clone());

    rsx! {
        PageHead {
            title: "Dashboard".to_string(),
            sub: Some(head_sub),
            on_pop_out,
            button {
                class: "btn primary",
                onclick: move |_| on_open_production.call(()),
                ui::Icon { name: "factory".to_string() }
                "Open Production"
            }
        }

        if offline() {
            div { class: "banner", role: "status",
                span { class: "dot", "aria-hidden": "true" }
                span { "No server connection: these figures are the last ones read on this computer." }
                span { class: "spacer" }
                button { class: "btn ghost sm", onclick: move |_| reload += 1, "Try again" }
            }
        }

        if let Some(message) = failure() {
            div { class: "banner blocked", role: "alert",
                ui::Icon { name: "alert-triangle".to_string() }
                span { "Could not load the dashboard: {message}" }
                span { class: "spacer" }
                button { class: "btn ghost sm", onclick: move |_| reload += 1, "Try again" }
            }
        }

        if loading() {
            // The skeleton is shaped like the real layout — four tiles, then the
            // pipeline strip, then the lists — so the page does not jump when the
            // numbers arrive.
            div { class: "stats",
                for index in 0..4 {
                    div { class: "stat", key: "{index}",
                        span { class: "sk", style: "width: 60%" }
                        span { class: "sk", style: "width: 40%; height: 24px; margin-top: 10px" }
                    }
                }
            }
            div { class: "card", SkeletonRows { rows: 4 } }
        } else if let Some(row) = snapshot {
            if row.pipeline.total_joints == 0 {
                // An empty dashboard is not an error: the project exists, it just
                // has no weld map, and importing one is the single next step.
                div { class: "card",
                    EmptyState {
                        title: "No weld map for this project yet".to_string(),
                        detail: Some(
                            "Production progress is counted per joint, so the dashboard stays empty until the map is imported.".to_string()
                        ),
                        action: rsx! {
                            button {
                                class: "btn primary",
                                style: "margin-top: 8px",
                                onclick: move |_| on_go.call(Route::WeldMap),
                                "Import weld map"
                            }
                        },
                    }
                }
            } else {
                StatTiles { data: row.clone() }
                Pipeline { data: row.clone() }
                div { class: "grid2",
                    JointList {
                        title: "Unresolved failures".to_string(),
                        empty: "No failure is waiting for a repair.".to_string(),
                        rows: row.pipeline.unresolved_failure_joints.clone(),
                        on_open: move |_| on_go.call(Route::Production),
                    }
                    JointList {
                        title: "Stalled joints".to_string(),
                        empty: "No joint has been idle for more than a week.".to_string(),
                        rows: row.pipeline.stalled_joints.clone(),
                        on_open: move |_| on_go.call(Route::Production),
                    }
                }
                CompanyWideAlerts { data: row.clone() }
            }
        }
    }
}

/// The four figures that answer "how far along, what is broken".
///
/// <para>A figure's state is a pill, never a coloured number: red is reserved for
/// a real failure, so "0 failed" stays in ordinary ink.</para>
#[component]
fn StatTiles(data: ProjectDashboardDto) -> Element {
    let pipeline = &data.pipeline;
    let share = if pipeline.total_joints > 0 {
        (pipeline.done as f64 / pipeline.total_joints as f64) * 100.0
    } else {
        0.0
    };

    rsx! {
        div { class: "stats",
            div { class: "stat",
                div { class: "stat-k", "Joints on the map" }
                div { class: "stat-v num", "{pipeline.total_joints}" }
                div { class: "stat-n", "Weld map rows for this project" }
            }
            div { class: "stat",
                div { class: "stat-k", "Fully passed" }
                div { class: "stat-v num", "{pipeline.done}" }
                div { class: "stat-n", "{share:.1}% of the map" }
            }
            div { class: "stat",
                div { class: "stat-k", "Failures unresolved" }
                div { class: "stat-v num", "{pipeline.unresolved_failures}" }
                div { class: "stat-n",
                    if pipeline.unresolved_failures > 0 {
                        ui::Pill { tone: "bad".to_string(), label: "Needs a repair".to_string() }
                    } else {
                        ui::Pill { tone: "ok".to_string(), label: "None open".to_string() }
                    }
                }
            }
            div { class: "stat",
                div { class: "stat-k", "Stalled over 7 days" }
                div { class: "stat-v num", "{pipeline.stalled}" }
                div { class: "stat-n", "{pipeline.in_progress} joints in progress" }
            }
        }
    }
}

/// The six steps, left to right.
///
/// <para>A joint sits in the FIRST step it has not passed, so "passed" and "at
/// this step" are two different numbers; the bar shows how far the step has got
/// through the whole map, and the line under it names the ones waiting here.</para>
#[component]
fn Pipeline(data: ProjectDashboardDto) -> Element {
    let total = data.pipeline.total_joints.max(1) as f64;
    let stages = data.pipeline.stages.clone();

    rsx! {
        section { class: "card",
            header {
                h2 { "Pipeline" }
                span { class: "hint", "A joint sits in the first step it has not passed" }
            }
            div { class: "stages",
                for stage in stages {
                    div { class: "stage", key: "{stage.stage:?}",
                        span { class: "stage-k", "{crate::stage_label(stage.stage)}" }
                        span { class: "stage-v num",
                            "{stage.passed}"
                            small { "passed" }
                        }
                        span { class: "stage-bar",
                            i { style: "width: {(stage.passed as f64 / total * 100.0).round() as i32}%" }
                        }
                        span { class: if stage.failed > 0 { "stage-n bad" } else { "stage-n" },
                            if stage.failed > 0 {
                                "{stage.failed} failed here"
                            } else {
                                "{stage.current} at this step"
                            }
                        }
                    }
                }
            }
        }
    }
}

/// A list of joints that need a person.
///
/// <para>Two lines per row: what it is, then what is wrong with it. The age sits
/// on the right in tabular figures so a column of ages can be scanned, and the
/// row's action is the only thing that looks pressable.</para>
#[component]
fn JointList(
    title: String,
    empty: String,
    rows: Vec<wms_contract::DashboardJointDto>,
    #[props(!default)] on_open: EventHandler<()>,
) -> Element {
    let is_empty = rows.is_empty();

    rsx! {
        section { class: "card",
            header {
                h2 { "{title}" }
                if !is_empty {
                    button { class: "btn ghost sm", onclick: move |_| on_open.call(()), "Open Production" }
                }
            }
            if is_empty {
                div { class: "empty", p { "{empty}" } }
            } else {
                div { class: "rows",
                    for row in rows {
                        div { class: "row", key: "{row.weld_map_drawing_no}/{row.joint_no}",
                            div { class: "row-main",
                                div { class: "row-name",
                                    "{row.weld_map_drawing_no} · {row.joint_no}"
                                }
                                div { class: "row-meta",
                                    if let Some(stage) = row.stage {
                                        "{crate::stage_label(stage)}"
                                    } else {
                                        "No step recorded"
                                    }
                                    if let Some(piece) = row.piece_mark_no.clone() {
                                        " · {piece}"
                                    }
                                }
                            }
                            span { class: "row-when num",
                                match row.days_idle {
                                    Some(days) => format!("{days} d"),
                                    None => "—".to_string(),
                                }
                            }
                            button { class: "btn sm", onclick: move |_| on_open.call(()), "Open" }
                        }
                    }
                }
            }
        }
    }
}

/// Certificates and tasks carry no project, so these tiles are the whole
/// company's. The heading says so rather than letting a reader assume the numbers
/// belong to the project above them.
#[component]
fn CompanyWideAlerts(data: ProjectDashboardDto) -> Element {
    let alerts = &data.alerts;
    rsx! {
        section { class: "card",
            header {
                h2 { "Company-wide" }
                span { class: "hint", "Certificates and tasks are not tied to a project" }
            }
            div { class: "rows",
                div { class: "row",
                    div { class: "row-main",
                        div { class: "row-name", "Welder certificates" }
                        div { class: "row-meta",
                            "{alerts.certificates_expired} expired · {alerts.certificates_expiring_soon} expire within {alerts.expiring_soon_days} days"
                        }
                    }
                    if alerts.certificates_expired > 0 {
                        ui::Pill { tone: "bad".to_string(), label: "Action needed".to_string() }
                    } else if alerts.certificates_expiring_soon > 0 {
                        ui::Pill { tone: "warn".to_string(), label: "Expiring".to_string() }
                    } else {
                        ui::Pill { tone: "ok".to_string(), label: "All valid".to_string() }
                    }
                }
                div { class: "row",
                    div { class: "row-main",
                        div { class: "row-name", "Tasks" }
                        div { class: "row-meta",
                            "{alerts.tasks_open} open · {alerts.tasks_overdue} overdue"
                        }
                    }
                    if alerts.tasks_overdue > 0 {
                        ui::Pill { tone: "bad".to_string(), label: "Overdue".to_string() }
                    } else {
                        ui::Pill { tone: "neutral".to_string(), label: "On schedule".to_string() }
                    }
                }
            }
        }
    }
}
