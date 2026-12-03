//! The NDT desk: build a Request from the queue, export the workbook the
//! vendor fills, import the report, then apply the verdict to the pipeline.

use std::collections::BTreeSet;
use std::sync::Arc;

use dioxus::prelude::*;
use wms_api::WmsApi;
use wms_contract::qc::{CreateNdtRequestRequest, NdtRequestDto};
use wms_contract::{JointKey, WeldSummaryRowDto};
use wms_storage::SqliteStore;

use crate::files::{self, ExportFolder};
use crate::ui::{EmptyState, PageHead, SkeletonRows};

const PAGE_SIZE: i32 = 500;

fn result_text(result: Option<&String>) -> &'static str {
    match result.map(String::as_str) {
        Some("Accept") => "Accept",
        Some("Reject") => "Reject",
        Some("Repair") => "Repair",
        Some("Rework") => "Rework",
        _ => "Pending",
    }
}

fn apply_request(
    client: Arc<WmsApi>,
    code: String,
    id: i64,
    on_error: EventHandler<String>,
    on_notice: EventHandler<String>,
    mut reload: Signal<u32>,
) {
    spawn(async move {
        match client.apply_ndt_request(&code, id).await {
            Ok(result) => {
                on_notice.call(format!(
                    "NDT applied: {} passed, {} failed.",
                    result.passed, result.failed
                ));
                reload += 1;
            }
            Err(error) => on_error.call(error.to_string()),
        }
    });
}

