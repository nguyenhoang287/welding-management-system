//! Detail panels for the selected inspection attempt (result, defects, repair
//! & welder qualification) and the maker-checker QC job approval workflow.

use std::collections::BTreeMap;

use dioxus::prelude::*;
use wms_contract::qc::{
    AddDefectRequest, ApproveJobRequest, CheckQualificationRequest, CreateJobApprovalRequest,
    CreateRepairRequest, DefectDto, InspectionDto, InspectionMethod, InspectionResult,
    RecordInspectionResultRequest,
};

use crate::qc_pending::PendingQcWrite;

use super::forms::{AttemptForm, InspectionFormState, JobFormState, QcCtx, RepairFormState};
use super::io::{
    check_qualification, draft_defect, draft_repair, enqueue, load_job, nonempty, optional_id,
    parse_date, parse_method, parse_result,
};
use super::rows::{result_label, result_tone};

pub(super) fn render_selected_attempt_card(
    ctx: QcCtx,
    row: InspectionDto,
    defect_list: Vec<DefectDto>,
    mut attempt: AttemptForm,
    mut inspection_form: InspectionFormState,
    mut repair: RepairFormState,
) -> Element {
    let repair_form_errors = (repair.errors)();
    rsx! {
        div { class: "card",
            div { class: "card-body",
                h3 { "Selected attempt #{row.id} — {row.weld_map_drawing_no}/{row.joint_no}" }
                div { class: "filters",
                    span { class: "page-sub", "Current result:" }
                    crate::ui::Pill {
                        tone: result_tone(row.result).to_string(),
                        label: result_label(row.result).to_string(),
                    }
                    button {
                        class: "btn ghost sm",
                        style: "margin-left: auto",
                        onclick: move |_| attempt.clear(),
                        "Clear selection"
                    }
                }
                if let Some(id) = row.repair_id {
                    div { class: "filters",
                        span { class: "page-sub", "Repair #{id} was opened from this attempt." }
                        button {
                            class: "btn sm",
                            onclick: {
                                let drawing_value = row.weld_map_drawing_no.clone();
                                let joint_value = row.joint_no.clone();
                                move |_| {
                                    inspection_form.reexam_repair.set(id.to_string());
                                    attempt.drawing.set(drawing_value.clone());
                                    attempt.joint.set(joint_value.clone());
                                }
                            },
                            "Use as re-exam repair"
                        }
                    }
                }
                if row.result == InspectionResult::Pending {
                    div { style: "display:grid;grid-template-columns:repeat(3,1fr);gap:8px;",
                        input { class: "inp", placeholder: "Report no", value: "{attempt.report}", oninput: move |e| attempt.report.set(e.value()) }
                        input { class: "inp", placeholder: "Standard", value: "{attempt.standard}", oninput: move |e| attempt.standard.set(e.value()) }
                        input { class: "inp", placeholder: "Clause", value: "{attempt.clause}", oninput: move |e| attempt.clause.set(e.value()) }
                    }
                    div { class: "field", label { "Inspection date" }
                        crate::ui::DateField {
                            value: (attempt.result_date)(),
                            on_change: move |next: String| attempt.result_date.set(next),
                        }
                        if let Some(message) = (attempt.result_date_error)() {
                            p { class: "field-error", "{message}" }
                        }
                    }
                    div { class: "field", label { "Verdict" }
                        crate::ui::Select {
                            value: format!("{:?}", (attempt.verdict)()),
                            options: vec![
                                ("Accept".to_string(), "Accept".to_string()),
                                ("Reject".to_string(), "Reject".to_string()),
                                ("Repair".to_string(), "Repair".to_string()),
                                ("Rework".to_string(), "Rework".to_string()),
                            ],
                            on_change: move |next: String| attempt.verdict.set(parse_result(&next)),
                        }
                    }
                    button {
                        class: "btn",
                        onclick: move |_| {
                            let Some(date) = parse_date(&(attempt.result_date)()) else {
                                attempt.result_date_error.set(Some("Enter the inspection date as YYYY-MM-DD.".into()));
                                return;
                            };
                            attempt.result_date_error.set(None);
                            let request = RecordInspectionResultRequest {
                                inspection_id: row.id,
                                inspection_date: date,
                                report_no: nonempty(&(attempt.report)()),
                                acceptance_standard: nonempty(&(attempt.standard)()),
                                acceptance_clause: nonempty(&(attempt.clause)()),
                                result: (attempt.verdict)(),
                                inspector: None,
                                notes: None,
                            };
                            enqueue(
                                ctx.api.read().clone(),
                                ctx.store.read().clone(),
                                PendingQcWrite::result((ctx.project)(), request),
                                ctx.on_error,
                                ctx.reload,
                            );
                        },
                        "Queue result"
                    }
                } else {
                    div { class: "page-sub", style: "margin-top:12px",
                        "Record a result first: defects attach to an inspection result."
                    }
                }
                if row.result != InspectionResult::Pending {
                    div { style: "margin-top:12px;",
                        h4 { "Defects" }
                        if defect_list.is_empty() {
                            p { class: "page-sub", "No defects recorded for this result." }
                        }
                        for defect in defect_list.iter() {
                            div { key: "{defect.id}",
                                p { "{defect.defect_type} at {defect.location}" }
                                if defect.length.is_some() || defect.unit.is_some() || defect.notes.is_some() {
                                    p { class: "page-sub",
                                        if let Some(length) = defect.length {
                                            "Length: {length}"
                                        }
                                        if let Some(unit) = defect.unit.clone() {
                                            " {unit}"
                                        }
                                        if let Some(notes) = defect.notes.clone() {
                                            " · {notes}"
                                        }
                                    }
                                }
                            }
                        }
                        if !(attempt.defect_errors)().is_empty() {
                            ul { class: "field-error",
                                for (field, message) in (attempt.defect_errors)().iter() {
                                    li { key: "{field}", "{field}: {message}" }
                                }
                            }
                        }
                        input { class: "inp", placeholder: "Defect type", value: "{attempt.defect_type}", oninput: move |e| attempt.defect_type.set(e.value()) }
                        input { class: "inp", placeholder: "Location", value: "{attempt.defect_location}", oninput: move |e| attempt.defect_location.set(e.value()) }
                        input { class: "inp", placeholder: "Length", value: "{attempt.defect_length}", oninput: move |e| attempt.defect_length.set(e.value()) }
                        input { class: "inp", placeholder: "Unit", value: "{attempt.defect_unit}", oninput: move |e| attempt.defect_unit.set(e.value()) }
                        button {
                            class: "btn",
                            onclick: {
                                let drawing_value = row.weld_map_drawing_no.clone();
                                let joint_value = row.joint_no.clone();
                                let inspection_id = row.id;
                                move |_| {
                                    let draft = match draft_defect(
                                        &(attempt.defect_type)(),
                                        &(attempt.defect_location)(),
                                        &(attempt.defect_length)(),
                                        &(attempt.defect_unit)(),
                                    ) {
                                        Ok(draft) => {
                                            attempt.defect_errors.set(BTreeMap::new());
                                            draft
                                        }
                                        Err(errors) => {
                                            attempt.defect_errors.set(errors);
                                            return;
                                        }
                                    };
                                    let request = AddDefectRequest {
                                        inspection_id,
                                        defect_type: draft.defect_type,
                                        location: draft.location,
                                        size: None,
                                        length: draft.length,
                                        unit: draft.unit,
                                        notes: None,
                                    };
                                    let write = PendingQcWrite::defect(
                                        (ctx.project)(),
                                        drawing_value.clone(),
                                        joint_value.clone(),
                                        request,
                                    );
                                    enqueue(ctx.api.read().clone(), ctx.store.read().clone(), write, ctx.on_error, ctx.reload);
                                }
                            },
                            "Queue defect"
                        }
                    }
                }
                if matches!(row.result, InspectionResult::Reject | InspectionResult::Repair | InspectionResult::Rework) {
                    div { style: "margin-top:12px;",
                        h4 { "Repair" }
                        div { style: "display:grid;grid-template-columns:repeat(3,1fr);gap:8px;",
                            div { class: "field", label { "Repair date" }
                                crate::ui::DateField {
                                    value: (repair.date)(),
                                    on_change: move |next: String| repair.date.set(next),
                                }
                            }
                            div { class: "field", label { "Required re-exam method" }
                                crate::ui::Select {
                                    value: format!("{:?}", (attempt.repair_method)()),
                                    options: InspectionMethod::ALL
                                        .iter()
                                        .map(|option| (format!("{option:?}"), option.label().to_string()))
                                        .collect(),
                                    on_change: move |next: String| attempt.repair_method.set(parse_method(&next)),
                                }
                            }
                            input { class: "inp", placeholder: "Welder id", value: "{repair.welder}", oninput: move |e| repair.welder.set(e.value()) }
                            input { class: "inp", placeholder: "WPS revision id", value: "{repair.wps}", oninput: move |e| repair.wps.set(e.value()) }
                            input { class: "inp", placeholder: "Certificate id", value: "{repair.certificate}", oninput: move |e| repair.certificate.set(e.value()) }
                            input { class: "inp", placeholder: "Process", value: "{repair.process}", oninput: move |e| repair.process.set(e.value()) }
                            input { class: "inp", placeholder: "Position", value: "{repair.position}", oninput: move |e| repair.position.set(e.value()) }
                            input { class: "inp", placeholder: "Base material", value: "{repair.material}", oninput: move |e| repair.material.set(e.value()) }
                            input { class: "inp", placeholder: "Thickness", value: "{repair.thickness}", oninput: move |e| repair.thickness.set(e.value()) }
                            input { class: "inp", placeholder: "Outside diameter", value: "{repair.od}", oninput: move |e| repair.od.set(e.value()) }
                            input { class: "inp", placeholder: "Backing", value: "{repair.backing}", oninput: move |e| repair.backing.set(e.value()) }
                        }
                        p { "The certificate/WPS must carry a process, a position, a material, thickness/OD and a valid date. The server refuses a repair without them." }
                        p { class: "page-sub",
                            "The required re-exam method is the method the re-exam request must use. It is not forced "
                            "to the method that failed — pick what the repair actually requires."
                        }
                        input { class: "inp", placeholder: "Repair id (once created)", value: "{repair.id}", oninput: move |e| repair.id.set(e.value()) }
                        label {
                            input { r#type: "checkbox", checked: (repair.use_joint_requirements)(), onchange: move |e| repair.use_joint_requirements.set(e.checked()) }
                            " Take the requirements from the current weld map (process, material, thickness, OD)"
                        }
                        if !repair_form_errors.is_empty() {
                            ul { class: "field-error",
                                for (field, message) in repair_form_errors.iter() {
                                    li { key: "{field}", "{field}: {message}" }
                                }
                            }
                        }
                        button {
                            class: "btn",
                            onclick: {
                                let drawing_value = row.weld_map_drawing_no.clone();
                                let joint_value = row.joint_no.clone();
                                let inspection_id = row.id;
                                move |_| {
                                    let draft = match draft_repair(
                                        &(repair.date)(),
                                        &(repair.welder)(),
                                        &(repair.wps)(),
                                        &(repair.certificate)(),
                                        &(repair.thickness)(),
                                        &(repair.od)(),
                                    ) {
                                        Ok(draft) => {
                                            repair.errors.set(BTreeMap::new());
                                            draft
                                        }
                                        Err(errors) => {
                                            repair.errors.set(errors);
                                            return;
                                        }
                                    };
                                    let request = CreateRepairRequest {
                                        inspection_id,
                                        repair_date: draft.repair_date,
                                        required_reexam_method: (attempt.repair_method)(),
                                        welder_id: draft.welder_id,
                                        wps_revision_id: draft.wps_revision_id,
                                        certificate_id: draft.certificate_id,
                                        process: nonempty(&(repair.process)()),
                                        position: nonempty(&(repair.position)()),
                                        base_material: nonempty(&(repair.material)()),
                                        thickness: draft.thickness,
                                        outside_diameter: draft.outside_diameter,
                                        backing: nonempty(&(repair.backing)()),
                                        notes: None,
                                    };
                                    let write = PendingQcWrite::repair(
                                        (ctx.project)(),
                                        drawing_value.clone(),
                                        joint_value.clone(),
                                        request,
                                    );
                                    enqueue(ctx.api.read().clone(), ctx.store.read().clone(), write, ctx.on_error, ctx.reload);
                                }
                            },
                            "Create repair"
                        }
                        button {
                            class: "btn",
                            onclick: move |_| {
                                let id = match optional_id(&(repair.id)()) {
                                    Ok(Some(id)) => id,
                                    Ok(None) => {
                                        repair.errors.set(BTreeMap::from([(
                                            "repairId".to_string(),
                                            "Repair id is required for a qualification check.".to_string(),
                                        )]));
                                        return;
                                    }
                                    Err(message) => {
                                        repair.errors.set(BTreeMap::from([("repairId".to_string(), message.to_string())]));
                                        return;
                                    }
                                };
                                let draft = match draft_repair(
                                    &(repair.date)(),
                                    &(repair.welder)(),
                                    &(repair.wps)(),
                                    &(repair.certificate)(),
                                    &(repair.thickness)(),
                                    &(repair.od)(),
                                ) {
                                    Ok(draft) => {
                                        repair.errors.set(BTreeMap::new());
                                        draft
                                    }
                                    Err(errors) => {
                                        repair.errors.set(errors);
                                        return;
                                    }
                                };
                                let request = CheckQualificationRequest {
                                    repair_id: id,
                                    action_date: draft.repair_date,
                                    process: nonempty(&(repair.process)()),
                                    position: nonempty(&(repair.position)()),
                                    base_material: nonempty(&(repair.material)()),
                                    thickness: draft.thickness,
                                    outside_diameter: draft.outside_diameter,
                                    backing: nonempty(&(repair.backing)()),
                                    use_joint_requirements: (repair.use_joint_requirements)(),
                                };
                                check_qualification(
                                    ctx.api.read().clone(),
                                    (ctx.project)(),
                                    request,
                                    repair.qualification,
                                    ctx.on_error,
                                );
                            },
                            "Check the welder is qualified"
                        }
                        if let Some(value) = (repair.qualification)() {
                            p { "Kết luận: {value.decision} · Rule {value.rule_version}" }
                            for reason in value.reasons {
                                p { key: "{reason}", "{reason}" }
                            }
                        }
                    }
                }
            }
        }
    }
}

pub(super) fn render_job_approval_card(
    ctx: QcCtx,
    job_target: Option<InspectionDto>,
    mut jobs: JobFormState,
) -> Element {
    let mut transferring = ctx.transfer.busy;
    let export_folder = ctx.transfer.export_folder;
    let job_ready = job_target.as_ref().is_some_and(|target| {
        !target.weld_map_drawing_no.trim().is_empty() && !target.joint_no.trim().is_empty()
    });
    rsx! {
        div { class: "card",
            header { h2 { "QC job approval" } }
            div { class: "card-body", style: "display:flex;flex-direction:column;gap:8px",
                p { class: "page-sub",
                    "Preparing and approving are two different people. The server re-checks all the evidence; "
                    "this screen never signs anything off by itself."
                }
                input {
                    class: "inp",
                    placeholder: "Job note",
                    value: "{jobs.job_note}",
                    oninput: move |e| jobs.job_note.set(e.value()),
                }
                if let Some(target) = job_target.clone() {
                    p { class: "page-sub",
                        "Target joint: {target.weld_map_drawing_no} / {target.joint_no}"
                    }
                } else {
                    p { class: "page-sub",
                        "Select an inspection attempt first: the job names the joint it is prepared for."
                    }
                }
                div { class: "filters",
                    button {
                        class: "btn",
                        disabled: !job_ready,
                        onclick: move |_| {
                            let Some(target) = job_target.clone() else {
                                ctx.on_error.call("Select an inspection attempt before preparing a job.".into());
                                return;
                            };
                            let drawing = target.weld_map_drawing_no.trim();
                            let joint = target.joint_no.trim();
                            if drawing.is_empty() || joint.is_empty() {
                                ctx.on_error.call(
                                    "The selected attempt has no joint, so a job cannot name it.".into(),
                                );
                                return;
                            }
                            let request = CreateJobApprovalRequest {
                                target_type: "Joint".into(),
                                spool_code: None,
                                weld_map_drawing_no: Some(drawing.to_string()),
                                joint_no: Some(joint.to_string()),
                                note: nonempty(&(jobs.job_note)()),
                            };
                            enqueue(
                                ctx.api.read().clone(),
                                ctx.store.read().clone(),
                                PendingQcWrite::job((ctx.project)(), request),
                                ctx.on_error,
                                ctx.reload,
                            );
                        },
                        "Prepare the job"
                    }
                    input {
                        class: "inp",
                        style: "max-width: 140px",
                        placeholder: "Job id",
                        value: "{jobs.job_id}",
                        oninput: move |e| jobs.job_id.set(e.value()),
                    }
                    button {
                        class: "btn",
                        onclick: move |_| {
                            let Ok(id) = (jobs.job_id)().trim().parse::<i64>() else {
                                ctx.on_error.call("Job id is required.".into());
                                return;
                            };
                            load_job(ctx.api.read().clone(), (ctx.project)(), id, jobs.job, ctx.on_error);
                        },
                        "View the job"
                    }
                }
                if (jobs.job)().as_ref().is_some_and(|value| value.prepared_by == ctx.user_id) {
                    p { class: "page-sub",
                        "You prepared this job; maker-checker does not allow you to approve it yourself."
                    }
                } else {
                    div { class: "filters",
                        input {
                            class: "inp",
                            placeholder: "Reason for the decision",
                            value: "{jobs.decision_note}",
                            oninput: move |e| jobs.decision_note.set(e.value()),
                        }
                        button {
                            class: "btn primary",
                            onclick: move |_| {
                                let Ok(id) = (jobs.job_id)().trim().parse::<i64>() else {
                                    ctx.on_error.call("Job id is required.".into());
                                    return;
                                };
                                if (jobs.decision_note)().trim().is_empty() {
                                    ctx.on_error.call("A decision note is required.".into());
                                    return;
                                }
                                let request = ApproveJobRequest {
                                    note: (jobs.decision_note)().trim().into(),
                                };
                                enqueue(
                                    ctx.api.read().clone(),
                                    ctx.store.read().clone(),
                                    PendingQcWrite::approve_job((ctx.project)(), id, request),
                                    ctx.on_error,
                                    ctx.reload,
                                );
                            },
                            "Approve the job"
                        }
                    }
                }
                if let Some(value) = (jobs.job)() {
                    div { class: "rows",
                        div { class: "row",
                            div { class: "row-main",
                                div { class: "row-name with-pill",
                                    span { class: "row-id", "{value.job_no}" }
                                    crate::ui::Pill {
                                        tone: if value.status == "Approved" { "ok".to_string() } else { "warn".to_string() },
                                        label: value.status.clone(),
                                    }
                                }
                                div { class: "row-meta",
                                    "Prepared by {value.prepared_by_name.clone().unwrap_or_default()}"
                                    if value.status == "Approved" {
                                        " · Approved by {value.approved_by_name.clone().unwrap_or_default()}"
                                    }
                                    if let Some(rule) = value.rule_version.clone() {
                                        " · Rule {rule}"
                                    }
                                }
                            }
                            button {
                                class: "btn sm",
                                disabled: transferring(),
                                onclick: move |_| {
                                    let Ok(id) = (jobs.job_id)().trim().parse::<i64>() else {
                                        ctx.on_error.call("Job id is required.".into());
                                        return;
                                    };
                                    if transferring() {
                                        return;
                                    }
                                    transferring.set(true);
                                    let path = format!(
                                        "/api/v1/projects/{}/qc/jobs/{id}:report?format={}",
                                        urlencoding::encode(&(ctx.project)()),
                                        urlencoding::encode(&(ctx.report_format)()),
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
                                if transferring() { "Exporting…" } else { "Download the report" }
                            }
                        }
                        for joint in value.snapshot.iter() {
                            div { class: "row", key: "{joint.weld_map_drawing_no}:{joint.joint_no}",
                                div { class: "row-main",
                                    div { class: "row-name", "{joint.weld_map_drawing_no} / {joint.joint_no}" }
                                    div { class: "row-meta",
                                        "{joint.evidence.len()} evidence · "
                                        if joint.complete { "Complete" } else { "Not complete" }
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
