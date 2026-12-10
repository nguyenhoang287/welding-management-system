//! Reactive form state bundles and the top-row QC cards (Import/Export + New
//! inspection).

use std::collections::BTreeMap;
use std::sync::Arc;

use dioxus::prelude::*;
use wms_api::WmsApi;
use wms_contract::qc::{
    CreateInspectionRequest, InspectionMethod, InspectionResult, JobApprovalDto, QualificationDto,
};
use wms_storage::SqliteStore;

use crate::qc_pending::PendingQcWrite;

use super::io::{
    ImportQcContext, TransferState, draft_inspection, enqueue, import_qc, parse_method, today,
};
use super::rows::InspectionSheetRow;

/// Shared handle bag for QC panels so card renderers keep concise signatures.
#[derive(Clone, Copy)]
pub(super) struct QcCtx {
    pub(super) project: Signal<String>,
    pub(super) api: ReadSignal<Arc<WmsApi>>,
    pub(super) store: ReadSignal<Arc<SqliteStore>>,
    pub(super) user_id: i64,
    pub(super) transfer: TransferState,
    pub(super) report_format: Signal<String>,
    pub(super) reload: Signal<u32>,
    pub(super) on_error: EventHandler<String>,
    pub(super) on_notice: EventHandler<String>,
}

/// Attempt-scoped drafts so selecting a row via Enter or double-click resets
/// the exact same fields.
#[derive(Clone, Copy)]
pub(super) struct AttemptForm {
    pub(super) selected: Signal<Option<i64>>,
    pub(super) drawing: Signal<String>,
    pub(super) joint: Signal<String>,
    pub(super) report: Signal<String>,
    pub(super) standard: Signal<String>,
    pub(super) clause: Signal<String>,
    pub(super) verdict: Signal<InspectionResult>,
    pub(super) result_date: Signal<String>,
    pub(super) result_date_error: Signal<Option<String>>,
    pub(super) defect_type: Signal<String>,
    pub(super) defect_location: Signal<String>,
    pub(super) defect_length: Signal<String>,
    pub(super) defect_unit: Signal<String>,
    pub(super) defect_errors: Signal<BTreeMap<String, String>>,
    pub(super) repair_method: Signal<InspectionMethod>,
}

impl AttemptForm {
    pub(super) fn use_init() -> Self {
        Self {
            selected: use_signal(|| None::<i64>),
            drawing: use_signal(String::new),
            joint: use_signal(String::new),
            report: use_signal(String::new),
            standard: use_signal(String::new),
            clause: use_signal(String::new),
            verdict: use_signal(|| InspectionResult::Accept),
            result_date: use_signal(today),
            result_date_error: use_signal(|| None::<String>),
            defect_type: use_signal(String::new),
            defect_location: use_signal(String::new),
            defect_length: use_signal(String::new),
            defect_unit: use_signal(String::new),
            defect_errors: use_signal(BTreeMap::<String, String>::new),
            repair_method: use_signal(|| InspectionMethod::VT),
        }
    }

    pub(super) fn select(&mut self, row: &InspectionSheetRow) {
        self.selected.set(Some(row.id));
        self.drawing.set(row.drawing.clone());
        self.joint.set(row.joint.clone());
        self.reset_attempt_drafts();
        self.repair_method.set(row.method);
    }

    pub(super) fn clear(&mut self) {
        self.selected.set(None);
        self.reset_attempt_drafts();
    }

    fn reset_attempt_drafts(&mut self) {
        self.report.set(String::new());
        self.standard.set(String::new());
        self.clause.set(String::new());
        self.verdict.set(InspectionResult::Accept);
        self.result_date.set(today());
        self.result_date_error.set(None);
        self.defect_type.set(String::new());
        self.defect_location.set(String::new());
        self.defect_length.set(String::new());
        self.defect_unit.set(String::new());
        self.defect_errors.set(BTreeMap::new());
    }
}

