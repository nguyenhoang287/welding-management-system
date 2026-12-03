use std::collections::BTreeMap;
use std::sync::Arc;

use chrono::NaiveDate;
use dioxus::prelude::*;
use wms_api::{ApiFailure, WmsApi};
use wms_contract::PagedResult;
use wms_contract::qc::{
    AddDefectRequest, ApproveJobRequest, CheckQualificationRequest, CreateInspectionRequest,
    CreateJobApprovalRequest, CreateRepairRequest, DefectDto, HoldDto, InspectionDto,
    InspectionMethod, InspectionResult, JobApprovalDto, JointQcSummaryDto, QualificationDto,
    RecordInspectionResultRequest, ReleaseHoldRequest, SetHoldRequest,
};
use wms_storage::SqliteStore;
use wms_sync::SyncStore;

use crate::qc_pending::PendingQcWrite;

/// The server's own default page size. A page this size still carries `total`,
/// so the screen can say when older attempts are on a later page instead of
/// pretending the newest 200 rows are the whole register.
const QC_PAGE_SIZE: i32 = 200;

/// The last page a list of `total` rows has. At least 1, because an empty list
/// still has a page 1 to show.
fn last_page(total: i32) -> i32 {
    if total <= QC_PAGE_SIZE {
        1
    } else {
        (total + QC_PAGE_SIZE - 1) / QC_PAGE_SIZE
    }
}

type FieldErrors = BTreeMap<String, String>;

#[derive(Clone, Copy)]
struct TransferState {
    busy: Signal<bool>,
    export_folder: Signal<crate::files::ExportFolder>,
}

/// The formats `GET .../qc/report` and `GET .../qc/jobs/{id}:report` accept
/// (docs/api-contract.md §3.3b), in the order the dropdown offers them.
const QC_REPORT_FORMATS: [&str; 3] = ["xlsx", "pdf", "docx"];

/// The pill tone for an inspection result. `Reject` and `Repair` are different
/// answers — a rejected joint goes back to the welder, a repair one goes through
/// a repair record and a re-exam — so they cannot share one grey "neutral" pill.
/// Colour is never the only signal: the label next to the pill is the result word.
fn result_tone(result: InspectionResult) -> &'static str {
    match result {
        InspectionResult::Pending => "neutral",
        InspectionResult::Accept => "ok",
        InspectionResult::Reject => "bad",
        // Rework and Repair both mean "not accepted, but the joint is not scrapped
        // either": warn keeps them apart from a plain rejection.
        InspectionResult::Repair | InspectionResult::Rework => "warn",
    }
}

/// The word shown in the result pill. The word, not the colour, carries the
/// meaning: `Reject` and `Repair` are different dispositions of the joint and the
/// label has to say which one, because a red-ish pill alone cannot.
fn result_label(result: InspectionResult) -> &'static str {
    match result {
        InspectionResult::Pending => "Pending",
        InspectionResult::Accept => "Accept",
        InspectionResult::Reject => "Reject",
        InspectionResult::Repair => "Repair",
        InspectionResult::Rework => "Rework",
    }
}