#[component]
pub fn NdtRequests(
    project_code: String,
    api: ReadSignal<Arc<WmsApi>>,
    store: ReadSignal<Arc<SqliteStore>>,
    #[props(!default)] on_error: EventHandler<String>,
    #[props(!default)] on_notice: EventHandler<String>,
) -> Element {
    let mut queue = use_signal(Vec::<WeldSummaryRowDto>::new);
    let mut requests = use_signal(Vec::<NdtRequestDto>::new);
    let mut checked = use_signal(BTreeSet::<String>::new);
    let mut busy = use_signal(|| false);
    let folder = use_signal(|| ExportFolder(None));
    let mut reload = use_signal(|| 0u32);
    let loader_code = project_code.clone();

    use_effect(move || {
        let _tick = reload();
        let code = loader_code.clone();
        let client = api.read().clone();
        spawn(async move {
            busy.set(true);
            match client
                .weld_summary(&code, 1, PAGE_SIZE, "&stage=NDT&holder=qc")
                .await
            {
                Ok(page) => queue.set(page.items),
                Err(error) => on_error.call(error.to_string()),
            }
            match client.ndt_requests(&code).await {
                Ok(list) => requests.set(list),
                Err(error) => on_error.call(error.to_string()),
            }
            busy.set(false);
        });
    });

    let create = {
        let client = api.read().clone();
        let code = project_code.clone();
        let on_error = on_error;
        let on_notice = on_notice;
        move |_| {
            let client = client.clone();
            let code = code.clone();
            let on_error = on_error;
            let on_notice = on_notice;
            let keys: Vec<JointKey> = checked()
                .iter()
                .map(|key| {
                    let (drawing, joint) = key.split_once('/').unwrap_or((key.as_str(), ""));
                    JointKey {
                        weld_map_drawing_no: drawing.to_string(),
                        joint_no: joint.to_string(),
                    }
                })
                .collect();
            spawn(async move {
                if keys.is_empty() {
                    on_error.call("Select at least one joint.".into());
                    return;
                }
                let request = CreateNdtRequestRequest {
                    joints: keys,
                    request_date: None,
                    request_no: None,
                    issued_to: None,
                    notes: None,
                };
                match client.create_ndt_request(&code, &request).await {
                    Ok(result) => {
                        on_notice.call(format!(
                            "Request {} created with {} inspection lines.",
                            result.request.request_no,
                            result.request.lines.len()
                        ));
                        checked.set(BTreeSet::new());
                        reload += 1;
                    }
                    Err(error) => on_error.call(error.to_string()),
                }
            });
        }
    };

    let import = {
        let client = api.read().clone();
        let store = store.read().clone();
        let code = project_code.clone();
        move |files: Vec<dioxus::html::FileData>| {
            let client = client.clone();
            let store = store.clone();
            let code = code.clone();
            let on_error = on_error;
            let on_notice = on_notice;
            spawn(async move {
                for file in files {
                    let bytes = match file.read_bytes().await {
                        Ok(bytes) => bytes,
                        Err(error) => {
                            on_error.call(format!("Cannot read {}: {error}", file.name()));
                            continue;
                        }
                    };
                    let path = format!(
                        "/api/v1/projects/{}/qc/inspections:import",
                        urlencoding::encode(&code)
                    );
                    match client
                        .import_file(store.as_ref(), &path, &file.name(), bytes.to_vec())
                        .await
                    {
                        Ok(report) => {
                            on_notice.call(format!(
                                "NDT report imported: {} rows, {} created.",
                                report.row_count, report.created
                            ));
                            reload += 1;
                        }
                        Err(error) => on_error.call(error.to_string()),
                    }
                }
            });
        }
    };

    rsx! {
        PageHead {
            title: "NDT workflow".to_string(),
            sub: Some(format!(
                "{} joints waiting · {} requests",
                queue().len(),
                requests().len()
            )),
            button {
                class: "btn primary",
                disabled: busy() || checked().is_empty(),
                onclick: create,
                "Create Request"
            }
        }

        if busy() && queue().is_empty() {
            SkeletonRows { rows: 5 }
        } else if queue().is_empty() {
            EmptyState {
                title: "No joints waiting for NDT".to_string(),
                detail: Some("A joint reaches this queue when Visual is accepted.".to_string()),
            }
        } else {
            div { class: "panel scroll",
                table { class: "grid",
                    thead { tr { th { "Select" } th { "Drawing" } th { "Joint" } th { "WPS" } th { "Step" } } }
                    tbody {
                        for row in queue() {
                            tr { key: "{row.weld_map_drawing_no}/{row.joint_no}",
                                td {
                                    input {
                                        r#type: "checkbox",
                                        checked: checked().contains(&format!("{}/{}", row.weld_map_drawing_no, row.joint_no)),
                                        onchange: {
                                            let key = format!("{}/{}", row.weld_map_drawing_no, row.joint_no);
                                            move |event| {
                                                let mut set = checked();
                                                if event.checked() { set.insert(key.clone()); } else { set.remove(&key); }
                                                checked.set(set);
                                            }
                                        },
                                    }
                                }
                                td { {row.weld_map_drawing_no.clone()} }
                                td { {row.joint_no.clone()} }
                                td { {row.wps_no.clone().unwrap_or_else(|| "—".into())} }
                                td { "NDT" }
                            }
                        }
                    }
                }
            }
        }

        h2 { "Requests" }
        if requests().is_empty() {
            EmptyState {
                title: "No NDT request yet".to_string(),
                detail: Some("Select joints above and create the first Request.".to_string()),
            }
        } else {
            for request in requests() {
                div { class: "panel", key: "{request.id}",
                    div { class: "row",
                        span { class: "row-main",
                            strong { {request.request_no.clone()} }
                            span { class: "page-sub", "{request.request_date} · {request.lines.len()} lines" }
                        }
                        button {
                            class: "btn sm",
                            onclick: {
                                let client = api.read().clone();
                                let path = format!(
                                    "/api/v1/projects/{}/ndt-requests/{}/export",
                                    urlencoding::encode(&project_code), request.id
                                );
                                let on_error = on_error;
                                let on_notice = on_notice;
                                move |_| files::save_download(
                                    client.clone(), path.clone(), folder, busy,
                                    on_notice, on_error,
                                )
                            },
                            "Export xlsx"
                        }
                        {
                            let request_id = request.id;
                            let client = api.read().clone();
                            let code = project_code.clone();
                            rsx! {
                                button {
                                    class: "btn primary sm",
                                    disabled: busy(),
                                    onclick: move |_| apply_request(
                                        client.clone(), code.clone(), request_id,
                                        on_error, on_notice, reload,
                                    ),
                                    "Apply verdict"
                                }
                            }
                        }
                    }
                    ul {
                        for line in request.lines.clone() {
                            li { key: "{line.method}-{line.weld_map_drawing_no}-{line.joint_no}",
                                "{line.weld_map_drawing_no} / {line.joint_no} · {line.method} · {result_text(line.result.as_ref())}"
                            }
                        }
                    }
                }
            }
        }

        div { class: "field",
            span { class: "field-label", "Import NDT report (.xlsx)" }
            input {
                r#type: "file",
                accept: ".xlsx",
                multiple: true,
                onchange: move |event| import(event.files()),
            }
        }

        crate::qc_grid::QcGrid {
            kind: crate::qc_grid::QcGridKind::Ndt,
            project_code: project_code.clone(),
            api: api.read().clone(),
            store: store.read().clone(),
            on_error,
            on_notice,
        }
    }
}