/// New-inspection form fields (drawing/joint live on `AttemptForm` so picking a
/// row seeds them).
#[derive(Clone, Copy)]
pub(super) struct InspectionFormState {
    pub(super) request_date: Signal<String>,
    pub(super) reexam_repair: Signal<String>,
    pub(super) method: Signal<InspectionMethod>,
    pub(super) errors: Signal<BTreeMap<String, String>>,
}

impl InspectionFormState {
    pub(super) fn use_init() -> Self {
        Self {
            request_date: use_signal(today),
            reexam_repair: use_signal(String::new),
            method: use_signal(|| InspectionMethod::RT),
            errors: use_signal(BTreeMap::<String, String>::new),
        }
    }
}

/// Repair + welder qualification check signals.
#[derive(Clone, Copy)]
pub(super) struct RepairFormState {
    pub(super) date: Signal<String>,
    pub(super) errors: Signal<BTreeMap<String, String>>,
    pub(super) id: Signal<String>,
    pub(super) welder: Signal<String>,
    pub(super) wps: Signal<String>,
    pub(super) certificate: Signal<String>,
    pub(super) process: Signal<String>,
    pub(super) position: Signal<String>,
    pub(super) material: Signal<String>,
    pub(super) thickness: Signal<String>,
    pub(super) od: Signal<String>,
    pub(super) backing: Signal<String>,
    pub(super) use_joint_requirements: Signal<bool>,
    pub(super) qualification: Signal<Option<QualificationDto>>,
}

impl RepairFormState {
    pub(super) fn use_init() -> Self {
        Self {
            date: use_signal(today),
            errors: use_signal(BTreeMap::<String, String>::new),
            id: use_signal(String::new),
            welder: use_signal(String::new),
            wps: use_signal(String::new),
            certificate: use_signal(String::new),
            process: use_signal(String::new),
            position: use_signal(String::new),
            material: use_signal(String::new),
            thickness: use_signal(String::new),
            od: use_signal(String::new),
            backing: use_signal(String::new),
            use_joint_requirements: use_signal(|| true),
            qualification: use_signal(|| None::<QualificationDto>),
        }
    }
}

/// Job approval card signals.
#[derive(Clone, Copy)]
pub(super) struct JobFormState {
    pub(super) job_note: Signal<String>,
    pub(super) decision_note: Signal<String>,
    pub(super) job_id: Signal<String>,
    pub(super) job: Signal<Option<JobApprovalDto>>,
}

impl JobFormState {
    pub(super) fn use_init() -> Self {
        Self {
            job_note: use_signal(String::new),
            decision_note: use_signal(String::new),
            job_id: use_signal(String::new),
            job: use_signal(|| None::<JobApprovalDto>),
        }
    }
}