#[component]
pub fn Quality(
    project_code: String,
    api: ReadSignal<std::sync::Arc<WmsApi>>,
    store: ReadSignal<std::sync::Arc<SqliteStore>>,
    #[props(!default)] user_id: i64,
    #[props(!default)] on_error: EventHandler<String>,
    /// Success messages (an import summary, the path a report was saved to).
    /// They used to travel through `on_error`, so "12 rows imported" arrived as a
    /// red refusal banner — and a banner that cries wolf stops being read.
    #[props(default)]
    on_notice: EventHandler<String>,
) -> Element {
    let mut inspections = use_signal(Vec::<InspectionDto>::new);
    let mut inspection_total = use_signal(|| 0i32);
    let mut inspection_page = use_signal(|| 1i32);
    let mut defects = use_signal(Vec::<DefectDto>::new);
    let mut holds = use_signal(Vec::<HoldDto>::new);
    let mut hold_total = use_signal(|| 0i32);
    let mut hold_page = use_signal(|| 1i32);
    let mut inspections_offline = use_signal(|| false);
    let mut holds_offline = use_signal(|| false);
    let mut summary = use_signal(|| None::<JointQcSummaryDto>);
    let mut selected = use_signal(|| None::<i64>);
    // Which attempt the `defects`/`summary` signals currently describe. Without
    // it, a row picked after another would show the previous joint's evidence
    // until the fetch came back, and clearing the selection had nothing to compare.
    let mut evidence_for = use_signal(|| None::<i64>);
    let mut drawing = use_signal(String::new);
    let mut joint = use_signal(String::new);
    let mut request_date = use_signal(today);
    let mut reexam_repair = use_signal(String::new);
    let mut inspection_errors = use_signal(BTreeMap::<String, String>::new);
    let mut method = use_signal(|| InspectionMethod::RT);
    let mut report = use_signal(String::new);
    let mut standard = use_signal(String::new);
    let mut clause = use_signal(String::new);
    let mut verdict = use_signal(|| InspectionResult::Accept);
    let mut result_date = use_signal(today);
    let mut result_date_error = use_signal(|| None::<String>);
    let mut defect_type = use_signal(String::new);
    let mut defect_location = use_signal(String::new);
    let mut defect_length = use_signal(String::new);
    let mut defect_unit = use_signal(String::new);
    let mut defect_errors = use_signal(BTreeMap::<String, String>::new);
    let mut repair_date = use_signal(today);
    let mut repair_method = use_signal(|| InspectionMethod::VT);
    let mut repair_errors = use_signal(BTreeMap::<String, String>::new);
    let mut hold_spool = use_signal(String::new);
    let mut hold_reason = use_signal(String::new);
    let mut repair_id = use_signal(String::new);
    let mut repair_welder = use_signal(String::new);
    let mut repair_wps = use_signal(String::new);
    let mut repair_certificate = use_signal(String::new);
    let mut repair_process = use_signal(String::new);
    let mut repair_position = use_signal(String::new);
    let mut repair_material = use_signal(String::new);
    let mut repair_thickness = use_signal(String::new);
    let mut repair_od = use_signal(String::new);
    let mut repair_backing = use_signal(String::new);
    let mut use_joint_requirements = use_signal(|| true);
    let qualification = use_signal(|| None::<QualificationDto>);
    let mut job_note = use_signal(String::new);
    let mut decision_note = use_signal(String::new);
    let mut job_id = use_signal(String::new);
    let job = use_signal(|| None::<JobApprovalDto>);
    let mut report_format = use_signal(|| "xlsx".to_string());
    let transfer = TransferState {
        busy: use_signal(|| false),
        export_folder: use_signal(crate::files::ExportFolder::default),
    };
    let mut transferring = transfer.busy;
    let export_folder = transfer.export_folder;
    // Bumped after every drained write: the server has changed, so the list on
    // screen is stale. A counter instead of a bool because two writes in a row
    // must each trigger a reload, not coalesce into one.
    let mut reload = use_signal(|| 0u32);

    let api_value = api.read().clone();
    let store_value = store.read().clone();
    let selected_row = inspections
        .read()
        .iter()
        .find(|row| Some(row.id) == selected())
        .cloned();
    let inspection_list = inspections.read().clone();
    let defect_list = defects.read().clone();
    let hold_list = holds.read().clone();
    let summary_value = summary();
    let inspection_form_errors = inspection_errors();
    let repair_form_errors = repair_errors();
    let inspection_shown = inspection_list.len();
    let inspection_page_no = inspection_page();
    let inspection_count = inspection_total();
    let hold_shown = hold_list.len();
    let hold_page_no = hold_page();
    let hold_count = hold_total();
    let project = use_signal(|| project_code.clone());

    // One loader for both the Refresh button and every successful write. The
    // effect watches `reload` and the page number, so user actions, paging and
    // outbox drains share one code path and the list can never silently
    // disagree with the server.
    let loader_api = api_value.clone();
    let loader_store = store_value.clone();
    let loader_project = project();
    use_effect(move || {
        let _tick = reload();
        let page_no = inspection_page();
        let api = loader_api.clone();
        let store = loader_store.clone();
        let project = loader_project.clone();
        let on_error = on_error;
        spawn(async move {
            let base = format!(
                "/api/v1/projects/{}/qc/inspections",
                urlencoding::encode(&project)
            );
            let query = format!("page={page_no}&pageSize={QC_PAGE_SIZE}");
            match fetch_page::<InspectionDto>(&api, store.as_ref(), &base, &query).await {
                Ok((page, cached)) => {
                    inspections_offline.set(cached);
                    inspection_total.set(page.total);
                    inspections.set(page.items);
                    // A page past the end is empty and silently hides the register.
                    // Clamping re-runs this effect once at the last real page
                    // (append-only QC facts never shrink total, so it converges).
                    let last = last_page(page.total);
                    if page_no > last {
                        inspection_page.set(last);
                    }
                }
                // Only a transport failure may show the last page read on this
                // machine. A 403 is the server speaking; covering it with
                // yesterday's rows would hide a withdrawn permission.
                Err(error) if error.is_offline() => {
                    inspections_offline.set(true);
                    on_error.call(format!(
                        "Offline — no cached QC page on this computer. {error}"
                    ));
                }
                Err(error) => {
                    inspections_offline.set(false);
                    on_error.call(error.to_string());
                }
            }
        });
    });

    let loader_api = api_value.clone();
    let loader_store = store_value.clone();
    let loader_project = project();
    use_effect(move || {
        let _tick = reload();
        let page_no = hold_page();
        let api = loader_api.clone();
        let store = loader_store.clone();
        let project = loader_project.clone();
        let on_error = on_error;
        spawn(async move {
            let base = format!(
                "/api/v1/projects/{}/qc/holds",
                urlencoding::encode(&project)
            );
            let query = format!("page={page_no}&pageSize={QC_PAGE_SIZE}");
            match fetch_page::<HoldDto>(&api, store.as_ref(), &base, &query).await {
                Ok((page, cached)) => {
                    holds_offline.set(cached);
                    hold_total.set(page.total);
                    holds.set(page.items);
                    let last = last_page(page.total);
                    if page_no > last {
                        hold_page.set(last);
                    }
                }
                Err(error) if error.is_offline() => {
                    holds_offline.set(true);
                    on_error.call(format!(
                        "Offline — no cached hold page on this computer. {error}"
                    ));
                }
                Err(error) => {
                    holds_offline.set(false);
                    on_error.call(error.to_string());
                }
            }
        });
    });

    // This effect tracks the SELECTED attempt, not a snapshot of it. The old code
    // captured `selected_row` at render time, so it only ever saw the selection
    // that existed when the screen mounted: picking another attempt never
    // reloaded its defects/summary, and clearing the selection left the previous
    // attempt's evidence on screen. Reading `selected` and `inspections` here
    // subscribes to both — choosing a row, paging and every post-write reload
    // re-run the fetch, so the evidence always belongs to the row on screen.
    let effect_project = project();
    let effect_api = api_value.clone();
    use_effect(move || {
        let project = effect_project.clone();
        // `selected()` and `inspections.read()` are read HERE, inside the effect
        // body, so the effect subscribes to both signals. Re-running is what makes
        // choosing another attempt (or a post-write reload) refetch its evidence.
        let selection = selected();
        let row =
            selection.and_then(|id| inspections.read().iter().find(|row| row.id == id).cloned());
        let Some(row) = row else {
            // Nothing selected (or the selected row is not on the current page):
            // clear rather than keep showing another joint's defects and summary.
            if evidence_for.peek().is_some() {
                defects.set(Vec::new());
                summary.set(None);
                evidence_for.set(None);
            }
            return;
        };
        if evidence_for.peek().as_ref() != Some(&row.id) {
            // The previously fetched evidence belongs to a different attempt; drop
            // it now so the panel never shows one joint's defects under another's
            // heading while the new fetch is in flight.
            defects.set(Vec::new());
            summary.set(None);
            evidence_for.set(Some(row.id));
        }
        let api = effect_api.clone();
        let project = project.clone();
        spawn(async move {
            // A slower fetch for a row the user has already left must not write
            // its evidence over the row now selected.
            match api.qc_defects(&project, row.id).await {
                Ok(rows) => {
                    if selected.peek().as_ref() == Some(&row.id) {
                        defects.set(rows);
                    }
                }
                Err(error) => on_error.call(error.to_string()),
            }
            match api
                .joint_qc_summary(&project, &row.weld_map_drawing_no, &row.joint_no)
                .await
            {
                Ok(value) => {
                    if selected.peek().as_ref() == Some(&row.id) {
                        summary.set(Some(value));
                    }
                }
                Err(error) => on_error.call(error.to_string()),
            }
        });
    });

    // The job card must name its own target. Reading the drawing/joint fields of
    // the inspection form is how a prepared job used to pick up a half-typed
    // joint and send Some("") — the selected attempt is the only honest source.
    let job_target = selected_row.clone();
    let job_ready = job_target.as_ref().is_some_and(|target| {
        !target.weld_map_drawing_no.trim().is_empty() && !target.joint_no.trim().is_empty()
    });
    // The joint a defect or repair belongs to is the one on the SELECTED attempt,
    // never the New inspection form's type-ahead fields: a shared key made two
    // joints share one queue slot, so a blocked write on one stopped the other.

    rsx! {
        div { class: "page",
            crate::ui::PageHead {
                title: "QC".to_string(),
                sub: Some(format!("{project_code} · inspections, defects, repairs and holds")),
                button { class: "btn", onclick:move|_| reload += 1, "Refresh" }
                // The endpoint takes xlsx|pdf|docx, but the screen had no control:
                // `report_format` was always the literal "xlsx", so the other two
                // formats existed on the server and nowhere in the app. The button
                // repeats the chosen format, so the dropdown is never a mystery box.
                div { class: "field", style: "width: 110px", title: "Report format",
                    crate::ui::Select {
                        value: report_format(),
                        options: QC_REPORT_FORMATS
                            .iter()
                            .map(|format| (format.to_string(), format.to_uppercase()))
                            .collect(),
                        on_change: move |next: String| report_format.set(next),
                    }
                }
                button { class: "btn primary", disabled: transferring(), onclick:move|_|{
                    if transferring() {
                        return;
                    }
                    transferring.set(true);
                    let path=format!("/api/v1/projects/{}/qc/report?format={}",urlencoding::encode(&project()),urlencoding::encode(&report_format()));
                    crate::files::save_download(
                        api.read().clone(),
                        path,
                        export_folder,
                        transferring,
                        on_notice,
                        on_error,
                    );
                }, if transferring() { "Exporting…" } else { "Download QC report ({report_format().to_uppercase()})" } }
            }

            if inspections_offline() || holds_offline() {
                div { class: "banner", role: "status",
                    span { class: "dot", "aria-hidden": "true" }
                    span { "No server connection: this is the last QC page read on this computer." }
                    span { class: "spacer" }
                    button { class: "btn ghost sm", onclick: move |_| reload += 1, "Try again" }
                }
            }

            if let Some(value)=summary_value.clone() {
                // The summary is the answer to "can this job be signed off", so it
                // is a banner rather than a sentence buried under the title.
                div { class: "banner blocked", role: "status",
                    span { class: "dot", "aria-hidden": "true" }
                    span { "{value.weld_map_drawing_no}/{value.joint_no}" }
                    span {
                        if value.complete { "QC complete" } else { "QC incomplete" }
                    }
                    span { class: "spacer" }
                    span {
                        if value.has_unresolved_reject_or_repair {
                            "Unresolved rejection or repair"
                        } else {
                            "No unresolved rejection or repair"
                        }
                    }
                    if value.methods.iter().any(|method| method.pending) {
                        span { "Awaiting a result" }
                    }
                    span { "Open holds: {value.open_hold_count}" }
                }
            }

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
                            api: api.read().clone(),
                            store: store.read().clone(),
                            project: project(),
                            transfer,
                            on_notice,
                            on_error,
                            reload,
                        }),
                    }
                    div { class: "filters",
                        button { class: "btn", disabled: transferring(), onclick:move|_|{
                            if transferring() {
                                return;
                            }
                            transferring.set(true);
                            let path=format!("/api/v1/projects/{}/qc/inspections:export?template=true",urlencoding::encode(&project()));
                            crate::files::save_download(
                                api.read().clone(),
                                path,
                                export_folder,
                                transferring,
                                on_notice,
                                on_error,
                            );
                        }, if transferring() { "Exporting…" } else { "Download template" } }
                        button { class: "btn", disabled: transferring(), onclick:move|_|{
                            if transferring() {
                                return;
                            }
                            transferring.set(true);
                            let path=format!("/api/v1/projects/{}/qc/inspections:export",urlencoding::encode(&project()));
                            crate::files::save_download(
                                api.read().clone(),
                                path,
                                export_folder,
                                transferring,
                                on_notice,
                                on_error,
                            );
                        }, if transferring() { "Exporting…" } else { "Export register" } }
                    }
                }
            }
            div { class: "card",
                header { h2 { "New inspection" } }
                div { class: "card-body", style: "display:flex;flex-direction:column;gap:8px",
                    div { class: "field", label { "Drawing" }
                        input { class: "inp", value:"{drawing}", oninput:move|e|drawing.set(e.value()) }
                        if let Some(message)=inspection_form_errors.get("weldMapDrawingNo") {
                            p { class: "field-error", "{message}" }
                        }
                    }
                    div { class: "field", label { "Joint" }
                        input { class: "inp", value:"{joint}", oninput:move|e|joint.set(e.value()) }
                        if let Some(message)=inspection_form_errors.get("jointNo") {
                            p { class: "field-error", "{message}" }
                        }
                    }
                    div { class: "field", label { "Request date" }
                        crate::ui::DateField {
                            value: request_date(),
                            on_change: move |next: String| request_date.set(next),
                        }
                        if let Some(message)=inspection_form_errors.get("requestDate") {
                            p { class: "field-error", "{message}" }
                        }
                    }
                    div { class: "field", label { "Method" }
                        crate::ui::Select {
                            value: format!("{:?}", method()),
                            options: InspectionMethod::ALL
                                .iter()
                                .map(|option| (format!("{option:?}"), option.label().to_string()))
                                .collect(),
                            on_change: move |next: String| method.set(parse_method(&next)),
                        }
                    }
                    div { class: "field", label { "Re-exam of repair id (optional)" }
                        input {
                            class: "inp",
                            placeholder: "Repair id",
                            value: "{reexam_repair}",
                            oninput: move |e| reexam_repair.set(e.value()),
                        }
                        if let Some(message)=inspection_form_errors.get("reexamRepairId") {
                            p { class: "field-error", "{message}" }
                        }
                        p { class: "page-sub",
                            "Leave empty for a first attempt. A re-exam must name the repair id, the same joint, "
                            "the method the repair requires, and a request date on or after the repair date."
                        }
                    }
                    button { class: "btn primary", onclick:move|_|{
                        let draft = match draft_inspection(&drawing(),&joint(),&request_date(),&reexam_repair()) {
                            Ok(draft) => {
                                inspection_errors.set(BTreeMap::new());
                                draft
                            }
                            Err(errors) => {
                                inspection_errors.set(errors);
                                return;
                            }
                        };
                        let request=CreateInspectionRequest{
                            weld_map_drawing_no:draft.drawing,joint_no:draft.joint,
                            method:method(),request_date:draft.request_date,
                            request_no:None,inspector:None,coverage_percent:None,
                            reexam_repair_id:draft.reexam_repair_id,notes:None,
                        };
                        enqueue(api.read().clone(),store.read().clone(),PendingQcWrite::inspection(project(),request),on_error,reload);
                    }, "Queue inspection" }
                }
            }
        }

        div { class: "card",
            header { h2 { "Inspection attempts" } }
            div { class: "tbl-wrap",
                table { class: "tbl",
                    thead { tr { th{"Drawing"} th{"Joint"} th{"Method"} th{"Result"} th{"Report"} th{"Repair"} th{""} } }
                    tbody {
                        for row in inspection_list.iter().cloned() {
                            tr { key:"{row.id}",
                                td { class: "mono", "{row.weld_map_drawing_no}" }
                                td { class: "mono", "{row.joint_no}" }
                                td { "{row.method.label()}" }
                                td { crate::ui::Pill { tone: result_tone(row.result).to_string(), label: result_label(row.result).to_string() } }
                                td { class: "mono", {row.report_no.clone().unwrap_or_else(|| "—".into())} }
                                td { class: "mono", {row.repair_id.map(|id| format!("#{id}")).unwrap_or_else(|| "—".into())} }
                                td { class: "r",
                                    button { class: "btn sm", onclick:move|_|{
                                        selected.set(Some(row.id));
                                        drawing.set(row.weld_map_drawing_no.clone());
                                        joint.set(row.joint_no.clone());
                                        // Result and defect drafts belong to one attempt.
                                        // Carrying a report number to another joint can
                                        // collide with its unique report key.
                                        report.set(String::new());
                                        standard.set(String::new());
                                        clause.set(String::new());
                                        verdict.set(InspectionResult::Accept);
                                        result_date.set(today());
                                        result_date_error.set(None);
                                        defect_type.set(String::new());
                                        defect_location.set(String::new());
                                        defect_length.set(String::new());
                                        defect_unit.set(String::new());
                                        defect_errors.set(BTreeMap::new());
                                        // A re-exam usually repeats the method that failed,
                                        // so the row seeds the repair form — the user can
                                        // still choose any method the repair requires.
                                        repair_method.set(row.method);
                                    }, "Select" }
                                }
                            }
                        }
                    }
                }
            }
            div { class: "filters", style:"justify-content:space-between;align-items:center;padding:8px 12px",
                span { class: "page-sub",
                    "Showing {inspection_shown} of {inspection_count} inspections · page {inspection_page_no}"
                    if inspection_count > QC_PAGE_SIZE {
                        " · older attempts are on the next page"
                    }
                }
                div { class: "filters",
                    button { class: "btn sm", disabled: inspection_page_no <= 1, onclick: move |_| inspection_page -= 1, "Previous" }
                    button { class: "btn sm", disabled: inspection_page_no * QC_PAGE_SIZE >= inspection_count, onclick: move |_| inspection_page += 1, "Next" }
                }
            }
        }

        if let Some(row)=selected_row.clone() {
            div { class: "card",
                div { class: "card-body",
                h3 { "Selected attempt #{row.id} — {row.weld_map_drawing_no}/{row.joint_no}" }
                div { class: "filters",
                    span { class: "page-sub", "Current result:" }
                    crate::ui::Pill {
                        tone: result_tone(row.result).to_string(),
                        label: result_label(row.result).to_string(),
                    }
                    // Without a way to clear the selection the evidence panel can
                    // only ever move sideways: the effect's clear branch would be
                    // unreachable, and the card would keep describing a joint after
                    // the user is done with it. Pushed to the far edge so it reads
                    // as an action on the card, not as part of the status.
                    button {
                        class: "btn ghost sm",
                        style: "margin-left: auto",
                        onclick: move |_| {
                            selected.set(None);
                            report.set(String::new());
                            standard.set(String::new());
                            clause.set(String::new());
                            verdict.set(InspectionResult::Accept);
                            result_date.set(today());
                            result_date_error.set(None);
                            defect_type.set(String::new());
                            defect_location.set(String::new());
                            defect_length.set(String::new());
                            defect_unit.set(String::new());
                            defect_errors.set(BTreeMap::new());
                        },
                        "Clear selection"
                    }
                }
                if let Some(id)=row.repair_id {
                    div { class: "filters",
                        span { class: "page-sub", "Repair #{id} was opened from this attempt." }
                        button { class: "btn sm", onclick:{
                            let drawing_value = row.weld_map_drawing_no.clone();
                            let joint_value = row.joint_no.clone();
                            move|_|{
                                reexam_repair.set(id.to_string());
                                drawing.set(drawing_value.clone());
                                joint.set(joint_value.clone());
                            }
                        }, "Use as re-exam repair" }
                    }
                }
                if row.result == InspectionResult::Pending {
                    div { style:"display:grid;grid-template-columns:repeat(3,1fr);gap:8px;",
                        input { class: "inp", placeholder:"Report no",value:"{report}",oninput:move|e|report.set(e.value()) }
                        input { class: "inp", placeholder:"Standard",value:"{standard}",oninput:move|e|standard.set(e.value()) }
                        input { class: "inp", placeholder:"Clause",value:"{clause}",oninput:move|e|clause.set(e.value()) }
                    }
                    div { class: "field", label { "Inspection date" }
                        crate::ui::DateField {
                            value: result_date(),
                            on_change: move |next: String| result_date.set(next),
                        }
                        if let Some(message)=result_date_error() {
                            p { class: "field-error", "{message}" }
                        }
                    }
                    div { class: "field", label { "Verdict" }
                        crate::ui::Select {
                            value: format!("{:?}", verdict()),
                            options: vec![
                                ("Accept".to_string(), "Accept".to_string()),
                                ("Reject".to_string(), "Reject".to_string()),
                                ("Repair".to_string(), "Repair".to_string()),
                                ("Rework".to_string(), "Rework".to_string()),
                            ],
                            on_change: move |next: String| verdict.set(parse_result(&next)),
                        }
                    }
                    button { class: "btn", onclick:move|_|{
                        let Some(date) = parse_date(&result_date()) else {
                            // No today() fallback: the inspection date is evidence,
                            // and a silent "today" would date work that did not
                            // happen when the record claims it did.
                            result_date_error.set(Some("Enter the inspection date as YYYY-MM-DD.".into()));
                            return;
                        };
                        result_date_error.set(None);
                        let request=RecordInspectionResultRequest{
                            inspection_id:row.id,inspection_date:date,report_no:nonempty(&report()),
                            acceptance_standard:nonempty(&standard()),acceptance_clause:nonempty(&clause()),
                            result:verdict(),inspector:None,notes:None,
                        };
                        enqueue(api.read().clone(),store.read().clone(),PendingQcWrite::result(project(),request),on_error,reload);
                    }, "Queue result" }
                } else {
                    div { class: "page-sub", style: "margin-top:12px",
                        "Record a result first: defects attach to an inspection result."
                    }
                }
                if row.result != InspectionResult::Pending {
                    div { style:"margin-top:12px;",
                        h4 { "Defects" }
                        if defect_list.is_empty() {
                            p { class: "page-sub", "No defects recorded for this result." }
                        }
                        for defect in defect_list.iter() {
                            div { key:"{defect.id}",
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
                        if !defect_errors().is_empty() {
                            ul { class: "field-error",
                                for (field, message) in defect_errors().iter() {
                                    li { key: "{field}", "{field}: {message}" }
                                }
                            }
                        }
                        input { class: "inp", placeholder:"Defect type",value:"{defect_type}",oninput:move|e|defect_type.set(e.value()) }
                        input { class: "inp", placeholder:"Location",value:"{defect_location}",oninput:move|e|defect_location.set(e.value()) }
                        input { class: "inp", placeholder:"Length",value:"{defect_length}",oninput:move|e|defect_length.set(e.value()) }
                        input { class: "inp", placeholder:"Unit",value:"{defect_unit}",oninput:move|e|defect_unit.set(e.value()) }
                        button { class: "btn", onclick:{
                            let drawing_value = row.weld_map_drawing_no.clone();
                            let joint_value = row.joint_no.clone();
                            let inspection_id = row.id;
                            move|_|{
                                let draft = match draft_defect(&defect_type(), &defect_location(), &defect_length(), &defect_unit()) {
                                    Ok(draft) => {
                                        defect_errors.set(BTreeMap::new());
                                        draft
                                    }
                                    Err(errors) => {
                                        defect_errors.set(errors);
                                        return;
                                    }
                                };
                                let request=AddDefectRequest{inspection_id,defect_type:draft.defect_type,location:draft.location,size:None,length:draft.length,unit:draft.unit,notes:None};
                                // The resource key follows the SELECTED attempt's joint,
                                // not the New inspection form: two joints must not share
                                // a queue slot, or one blocked write stops the other.
                                let write=PendingQcWrite::defect(project(),drawing_value.clone(),joint_value.clone(),request);
                                enqueue(api.read().clone(),store.read().clone(),write,on_error,reload);
                            }
                        }, "Queue defect" }
                    }
                }
                if matches!(row.result,InspectionResult::Reject|InspectionResult::Repair|InspectionResult::Rework) {
                    div { style:"margin-top:12px;",
                        h4 { "Repair" }
                    div { style:"display:grid;grid-template-columns:repeat(3,1fr);gap:8px;",
                        div { class: "field", label { "Repair date" }
                            crate::ui::DateField {
                                value: repair_date(),
                                on_change: move |next: String| repair_date.set(next),
                            }
                        }
                            div { class: "field", label { "Required re-exam method" }
                                crate::ui::Select {
                                    value: format!("{:?}", repair_method()),
                                    options: InspectionMethod::ALL
                                        .iter()
                                        .map(|option| (format!("{option:?}"), option.label().to_string()))
                                        .collect(),
                                    on_change: move |next: String| repair_method.set(parse_method(&next)),
                                }
                            }
                            input { class: "inp", placeholder:"Welder id",value:"{repair_welder}",oninput:move|e|repair_welder.set(e.value()) }
                            input { class: "inp", placeholder:"WPS revision id",value:"{repair_wps}",oninput:move|e|repair_wps.set(e.value()) }
                            input { class: "inp", placeholder:"Certificate id",value:"{repair_certificate}",oninput:move|e|repair_certificate.set(e.value()) }
                            input { class: "inp", placeholder:"Process",value:"{repair_process}",oninput:move|e|repair_process.set(e.value()) }
                            input { class: "inp", placeholder:"Position",value:"{repair_position}",oninput:move|e|repair_position.set(e.value()) }
                            input { class: "inp", placeholder:"Base material",value:"{repair_material}",oninput:move|e|repair_material.set(e.value()) }
                            input { class: "inp", placeholder:"Thickness",value:"{repair_thickness}",oninput:move|e|repair_thickness.set(e.value()) }
                            input { class: "inp", placeholder:"Outside diameter",value:"{repair_od}",oninput:move|e|repair_od.set(e.value()) }
                            input { class: "inp", placeholder:"Backing",value:"{repair_backing}",oninput:move|e|repair_backing.set(e.value()) }
                        }
                        p { "The certificate/WPS must carry a process, a position, a material, thickness/OD and a valid date. The server refuses a repair without them." }
                        p { class: "page-sub",
                            "The required re-exam method is the method the re-exam request must use. It is not forced "
                            "to the method that failed — pick what the repair actually requires."
                        }
                        input { class: "inp", placeholder:"Repair id (once created)",value:"{repair_id}",oninput:move|e|repair_id.set(e.value()) }
                        label {
                            input { r#type:"checkbox",checked:use_joint_requirements(),onchange:move|e|use_joint_requirements.set(e.checked()) }
                            " Take the requirements from the current weld map (process, material, thickness, OD)"
                        }
                        if !repair_form_errors.is_empty() {
                            ul { class: "field-error",
                                for (field, message) in repair_form_errors.iter() {
                                    li { key:"{field}", "{field}: {message}" }
                                }
                            }
                        }
                        button { class: "btn", onclick:{
                            let drawing_value = row.weld_map_drawing_no.clone();
                            let joint_value = row.joint_no.clone();
                            let inspection_id = row.id;
                            move|_|{
                                let draft = match draft_repair(&repair_date(),&repair_welder(),&repair_wps(),&repair_certificate(),&repair_thickness(),&repair_od()) {
                                    Ok(draft) => {
                                        repair_errors.set(BTreeMap::new());
                                        draft
                                    }
                                    Err(errors) => {
                                        repair_errors.set(errors);
                                        return;
                                    }
                                };
                                let request=CreateRepairRequest{
                                    inspection_id,repair_date:draft.repair_date,required_reexam_method:repair_method(),
                                    welder_id:draft.welder_id,wps_revision_id:draft.wps_revision_id,certificate_id:draft.certificate_id,
                                    process:nonempty(&repair_process()),position:nonempty(&repair_position()),base_material:nonempty(&repair_material()),
                                    thickness:draft.thickness,outside_diameter:draft.outside_diameter,backing:nonempty(&repair_backing()),notes:None,
                                };
                                // The queue key names the joint on the SELECTED attempt, not
                                // the New inspection form's type-ahead fields.
                                let write=PendingQcWrite::repair(project(),drawing_value.clone(),joint_value.clone(),request);
                                enqueue(api.read().clone(),store.read().clone(),write,on_error,reload);
                            }
                        }, "Create repair" }
                        button { class: "btn", onclick:move|_|{
                            let id = match optional_id(&repair_id()) {
                                Ok(Some(id)) => id,
                                Ok(None) => {
                                    repair_errors.set(BTreeMap::from([(
                                        "repairId".to_string(),
                                        "Repair id is required for a qualification check.".to_string(),
                                    )]));
                                    return;
                                }
                                Err(message) => {
                                    repair_errors.set(BTreeMap::from([("repairId".to_string(), message.to_string())]));
                                    return;
                                }
                            };
                            let draft = match draft_repair(&repair_date(),&repair_welder(),&repair_wps(),&repair_certificate(),&repair_thickness(),&repair_od()) {
                                Ok(draft) => {
                                    repair_errors.set(BTreeMap::new());
                                    draft
                                }
                                Err(errors) => {
                                    repair_errors.set(errors);
                                    return;
                                }
                            };
                            let request=CheckQualificationRequest{
                                repair_id:id,action_date:draft.repair_date,
                                process:nonempty(&repair_process()),position:nonempty(&repair_position()),base_material:nonempty(&repair_material()),
                                thickness:draft.thickness,outside_diameter:draft.outside_diameter,backing:nonempty(&repair_backing()),
                                use_joint_requirements:use_joint_requirements(),
                            };
                            check_qualification(api.read().clone(),project(),request,qualification,on_error);
                        }, "Check the welder is qualified" }
                        if let Some(value)=qualification() {
                            p { "Kết luận: {value.decision} · Rule {value.rule_version}" }
                            for reason in value.reasons { p { key:"{reason}","{reason}" } }
                        }
                    }
                }
            }
        }
        }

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
                    value: "{job_note}",
                    oninput: move |e| job_note.set(e.value()),
                }
                if let Some(target)=job_target.clone() {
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
                                on_error.call("Select an inspection attempt before preparing a job.".into());
                                return;
                            };
                            let drawing = target.weld_map_drawing_no.trim();
                            let joint = target.joint_no.trim();
                            if drawing.is_empty() || joint.is_empty() {
                                on_error.call(
                                    "The selected attempt has no joint, so a job cannot name it.".into(),
                                );
                                return;
                            }
                            let request = CreateJobApprovalRequest {
                                target_type: "Joint".into(),
                                spool_code: None,
                                weld_map_drawing_no: Some(drawing.to_string()),
                                joint_no: Some(joint.to_string()),
                                note: nonempty(&job_note()),
                            };
                            enqueue(
                                api.read().clone(),
                                store.read().clone(),
                                PendingQcWrite::job(project(), request),
                                on_error,
                                reload,
                            );
                        },
                        "Prepare the job"
                    }
                    input {
                        class: "inp",
                        style: "max-width: 140px",
                        placeholder: "Job id",
                        value: "{job_id}",
                        oninput: move |e| job_id.set(e.value()),
                    }
                    button {
                        class: "btn",
                        onclick: move |_| {
                            let Ok(id) = job_id().trim().parse::<i64>() else {
                                on_error.call("Job id is required.".into());
                                return;
                            };
                            load_job(api.read().clone(), project(), id, job, on_error);
                        },
                        "View the job"
                    }
                }
                if job().as_ref().is_some_and(|value| value.prepared_by == user_id) {
                    // Maker-checker is a rule, not a suggestion, and the screen says
                    // WHY the button is not there rather than showing it disabled.
                    p { class: "page-sub",
                        "You prepared this job; maker-checker does not allow you to approve it yourself."
                    }
                } else {
                    div { class: "filters",
                        input {
                            class: "inp",
                            placeholder: "Reason for the decision",
                            value: "{decision_note}",
                            oninput: move |e| decision_note.set(e.value()),
                        }
                        button {
                            class: "btn primary",
                            onclick: move |_| {
                                let Ok(id) = job_id().trim().parse::<i64>() else {
                                    on_error.call("Job id is required.".into());
                                    return;
                                };
                                if decision_note().trim().is_empty() {
                                    on_error.call("A decision note is required.".into());
                                    return;
                                }
                                let request = ApproveJobRequest { note: decision_note().trim().into() };
                                enqueue(
                                    api.read().clone(),
                                    store.read().clone(),
                                    PendingQcWrite::approve_job(project(), id, request),
                                    on_error,
                                    reload,
                                );
                            },
                            "Approve the job"
                        }
                    }
                }
                if let Some(value) = job() {
                    div { class: "rows",
                        div { class: "row",
                            div { class: "row-main",
                                // The job number and its state are what identifies
                                // the row; who prepared it is the second line. One
                                // string carrying all three truncates in a half
                                // window and drops the last field first.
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
                                    let Ok(id) = job_id().trim().parse::<i64>() else {
                                        on_error.call("Job id is required.".into());
                                        return;
                                    };
                                    if transferring() {
                                        return;
                                    }
                                    transferring.set(true);
                                    let path = format!(
                                        "/api/v1/projects/{}/qc/jobs/{id}:report?format={}",
                                        urlencoding::encode(&project()),
                                        urlencoding::encode(&report_format()),
                                    );
                                    crate::files::save_download(
                                        api.read().clone(),
                                        path,
                                        export_folder,
                                        transferring,
                                        on_notice,
                                        on_error,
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

        div { class: "card",
            header {
                h2 { "Hold events" }
                span { class: "hint", "A hold stops work on a spool until somebody releases it" }
            }
            div { class: "card-body", style: "display:flex;flex-direction:column;gap:8px",
                div { class: "filters",
                    input {
                        class: "inp",
                        placeholder: "Spool code",
                        value: "{hold_spool}",
                        oninput: move |e| hold_spool.set(e.value()),
                    }
                    input {
                        class: "inp",
                        placeholder: "Reason",
                        value: "{hold_reason}",
                        oninput: move |e| hold_reason.set(e.value()),
                    }
                    button {
                        class: "btn danger",
                        onclick: move |_| {
                            let request = SetHoldRequest {
                                target_type: "Spool".into(),
                                spool_code: nonempty(&hold_spool()),
                                weld_map_drawing_no: None,
                                joint_no: None,
                                reason: hold_reason().trim().into(),
                            };
                            enqueue(
                                api.read().clone(),
                                store.read().clone(),
                                PendingQcWrite::hold(project(), request),
                                on_error,
                                reload,
                            );
                        },
                        "Set spool hold"
                    }
                }
                div { class: "tbl-wrap",
                    table { class: "tbl",
                        thead { tr {
                            th { "Action" }
                            th { "Target" }
                            th { "Reason" }
                            th { "Actor" }
                            th { "" }
                        } }
                        tbody {
                            for hold in hold_list.iter().cloned() {
                                tr { key: "{hold.id}",
                                    td {
                                        crate::ui::Pill {
                                            tone: if hold.action == "Set" { "warn".to_string() } else { "ok".to_string() },
                                            label: hold.action.clone(),
                                        }
                                    }
                                    td { class: "mono",
                                        {hold.spool_code.clone().or_else(|| hold.weld_map_drawing_no.clone()).unwrap_or_else(|| "—".into())}
                                    }
                                    td { {hold.reason.clone()} }
                                    td { {hold.actor_name.clone().unwrap_or_else(|| "—".into())} }
                                    td { class: "r",
                                        if hold.action == "Set" && hold.actor_id != Some(user_id) {
                                            // Maker-checker: the person who raised the hold may
                                            // not release it, so the button is absent rather
                                            // than present-and-refused.
                                            button {
                                                class: "btn sm",
                                                onclick: move |_| {
                                                    let request = ReleaseHoldRequest {
                                                        hold_id: hold.id,
                                                        reason: Some("Released from the desktop".into()),
                                                    };
                                                    enqueue(
                                                        api.read().clone(),
                                                        store.read().clone(),
                                                        PendingQcWrite::release(project(), request),
                                                        on_error,
                                                        reload,
                                                    );
                                                },
                                                "Release"
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                div { class: "filters", style:"justify-content:space-between;align-items:center;padding:8px 12px",
                    span { class: "page-sub",
                        "Showing {hold_shown} of {hold_count} hold events · page {hold_page_no}"
                        if hold_count > QC_PAGE_SIZE {
                            " · older events are on the next page"
                        }
                    }
                    div { class: "filters",
                        button { class: "btn sm", disabled: hold_page_no <= 1, onclick: move |_| hold_page -= 1, "Previous" }
                        button { class: "btn sm", disabled: hold_page_no * QC_PAGE_SIZE >= hold_count, onclick: move |_| hold_page += 1, "Next" }
                    }
                }
            }
        }
        }
    }
}

/// Reads one page of a QC list and keeps it under the SAME key the cache
/// invalidation rules drop (`cache_keys::key_for`). A private key such as
/// `"qc:{project}"` never matches the `/api/v1/projects/{code}/qc` prefix that
/// `drain_outbox` drops, so the screen would keep replaying pre-write rows
/// while offline — a failure that looks like "my edit did not save".
///
/// Returns `(page, served_from_cache)`. Only a transport failure falls back:
/// a 403/422 is the server answering, and yesterday's rows must not cover it.
async fn fetch_page<T>(
    api: &WmsApi,
    store: &SqliteStore,
    base: &str,
    query: &str,
) -> Result<(PagedResult<T>, bool), ApiFailure>
where
    T: serde::de::DeserializeOwned + serde::Serialize,
{
    let key = wms_sync::cache_keys::key_for(base, Some(query));
    let path = format!("{base}?{query}");
    let fetched: Result<PagedResult<T>, ApiFailure> = api.get(&path).await;
    match fetched {
        Ok(page) => {
            if let Ok(body) = serde_json::to_vec(&page) {
                let _ = store
                    .cache_put(wms_sync::CachedResponse {
                        resource_key: key,
                        body,
                        fetched_at: chrono::Utc::now(),
                    })
                    .await;
            }
            Ok((page, false))
        }
        Err(error) if error.is_offline() => match store.cache_get(&key).await {
            Ok(Some(cached)) => match serde_json::from_slice(&cached.body) {
                Ok(page) => Ok((page, true)),
                Err(_) => Err(error),
            },
            _ => Err(error),
        },
        Err(error) => Err(error),
    }
}

/// A defect attaches to a completed result, so type and location are evidence
/// identity fields. Validate them before parking a doomed write in the outbox.
#[derive(Debug, Clone, PartialEq)]
struct DefectDraft {
    defect_type: String,
    location: String,
    length: Option<f64>,
    unit: Option<String>,
}

fn draft_defect(
    defect_type: &str,
    location: &str,
    length: &str,
    unit: &str,
) -> Result<DefectDraft, FieldErrors> {
    let mut errors = FieldErrors::new();
    let defect_type = defect_type.trim();
    if defect_type.is_empty() {
        errors.insert("defectType".into(), "A defect type is required.".into());
    }
    let location = location.trim();
    if location.is_empty() {
        errors.insert("location".into(), "A location is required.".into());
    }
    let length = record_measure(&mut errors, "length", optional_measure("Length", length));
    if !errors.is_empty() {
        return Err(errors);
    }
    Ok(DefectDraft {
        defect_type: defect_type.to_string(),
        location: location.to_string(),
        length,
        unit: nonempty(unit),
    })
}

/// A validated inspection form. Built by `draft_inspection`, never by the rsx
/// handler directly, so the same checks back the tests.
#[derive(Debug, Clone, PartialEq)]
struct InspectionDraft {
    drawing: String,
    joint: String,
    request_date: NaiveDate,
    reexam_repair_id: Option<i64>,
}

fn draft_inspection(
    drawing: &str,
    joint: &str,
    request_date: &str,
    reexam_repair_id: &str,
) -> Result<InspectionDraft, FieldErrors> {
    let mut errors = FieldErrors::new();

    let drawing = drawing.trim();
    if drawing.is_empty() {
        errors.insert(
            "weldMapDrawingNo".into(),
            "A drawing number is required.".into(),
        );
    }
    let joint = joint.trim();
    if joint.is_empty() {
        errors.insert("jointNo".into(), "A joint number is required.".into());
    }
    let request_date = match parse_date(request_date) {
        Some(date) => Some(date),
        None => {
            // No today() fallback. A typo must never become an accepted date in
            // an append-only evidence ledger.
            errors.insert(
                "requestDate".into(),
                "Enter the request date as YYYY-MM-DD.".into(),
            );
            None
        }
    };
    let reexam_repair_id = match optional_id(reexam_repair_id) {
        Ok(value) => value,
        Err(message) => {
            errors.insert("reexamRepairId".into(), message.to_string());
            None
        }
    };

    if !errors.is_empty() {
        return Err(errors);
    }
    let Some(request_date) = request_date else {
        return Err(errors);
    };
    Ok(InspectionDraft {
        drawing: drawing.to_string(),
        joint: joint.to_string(),
        request_date,
        reexam_repair_id,
    })
}

/// A validated repair form. The required re-exam method is NOT derived from the
/// inspected row: the repair decides what the re-exam must be, and the server
/// rejects a re-exam whose method differs.
#[derive(Debug, Clone, PartialEq)]
struct RepairDraft {
    repair_date: NaiveDate,
    welder_id: Option<i64>,
    wps_revision_id: Option<i64>,
    certificate_id: Option<i64>,
    thickness: Option<f64>,
    outside_diameter: Option<f64>,
}

fn draft_repair(
    repair_date: &str,
    welder_id: &str,
    wps_revision_id: &str,
    certificate_id: &str,
    thickness: &str,
    outside_diameter: &str,
) -> Result<RepairDraft, FieldErrors> {
    let mut errors = FieldErrors::new();

    let repair_date = match parse_date(repair_date) {
        Some(date) => Some(date),
        None => {
            errors.insert(
                "repairDate".into(),
                "Enter the repair date as YYYY-MM-DD.".into(),
            );
            None
        }
    };
    let welder_id = record_id(&mut errors, "welderId", optional_id(welder_id));
    let wps_revision_id = record_id(&mut errors, "wpsRevisionId", optional_id(wps_revision_id));
    let certificate_id = record_id(&mut errors, "certificateId", optional_id(certificate_id));
    let thickness = record_measure(
        &mut errors,
        "thickness",
        optional_measure("Thickness", thickness),
    );
    let outside_diameter = record_measure(
        &mut errors,
        "outsideDiameter",
        optional_measure("Outside diameter", outside_diameter),
    );

    if !errors.is_empty() {
        return Err(errors);
    }
    let Some(repair_date) = repair_date else {
        return Err(errors);
    };
    Ok(RepairDraft {
        repair_date,
        welder_id,
        wps_revision_id,
        certificate_id,
        thickness,
        outside_diameter,
    })
}

fn record_id(
    errors: &mut FieldErrors,
    field: &str,
    result: Result<Option<i64>, &'static str>,
) -> Option<i64> {
    match result {
        Ok(value) => value,
        Err(message) => {
            errors.insert(field.to_string(), message.to_string());
            None
        }
    }
}

fn record_measure(
    errors: &mut FieldErrors,
    field: &str,
    result: Result<Option<f64>, String>,
) -> Option<f64> {
    match result {
        Ok(value) => value,
        Err(message) => {
            errors.insert(field.to_string(), message);
            None
        }
    }
}

/// Empty means "not supplied"; anything else must be a positive whole number.
/// A silently dropped id (the old `.parse().ok()`) loses the welder or a repair
/// link without a word.
fn optional_id(value: &str) -> Result<Option<i64>, &'static str> {
    let value = value.trim();
    if value.is_empty() {
        return Ok(None);
    }
    match value.parse::<i64>() {
        Ok(id) if id > 0 => Ok(Some(id)),
        _ => Err("Use a whole number greater than zero."),
    }
}

fn optional_measure(label: &str, value: &str) -> Result<Option<f64>, String> {
    let value = value.trim();
    if value.is_empty() {
        return Ok(None);
    }
    match value.parse::<f64>() {
        Ok(number) if number.is_finite() && number >= 0.0 => Ok(Some(number)),
        _ => Err(format!("{label} must be a number that is zero or greater.")),
    }
}

fn enqueue(
    api: Arc<WmsApi>,
    store: Arc<SqliteStore>,
    write: Result<PendingQcWrite, serde_json::Error>,
    on_error: EventHandler<String>,
    mut reload: Signal<u32>,
) {
    spawn(async move {
        match write {
            Ok(write) => {
                if let Err(error) = store.enqueue(api.stamp_entry(write.to_entry())).await {
                    on_error.call(error.to_string());
                }
                if let Err(error) = api.drain_outbox(store.as_ref()).await {
                    on_error.call(error.to_string());
                }
            }
            Err(error) => on_error.call(error.to_string()),
        }
        // Reload even on failure: a queued-but-unsent write still changed the
        // outbox, and a rejected one left the list as the server sees it.
        reload += 1;
    });
}

struct ImportQcContext {
    api: Arc<WmsApi>,
    store: Arc<SqliteStore>,
    project: String,
    transfer: TransferState,
    on_notice: EventHandler<String>,
    on_error: EventHandler<String>,
    reload: Signal<u32>,
}

fn import_qc(files: Vec<dioxus::html::FileData>, mut context: ImportQcContext) {
    if (context.transfer.busy)() {
        return;
    }
    context.transfer.busy.set(true);
    spawn(async move {
        let Some(file) = files.into_iter().next() else {
            context.transfer.busy.set(false);
            return;
        };
        let path = format!(
            "/api/v1/projects/{}/qc/inspections:import",
            urlencoding::encode(&context.project)
        );
        let imported = match file.read_bytes().await {
            Ok(bytes) => {
                context
                    .api
                    .import_file(context.store.as_ref(), &path, &file.name(), bytes.to_vec())
                    .await
            }
            Err(error) => Err(ApiFailure::Invalid(error.to_string())),
        };
        context.transfer.busy.set(false);
        // An import that worked is a NOTICE: route it through `on_error`
        // and a green "12 rows imported" arrives as a red banner.
        match imported {
            Ok(report) => context.on_notice.call(format!(
                "QC import: {} rows, {} created, {} updated.",
                report.row_count, report.created, report.updated
            )),
            Err(error) => context.on_error.call(error.to_string()),
        }
        context.reload += 1;
    });
}

fn check_qualification(
    api: Arc<WmsApi>,
    project: String,
    request: CheckQualificationRequest,
    mut qualification: Signal<Option<QualificationDto>>,
    on_error: EventHandler<String>,
) {
    spawn(async move {
        match api
            .qc_repair_qualification(&project, request.repair_id, &request)
            .await
        {
            Ok(value) => qualification.set(Some(value)),
            Err(error) => on_error.call(error.to_string()),
        }
    });
}

fn load_job(
    api: Arc<WmsApi>,
    project: String,
    job_id: i64,
    mut job: Signal<Option<JobApprovalDto>>,
    on_error: EventHandler<String>,
) {
    spawn(async move {
        match api.qc_job(&project, job_id).await {
            Ok(value) => job.set(Some(value)),
            Err(error) => on_error.call(error.to_string()),
        }
    });
}

/// The date a new inspection is given. A QC date is evidence written on a form
/// at the site, so it is the calendar date of the clock in front of the person —
/// `Utc::now()` would date work done at 07:00 in UTC+7 as the previous day.
fn today() -> String {
    crate::today::local_today_text()
}

fn parse_date(value: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(value, "%Y-%m-%d").ok()
}

fn parse_method(value: &str) -> InspectionMethod {
    match value {
        "FitUp" => InspectionMethod::FitUp,
        "VT" => InspectionMethod::VT,
        "UT" => InspectionMethod::UT,
        "MT" => InspectionMethod::MT,
        "PT" => InspectionMethod::PT,
        "PMI" => InspectionMethod::PMI,
        "PWHT" => InspectionMethod::PWHT,
        "PAUT" => InspectionMethod::PAUT,
        "MTAG" => InspectionMethod::MTAG,
        _ => InspectionMethod::RT,
    }
}

fn parse_result(value: &str) -> InspectionResult {
    match value {
        "Reject" => InspectionResult::Reject,
        "Repair" => InspectionResult::Repair,
        "Rework" => InspectionResult::Rework,
        _ => InspectionResult::Accept,
    }
}

fn nonempty(value: &str) -> Option<String> {
    let value = value.trim();
    if value.is_empty() {
        None
    } else {
        Some(value.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bad_date_blocks_the_inspection_instead_of_becoming_today() {
        // The old code did parse_date(..).unwrap_or_else(today): a typo was
        // written to an append-only ledger as today's date, which is a fact the
        // record cannot later correct.
        let errors = draft_inspection("WM-1", "J-1", "2026-13-40", "").unwrap_err();
        assert!(errors.contains_key("requestDate"), "{errors:?}");
        assert!(!errors.contains_key("weldMapDrawingNo"), "{errors:?}");
    }

    #[test]
    fn the_request_date_comes_from_the_typed_value() {
        let draft = draft_inspection(" WM-1 ", " J-1 ", "2026-11-03", "").unwrap();
        assert_eq!(draft.drawing, "WM-1");
        assert_eq!(draft.joint, "J-1");
        assert_eq!(
            draft.request_date,
            NaiveDate::from_ymd_opt(2026, 11, 3).unwrap()
        );
        assert_eq!(draft.reexam_repair_id, None);
    }

    #[test]
    fn blank_identity_fields_are_reported_on_their_own_field() {
        let errors = draft_inspection("  ", "", "2026-11-03", "").unwrap_err();
        assert!(errors.contains_key("weldMapDrawingNo"), "{errors:?}");
        assert!(errors.contains_key("jointNo"), "{errors:?}");
    }

    #[test]
    fn a_reexam_id_must_be_a_positive_whole_number() {
        let draft = draft_inspection("WM-1", "J-1", "2026-11-03", "42").unwrap();
        assert_eq!(draft.reexam_repair_id, Some(42));

        for bad in ["abc", "0", "-7", "1.5"] {
            let errors = draft_inspection("WM-1", "J-1", "2026-11-03", bad).unwrap_err();
            assert!(errors.contains_key("reexamRepairId"), "{bad}: {errors:?}");
        }
    }

    #[test]
    fn a_repair_with_an_unparsable_date_is_refused() {
        let errors = draft_repair("not-a-date", "", "", "", "", "").unwrap_err();
        assert!(errors.contains_key("repairDate"), "{errors:?}");
    }

    #[test]
    fn a_repair_with_bad_numbers_names_each_field() {
        let errors = draft_repair("2026-11-03", "x", "0", "-1", "abc", "-2").unwrap_err();
        for field in [
            "welderId",
            "wpsRevisionId",
            "certificateId",
            "thickness",
            "outsideDiameter",
        ] {
            assert!(errors.contains_key(field), "{field}: {errors:?}");
        }
    }

    #[test]
    fn a_valid_repair_keeps_its_optional_ids_and_measures() {
        let draft = draft_repair("2026-11-03", "7", "", "9", "12.5", "").unwrap();
        assert_eq!(draft.welder_id, Some(7));
        assert_eq!(draft.wps_revision_id, None);
        assert_eq!(draft.certificate_id, Some(9));
        assert_eq!(draft.thickness, Some(12.5));
        assert_eq!(draft.outside_diameter, None);
    }

    #[test]
    fn a_defect_requires_identity_fields_before_it_reaches_the_outbox() {
        let errors = draft_defect("  ", "", "12.5", "mm").unwrap_err();
        assert!(errors.contains_key("defectType"), "{errors:?}");
        assert!(errors.contains_key("location"), "{errors:?}");

        let draft = draft_defect(" Porosity ", " Seam A ", "12.5", " mm ").unwrap();
        assert_eq!(draft.defect_type, "Porosity");
        assert_eq!(draft.location, "Seam A");
        assert_eq!(draft.length, Some(12.5));
        assert_eq!(draft.unit.as_deref(), Some("mm"));
    }

    #[test]
    fn a_defect_with_a_bad_length_names_only_that_field() {
        let errors = draft_defect("Porosity", "Seam A", "wide", "").unwrap_err();
        assert!(errors.contains_key("length"), "{errors:?}");
        assert!(!errors.contains_key("defectType"), "{errors:?}");
        assert!(!errors.contains_key("location"), "{errors:?}");
    }

    #[test]
    fn the_qc_cache_key_falls_under_the_prefix_a_qc_write_drops() {
        // This is the guard for the old "qc:{project}" key: it never matched a
        // URL prefix, so drain_outbox could not invalidate it.
        let key = wms_sync::cache_keys::key_for(
            "/api/v1/projects/P-1/qc/inspections",
            Some("page=1&pageSize=200"),
        );
        let dropped = wms_sync::cache_keys::invalidate_for(
            "POST",
            "/api/v1/projects/P-1/qc/inspections/7:result",
            None,
        );
        assert!(
            dropped.iter().any(|prefix| key.starts_with(prefix)),
            "key {key} is not under any prefix in {dropped:?}"
        );
    }

    #[test]
    fn every_qc_read_page_key_is_invalidated_by_a_qc_write() {
        // Paging multiplies the keys. If any page's key escapes the prefix, an
        // offline screen keeps serving pre-write rows for exactly that page.
        let dropped = wms_sync::cache_keys::invalidate_for(
            "POST",
            "/api/v1/projects/P-1/qc/inspections/7:defects",
            None,
        );
        for base in [
            "/api/v1/projects/P-1/qc/inspections",
            "/api/v1/projects/P-1/qc/holds",
        ] {
            for page in 1..=3 {
                let query = format!("page={page}&pageSize={QC_PAGE_SIZE}");
                let key = wms_sync::cache_keys::key_for(base, Some(&query));
                assert!(
                    dropped.iter().any(|prefix| key.starts_with(prefix)),
                    "{key} is not under any prefix in {dropped:?}"
                );
            }
        }
    }

    #[test]
    fn the_last_page_of_a_list_covers_the_remainder() {
        assert_eq!(last_page(0), 1);
        assert_eq!(last_page(1), 1);
        assert_eq!(last_page(QC_PAGE_SIZE), 1);
        assert_eq!(last_page(QC_PAGE_SIZE + 1), 2);
        assert_eq!(last_page(QC_PAGE_SIZE * 2), 2);
        assert_eq!(last_page(QC_PAGE_SIZE * 2 + 1), 3);
    }

    #[test]
    fn a_rejected_and_a_repaired_attempt_do_not_look_the_same() {
        // Both used to be a neutral pill labelled `{:?}`, so a rejection — the one
        // that sends the joint back to the welder — was visually identical to a
        // repair and to a still-pending attempt.
        assert_eq!(result_tone(InspectionResult::Reject), "bad");
        assert_eq!(result_tone(InspectionResult::Repair), "warn");
        assert_ne!(
            result_tone(InspectionResult::Reject),
            result_tone(InspectionResult::Repair)
        );
        assert_ne!(
            result_tone(InspectionResult::Repair),
            result_tone(InspectionResult::Pending)
        );
        assert_eq!(result_tone(InspectionResult::Accept), "ok");
    }

    #[test]
    fn the_result_pill_always_carries_the_word_not_only_the_colour() {
        // Colour may never be the only carrier: every tone must still be named.
        for result in [
            InspectionResult::Pending,
            InspectionResult::Accept,
            InspectionResult::Reject,
            InspectionResult::Repair,
            InspectionResult::Rework,
        ] {
            assert!(!result_label(result).is_empty(), "{result:?} has no label");
        }
        assert_eq!(result_label(InspectionResult::Reject), "Reject");
        assert_eq!(result_label(InspectionResult::Repair), "Repair");
    }

    #[test]
    fn every_offered_report_format_is_one_the_endpoint_accepts() {
        // The dropdown must not offer a word the server reads as "not xlsx, not
        // pdf" and silently falls back to docx.
        for format in QC_REPORT_FORMATS {
            assert!(
                matches!(format, "xlsx" | "pdf" | "docx"),
                "{format} is not a documented format"
            );
        }
        assert_eq!(QC_REPORT_FORMATS[0], "xlsx");
    }
}