pub(super) fn render_import_and_new_inspection(
    ctx: QcCtx,
    mut attempt: AttemptForm,
    mut form: InspectionFormState,
) -> Element {
    let mut transferring = ctx.transfer.busy;
    let export_folder = ctx.transfer.export_folder;
    let errors = (form.errors)();
    rsx! {
        div { class: "grid2",
            div { class: "card",
                header { h2 { "QC import / export" } }
                div { class: "card-body", style: "display:flex;flex-direction:column;gap:8px",
                    crate::ui::FileZone {
                        label: "Choose an inspections workbook".to_string(),
                        hint: "Excel .xlsx. Import is online-only and all-or-nothing; a refusal names every broken row by its Excel line number.".to_string(),
                        accept: ".xlsx".to_string(),
                        disabled: transferring(),
                        on_files: move |files: Vec<dioxus::html::FileData>| import_qc(files, ImportQcContext {
                            api: ctx.api.read().clone(),
                            store: ctx.store.read().clone(),
                            project: (ctx.project)(),
                            transfer: ctx.transfer,
                            on_notice: ctx.on_notice,
                            on_error: ctx.on_error,
                            reload: ctx.reload,
                        }),
                    }
                    div { class: "filters",
                        button {
                            class: "btn",
                            disabled: transferring(),
                            onclick: move |_| {
                                if transferring() {
                                    return;
                                }
                                transferring.set(true);
                                let path = format!(
                                    "/api/v1/projects/{}/qc/inspections:export?template=true",
                                    urlencoding::encode(&(ctx.project)())
                                );
                                crate::files::save_download(
                                    ctx.api.read().clone(),
                                    path,
                                    export_folder,
                                    transferring,
                                    ctx.on_notice,
                                    ctx.on_error,
                                );
                            },
                            if transferring() { "Exporting…" } else { "Download template" }
                        }
                        button {
                            class: "btn",
                            disabled: transferring(),
                            onclick: move |_| {
                                if transferring() {
                                    return;
                                }
                                transferring.set(true);
                                let path = format!(
                                    "/api/v1/projects/{}/qc/inspections:export",
                                    urlencoding::encode(&(ctx.project)())
                                );
                                crate::files::save_download(
                                    ctx.api.read().clone(),
                                    path,
                                    export_folder,
                                    transferring,
                                    ctx.on_notice,
                                    ctx.on_error,
                                );
                            },
                            if transferring() { "Exporting…" } else { "Export register" }
                        }
                    }
                }
            }
            div { class: "card",
                header { h2 { "New inspection" } }
                div { class: "card-body", style: "display:flex;flex-direction:column;gap:8px",
                    div { class: "field", label { "Drawing" }
                        input { class: "inp", value: "{attempt.drawing}", oninput: move |e| attempt.drawing.set(e.value()) }
                        if let Some(message) = errors.get("weldMapDrawingNo") {
                            p { class: "field-error", "{message}" }
                        }
                    }
                    div { class: "field", label { "Joint" }
                        input { class: "inp", value: "{attempt.joint}", oninput: move |e| attempt.joint.set(e.value()) }
                        if let Some(message) = errors.get("jointNo") {
                            p { class: "field-error", "{message}" }
                        }
                    }
                    div { class: "field", label { "Request date" }
                        crate::ui::DateField {
                            value: (form.request_date)(),
                            on_change: move |next: String| form.request_date.set(next),
                        }
                        if let Some(message) = errors.get("requestDate") {
                            p { class: "field-error", "{message}" }
                        }
                    }
                    div { class: "field", label { "Method" }
                        crate::ui::Select {
                            value: format!("{:?}", (form.method)()),
                            options: InspectionMethod::ALL
                                .iter()
                                .map(|option| (format!("{option:?}"), option.label().to_string()))
                                .collect(),
                            on_change: move |next: String| form.method.set(parse_method(&next)),
                        }
                    }
                    div { class: "field", label { "Re-exam of repair id (optional)" }
                        input {
                            class: "inp",
                            placeholder: "Repair id",
                            value: "{form.reexam_repair}",
                            oninput: move |e| form.reexam_repair.set(e.value()),
                        }
                        if let Some(message) = errors.get("reexamRepairId") {
                            p { class: "field-error", "{message}" }
                        }
                        p { class: "page-sub",
                            "Leave empty for a first attempt. A re-exam must name the repair id, the same joint, "
                            "the method the repair requires, and a request date on or after the repair date."
                        }
                    }
                    button {
                        class: "btn primary",
                        onclick: move |_| {
                            let draft = match draft_inspection(
                                &(attempt.drawing)(),
                                &(attempt.joint)(),
                                &(form.request_date)(),
                                &(form.reexam_repair)(),
                            ) {
                                Ok(draft) => {
                                    form.errors.set(BTreeMap::new());
                                    draft
                                }
                                Err(errors) => {
                                    form.errors.set(errors);
                                    return;
                                }
                            };
                            let request = CreateInspectionRequest {
                                weld_map_drawing_no: draft.drawing,
                                joint_no: draft.joint,
                                method: (form.method)(),
                                request_date: draft.request_date,
                                request_no: None,
                                inspector: None,
                                coverage_percent: None,
                                reexam_repair_id: draft.reexam_repair_id,
                                notes: None,
                            };
                            enqueue(
                                ctx.api.read().clone(),
                                ctx.store.read().clone(),
                                PendingQcWrite::inspection((ctx.project)(), request),
                                ctx.on_error,
                                ctx.reload,
                            );
                        },
                        "Queue inspection"
                    }
                }
            }
        }
    }
}
