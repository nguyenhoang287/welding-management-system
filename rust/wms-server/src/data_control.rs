//! The QC Data Control read projection.
//!
//! <para>One row per joint, 104 values keyed by `DATA_CONTROL_COLUMNS`. The
//! facts come from `qc_data::load`; this module only decides how each fact
//! appears in the customer's workbook. Status/Error/Modified/NDT Technician
//! are composed from the pure rules in `wms_core::quality`.</para>

use std::collections::BTreeMap;

use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::Deserialize;
use wms_contract::ConflictBody;
use wms_contract::JointStage;
use wms_contract::columns::DATA_CONTROL_COLUMNS;
use wms_contract::data_control::{DataControlPatch, DataControlRowDto};
use wms_core::quality::{DataControlStatus, EditStamp, error_summary, last_edit, ndt_technician};

use crate::auth::CurrentUser;
use crate::db::{PgPool, Row};
use crate::error::{ApiError, ApiResult};
use crate::materials::ProjectRef;
use crate::permission_gate::PermissionMap;
use crate::qc_data::{Inspection, JointFacts, NdtRequest, ReportDoc};

#[derive(Debug, Deserialize)]
pub struct DataControlQuery {
    #[serde(rename = "drawingNo", default)]
    pub drawing_no: Option<String>,
    #[serde(default)]
    pub q: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub page: Option<i32>,
    #[serde(rename = "pageSize", default)]
    pub page_size: Option<i32>,
}

impl DataControlQuery {
    pub fn page(&self) -> usize {
        self.page.unwrap_or(1).max(1) as usize
    }

    pub fn size(&self) -> usize {
        let size = self.page_size.unwrap_or(200);
        if size <= 0 {
            200
        } else {
            size.min(1000) as usize
        }
    }
}

/// All matching rows, unpaginated; the report needs every joint.
pub async fn list(
    pool: &PgPool,
    project: &ProjectRef,
    query: &DataControlQuery,
) -> ApiResult<crate::routes::PagedBody<DataControlRowDto>> {
    let rows = collect(pool, project, query).await?;
    let total = rows.len() as i64;
    let page = query.page();
    let size = query.size();
    let start = (page - 1) * size;
    let items = rows.into_iter().skip(start).take(size).collect();
    Ok(crate::routes::PagedBody::new(
        items,
        total,
        page as i32,
        size as i32,
    ))
}

/// Every matching row, for the XLSX writer. One load, no page loop.
pub async fn report_rows(
    pool: &PgPool,
    project: &ProjectRef,
    query: &DataControlQuery,
) -> ApiResult<Vec<DataControlRowDto>> {
    collect(pool, project, query).await
}

async fn collect(
    pool: &PgPool,
    project: &ProjectRef,
    query: &DataControlQuery,
) -> ApiResult<Vec<DataControlRowDto>> {
    let facts = crate::qc_data::load(pool, project.id).await?;
    let drawing = query
        .drawing_no
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| value.to_ascii_lowercase());
    let search = query
        .q
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| value.to_ascii_lowercase());
    let status_filter = query
        .status
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| value.to_ascii_lowercase());

    let mut rows: Vec<DataControlRowDto> = Vec::new();
    for joint in facts.values() {
        if drawing
            .as_ref()
            .is_some_and(|value| !joint.drawing_no.to_ascii_lowercase().contains(value))
        {
            continue;
        }
        if search.as_ref().is_some_and(|value| {
            !joint.drawing_no.to_ascii_lowercase().contains(value)
                && !joint.joint_no.to_ascii_lowercase().contains(value)
                && !joint
                    .wps_no
                    .as_deref()
                    .is_some_and(|wps| wps.to_ascii_lowercase().contains(value))
        }) {
            continue;
        }
        let row = row(joint);
        if status_filter.as_ref().is_some_and(|value| {
            row.values
                .get("status")
                .is_none_or(|status| status.to_ascii_lowercase() != *value)
        }) {
            continue;
        }
        rows.push(row);
    }
    Ok(rows)
}

/// Build one row. Every catalogue key is present; a blank fact is "".
pub fn row(facts: &JointFacts) -> DataControlRowDto {
    let mut values: BTreeMap<String, String> = DATA_CONTROL_COLUMNS
        .iter()
        .map(|column| (column.key.to_string(), String::new()))
        .collect();

    let fit_up = latest(facts, "FitUp");
    let visual = latest(facts, "VT");
    let required = required_methods(facts);
    let status = completion(facts, &required);
    let issues = data_issues(facts, &required, fit_up, visual);
    let (error_info, error_status) = error_summary(&issues);
    let stamps = edit_stamps(facts);
    let modified = last_edit(&stamps);
    let technicians = technician_names(facts);
    let request = latest_request(facts);
    let defect = facts.defects.iter().max_by_key(|item| item.id);
    let welding_date = welding_completed_date(facts);
    let qc_at = latest_result_at(facts);

    // Identification & contract.
    set_opt(
        &mut values,
        "isSubcontractor",
        facts.is_subcontractor.clone(),
    );
    set_opt(&mut values, "facility", facts.facility_code.clone());
    set(&mut values, "drawingNo", &facts.drawing_no);
    set(&mut values, "jointNo", &facts.joint_no);
    set_opt(&mut values, "weldType", facts.weld_type.clone());
    set_opt(
        &mut values,
        "weldCategory",
        facts
            .structural_category
            .clone()
            .or_else(|| facts.cat.clone()),
    );
    set_opt(
        &mut values,
        "revNo",
        facts
            .wm_rev
            .clone()
            .or_else(|| facts.rev.clone())
            .or_else(|| facts.afc_rev.clone()),
    );
    set_opt(
        &mut values,
        "sheet",
        facts.wm_sheet.clone().or_else(|| facts.afc_sheet.clone()),
    );
    set_opt(&mut values, "location", facts.weld_location.clone());
    set_opt(
        &mut values,
        "drawingLocation",
        facts.drawing_location.clone(),
    );
    set_opt(&mut values, "weldPosition", facts.weld_position.clone());
    set_opt(&mut values, "wpsNo", facts.wps_no.clone());

    // Design percentages & NDT requirements.
    set_opt(&mut values, "lamRate", facts.utlam_percent.clone());
    set_opt(&mut values, "utPercent", facts.ut_percent.clone());
    set_opt(&mut values, "pautPercent", facts.paut_percent.clone());
    set_opt(&mut values, "rtPercent", facts.rt_percent.clone());
    set_opt(&mut values, "mtPercent", facts.mt_percent.clone());
    set_opt(&mut values, "ptPercent", facts.pt_percent.clone());
    set_opt(&mut values, "pwhtPercent", facts.pwht_percent.clone());
    // NDTByLength is not a stored fact yet; leave the cell blank.

    // Geometry & material.
    set_opt(&mut values, "size", facts.size.clone());
    set_opt(&mut values, "length", facts.length_weld.clone());
    set_opt(&mut values, "lengthNdt", facts.length_ndt.clone());
    set_opt(&mut values, "thick", facts.thickness_weld.clone());
    set_opt(
        &mut values,
        "lamThicknessMm",
        facts.lam_thickness_mm.clone(),
    );
    set_opt(
        &mut values,
        "consumableLotNo",
        facts.consumable_lot_no.clone(),
    );
    set(&mut values, "welderId", &welder_names(facts));

    // Defect (latest one; the full list stays in the drawer/history).
    if let Some(defect) = defect {
        set(&mut values, "defectId", &defect.id.to_string());
        set_opt(&mut values, "defectLengthSize", decimal_text(defect.size));
        set_opt(&mut values, "defectLength", decimal_text(defect.length));
        set(&mut values, "defectType", &defect.defect_type);
        set_opt(&mut values, "defectTypeLength", None);
        set(&mut values, "defectLocation", &defect.location);
    }

    // Fit-up.
    fill_document(&mut values, "fitUp", fit_up);
    // Visual.
    fill_document(&mut values, "visual", visual);
    set(
        &mut values,
        "weldingCompletedDate",
        &date_text(welding_date),
    );
    set_opt(
        &mut values,
        "visualInspector",
        visual.and_then(|inspection| inspection.inspector.clone()),
    );

    // Pieces.
    set_opt(&mut values, "pieceNo1", facts.piece_mark_no.clone());
    set_opt(
        &mut values,
        "pieceDescription1",
        facts.piece_description.clone(),
    );
    set_opt(&mut values, "pieceNo2", facts.piece_mark_no02.clone());
    set_opt(
        &mut values,
        "pieceDescription2",
        facts.piece_description_no02.clone(),
    );

    // Traceability / IRN / QC stamp.
    let traceability = report(facts, "Traceability");
    let irn = report(facts, "IRN");
    set_opt(
        &mut values,
        "traceabilityReportNo",
        traceability.map(|document| document.report_no.clone()),
    );
    set_opt(
        &mut values,
        "irnReportNo",
        irn.map(|document| document.report_no.clone()),
    );
    set_opt(
        &mut values,
        "irnReportDate",
        irn.and_then(|document| document.report_date)
            .map(date_value),
    );
    set(&mut values, "qcTime", &time_text(qc_at));
    set(
        &mut values,
        "qcDate",
        &date_text(qc_at.map(|at| at.with_timezone(&chrono::Local).date_naive())),
    );

    // Requirement flags.
    set(&mut values, "lamFlag", flag(facts.utlam_percent.as_ref()));
    set(&mut values, "utFlag", flag(facts.ut_percent.as_ref()));
    set(&mut values, "pautFlag", flag(facts.paut_percent.as_ref()));
    set(&mut values, "rtFlag", flag(facts.rt_percent.as_ref()));
    set(&mut values, "mtFlag", flag(facts.mt_percent.as_ref()));
    set(&mut values, "ptFlag", flag(facts.pt_percent.as_ref()));
    set(
        &mut values,
        "mtagFlag",
        if latest(facts, "MTAG").is_some() {
            "x"
        } else {
            ""
        },
    );
    set(
        &mut values,
        "ndtRequested",
        if request.is_some()
            || facts
                .inspections
                .iter()
                .any(|inspection| inspection.ndt_request_id.is_some())
        {
            "x"
        } else {
            ""
        },
    );
    set_opt(
        &mut values,
        "qcVisualRemark",
        visual.and_then(document_note),
    );

    // NDT request header.
    if let Some(request) = request {
        set(&mut values, "ndtRequestNo", &request.request_no);
        set(
            &mut values,
            "ndtRequestDate",
            &date_value(request.request_date),
        );
        set_opt(&mut values, "ndtRemark", request.notes.clone());
    }

    // NDT results.
    fill_method(&mut values, facts, "UT", "ut");
    set_opt(
        &mut values,
        "utEntryDate",
        latest(facts, "UT")
            .and_then(|inspection| inspection.result_created_at)
            .map(|at| date_value(at.with_timezone(&chrono::Local).date_naive())),
    );
    fill_method(&mut values, facts, "PAUT", "paut");
    fill_method(&mut values, facts, "RT", "rt");
    fill_method(&mut values, facts, "MT", "mt");
    fill_method(&mut values, facts, "PT", "pt");
    fill_method(&mut values, facts, "MTAG", "mtag");

    // Summary / hardness.
    let summary = report(facts, "Summary");
    let hardness = report(facts, "Hardness");
    set_opt(
        &mut values,
        "summaryReportNo",
        summary.map(|document| document.report_no.clone()),
    );
    set_opt(
        &mut values,
        "summaryReportDate",
        summary
            .and_then(|document| document.report_date)
            .map(date_value),
    );
    set_opt(
        &mut values,
        "summaryRemark",
        summary.and_then(|document| document.notes.clone()),
    );
    set_opt(
        &mut values,
        "hardnessReportNo",
        hardness.map(|document| document.report_no.clone()),
    );

    // Lamination report. The request fields are blank until that module exists.
    let lamination = report(facts, "Lamination");
    set_opt(
        &mut values,
        "laminationReportNo",
        lamination.map(|document| document.report_no.clone()),
    );
    set_opt(
        &mut values,
        "laminationReportDate",
        lamination
            .and_then(|document| document.report_date)
            .map(date_value),
    );

    // Admin.
    set_opt(&mut values, "ndtTechnician", technicians);
    set(&mut values, "status", status.label());
    set(&mut values, "errorInfo", &error_info);
    set(&mut values, "errorStatus", &error_status.to_string());
    set_opt(
        &mut values,
        "modifiedDate",
        modified.map(|stamp| datetime_value(stamp.at)),
    );
    set_opt(
        &mut values,
        "modifiedBy",
        modified.and_then(|stamp| stamp.by.clone()),
    );
    set_opt(&mut values, "deck", facts.deck.clone());
    set_opt(&mut values, "subDeck", facts.sub_deck.clone());

    DataControlRowDto {
        weld_map_id: facts.weld_map_id,
        drawing_no: facts.drawing_no.clone(),
        joint_no: facts.joint_no.clone(),
        version: facts.version,
        values,
    }
}

fn set(values: &mut BTreeMap<String, String>, key: &str, value: &str) {
    values.insert(key.to_string(), value.to_string());
}

fn set_opt(values: &mut BTreeMap<String, String>, key: &str, value: Option<String>) {
    values.insert(key.to_string(), value.unwrap_or_default());
}

fn date_value(value: NaiveDate) -> String {
    value.format("%d/%m/%Y").to_string()
}

fn date_text(value: Option<NaiveDate>) -> String {
    value.map(date_value).unwrap_or_default()
}

fn datetime_value(value: DateTime<Utc>) -> String {
    value
        .with_timezone(&chrono::Local)
        .format("%d/%m/%Y %H:%M")
        .to_string()
}

fn time_text(value: Option<DateTime<Utc>>) -> String {
    value
        .map(|at| at.with_timezone(&chrono::Local).format("%H:%M").to_string())
        .unwrap_or_default()
}

fn decimal_text(value: Option<Decimal>) -> Option<String> {
    value.map(|number| number.normalize().to_string())
}

fn result_code(value: Option<&str>) -> String {
    match value {
        Some("Accept") => "ACC".to_string(),
        Some("Reject") => "REJ".to_string(),
        Some("Repair") => "REP".to_string(),
        Some("Rework") => "RWK".to_string(),
        Some("Pending") => "PEND".to_string(),
        _ => String::new(),
    }
}

fn required(value: Option<&String>) -> bool {
    value
        .and_then(|text| text.trim().trim_end_matches('%').parse::<f64>().ok())
        .is_some_and(|percent| percent > 0.0)
}

fn flag(value: Option<&String>) -> &'static str {
    if required(value) { "x" } else { "" }
}

fn latest<'a>(facts: &'a JointFacts, method: &str) -> Option<&'a Inspection> {
    facts
        .inspections
        .iter()
        .filter(|inspection| inspection.method == method)
        .max_by_key(|inspection| inspection.id)
}

fn accepted(inspection: Option<&Inspection>) -> bool {
    inspection.and_then(|inspection| inspection.result.as_deref()) == Some("Accept")
}

fn required_methods(facts: &JointFacts) -> Vec<&'static str> {
    let mut methods = Vec::new();
    if required(facts.utlam_percent.as_ref()) || required(facts.ut_percent.as_ref()) {
        methods.push("UT");
    }
    if required(facts.mt_percent.as_ref()) {
        methods.push("MT");
    }
    if required(facts.rt_percent.as_ref()) {
        methods.push("RT");
    }
    if required(facts.pt_percent.as_ref()) {
        methods.push("PT");
    }
    if required(facts.paut_percent.as_ref()) {
        methods.push("PAUT");
    }
    methods
}

fn completion(facts: &JointFacts, required: &[&str]) -> DataControlStatus {
    let complete = !required.is_empty()
        && required
            .iter()
            .all(|method| accepted(latest(facts, method)))
        && facts.open_holds == 0;
    DataControlStatus::from_complete(complete)
}

fn report<'a>(facts: &'a JointFacts, kind: &str) -> Option<&'a ReportDoc> {
    facts
        .reports
        .iter()
        .filter(|document| document.kind == kind)
        .max_by_key(|document| document.id)
}

fn latest_request(facts: &JointFacts) -> Option<&NdtRequest> {
    facts.ndt_requests.values().max_by_key(|request| request.id)
}

fn latest_result_at(facts: &JointFacts) -> Option<DateTime<Utc>> {
    facts
        .inspections
        .iter()
        .filter_map(|inspection| inspection.result_created_at)
        .max()
}

fn technician_names(facts: &JointFacts) -> Option<String> {
    let names: Vec<Option<String>> = ["UT", "PAUT", "RT", "MT", "PT", "MTAG"]
        .iter()
        .filter_map(|method| latest(facts, method))
        .map(|inspection| inspection.inspector.clone())
        .collect();
    ndt_technician(&names)
}

fn edit_stamps(facts: &JointFacts) -> Vec<EditStamp> {
    let mut stamps = vec![EditStamp {
        at: facts.updated_at,
        by: facts.updated_by_name.clone(),
    }];
    for event in &facts.events {
        stamps.push(EditStamp {
            at: event.created_at,
            by: event.created_by_name.clone(),
        });
    }
    for inspection in &facts.inspections {
        stamps.push(match inspection.result_created_at {
            Some(at) => EditStamp {
                at,
                by: inspection.result_created_by_name.clone(),
            },
            None => EditStamp {
                at: inspection.created_at,
                by: inspection.created_by_name.clone(),
            },
        });
    }
    for defect in &facts.defects {
        stamps.push(EditStamp {
            at: defect.created_at,
            by: defect.created_by_name.clone(),
        });
    }
    for request in facts.ndt_requests.values() {
        stamps.push(EditStamp {
            at: request.created_at,
            by: request.created_by_name.clone(),
        });
    }
    for document in &facts.reports {
        stamps.push(EditStamp {
            at: document.updated_at,
            by: document.updated_by_name.clone(),
        });
    }
    stamps
}

fn welding_completed_date(facts: &JointFacts) -> Option<NaiveDate> {
    facts
        .events
        .iter()
        .filter(|event| event.stage == JointStage::Welding)
        .rev()
        .find_map(|event| event.event_date)
}

fn welder_names(facts: &JointFacts) -> String {
    let mut names: Vec<&str> = Vec::new();
    for event in &facts.events {
        if event.stage != JointStage::Welding {
            continue;
        }
        if let Some(name) = event
            .welder_name
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            && !names.contains(&name)
        {
            names.push(name);
        }
    }
    names.join("/")
}

fn document_note(inspection: &Inspection) -> Option<String> {
    inspection
        .result_notes
        .clone()
        .or_else(|| inspection.request_notes.clone())
}

fn fill_document(
    values: &mut BTreeMap<String, String>,
    prefix: &str,
    inspection: Option<&Inspection>,
) {
    let request_no = format!("{prefix}RequestNo");
    let request_date = format!("{prefix}RequestDate");
    let remark = format!("{prefix}Remark");
    let report_no = format!("{prefix}ReportNo");
    let report_date = format!("{prefix}ReportDate");
    let result = format!("{prefix}Result");
    set_opt(
        values,
        &request_no,
        inspection.and_then(|inspection| inspection.request_no.clone()),
    );
    set_opt(
        values,
        &request_date,
        inspection
            .and_then(|inspection| inspection.request_date)
            .map(date_value),
    );
    set_opt(values, &remark, inspection.and_then(document_note));
    set_opt(
        values,
        &report_no,
        inspection
            .and_then(|inspection| inspection.report_no.clone())
            .or_else(|| inspection.and_then(|inspection| inspection.request_no.clone())),
    );
    set_opt(
        values,
        &report_date,
        inspection
            .and_then(|inspection| inspection.inspection_date)
            .map(date_value),
    );
    set_opt(
        values,
        &result,
        inspection
            .and_then(|inspection| inspection.result.as_deref())
            .map(|result| result_code(Some(result)))
            .filter(|value| !value.is_empty()),
    );
}

fn fill_method(
    values: &mut BTreeMap<String, String>,
    facts: &JointFacts,
    method: &str,
    prefix: &str,
) {
    let inspection = latest(facts, method);
    let report_no = format!("{prefix}ReportNo");
    let result = format!("{prefix}Result");
    let report_date = format!("{prefix}ReportDate");
    set_opt(
        values,
        &report_no,
        inspection.and_then(|inspection| inspection.report_no.clone()),
    );
    set_opt(
        values,
        &result,
        inspection
            .and_then(|inspection| inspection.result.as_deref())
            .map(|result| result_code(Some(result)))
            .filter(|value| !value.is_empty()),
    );
    set_opt(
        values,
        &report_date,
        inspection
            .and_then(|inspection| inspection.inspection_date)
            .map(date_value),
    );
}

fn data_issues(
    facts: &JointFacts,
    required: &[&str],
    fit_up: Option<&Inspection>,
    visual: Option<&Inspection>,
) -> Vec<String> {
    let mut issues: Vec<String> = Vec::new();
    let mut push = |message: String| {
        if !issues.contains(&message) {
            issues.push(message);
        }
    };

    if facts
        .wps_no
        .as_deref()
        .is_none_or(|value| value.trim().is_empty())
    {
        push("Missing WPS".to_string());
    }
    if facts
        .weld_position
        .as_deref()
        .is_none_or(|value| value.trim().is_empty())
    {
        push("Missing weld position".to_string());
    }
    if facts
        .weld_location
        .as_deref()
        .is_none_or(|value| value.trim().is_empty())
    {
        push("Missing location".to_string());
    }

    match fit_up {
        None => push("Missing Fit-up".to_string()),
        Some(inspection) => match inspection.result.as_deref() {
            Some("Accept") => {}
            Some("Pending") | None => push("Fit-up pending".to_string()),
            _ => push("Fit-up rejected".to_string()),
        },
    }
    match visual {
        None => push("Missing Visual".to_string()),
        Some(inspection) => match inspection.result.as_deref() {
            Some("Accept") => {}
            Some("Pending") | None => push("Visual pending".to_string()),
            _ => push("Visual rejected".to_string()),
        },
    }

    let fit_up_date = fit_up.and_then(|inspection| inspection.inspection_date);
    for method in required {
        let inspection = latest(facts, method);
        let Some(inspection) = inspection else {
            push(format!("Missing {method}"));
            continue;
        };
        match inspection.result.as_deref() {
            Some("Accept") => {
                if inspection
                    .report_no
                    .as_deref()
                    .is_none_or(|value| value.trim().is_empty())
                {
                    push(format!("{method} missing report no"));
                }
            }
            Some("Pending") | None => push(format!("{method} pending")),
            _ => push(format!("{method} rejected")),
        }
        if let (Some(date), Some(fit_up_date)) = (inspection.inspection_date, fit_up_date)
            && date < fit_up_date
        {
            push(format!("{method} date before Fit-up"));
        }
    }

    if facts.open_holds > 0 {
        push(format!("Open hold {}", facts.open_holds));
    }
    issues
}

// ---------------------------------------------------------------------------
// Row patch
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FieldKind {
    Text,
    Date,
}

enum Bind {
    Text(Option<String>),
    Date(NaiveDate),
}

type QcChange = (&'static str, FieldKind, Option<String>, String);
type QcChanges = BTreeMap<&'static str, Vec<QcChange>>;

fn weld_column(key: &str) -> Option<&'static str> {
    Some(match key {
        "facility" => "facility_code",
        "weldType" => "weld_type",
        "weldCategory" => "structural_category",
        "revNo" => "wm_rev",
        "sheet" => "wm_sheet",
        "location" => "weld_location",
        "drawingLocation" => "drawing_location",
        "weldPosition" => "weld_position",
        "wpsNo" => "wps_no",
        "lamRate" => "utlam_percent",
        "utPercent" => "ut_percent",
        "pautPercent" => "paut_percent",
        "rtPercent" => "rt_percent",
        "mtPercent" => "mt_percent",
        "ptPercent" => "pt_percent",
        "pwhtPercent" => "pwht_percent",
        "size" => "size",
        "length" => "length_weld",
        "lengthNdt" => "length_ndt",
        "thick" => "thickness_weld",
        "lamThicknessMm" => "lam_thickness_mm",
        "consumableLotNo" => "consumable_lot_no",
        "isSubcontractor" => "is_subcontractor",
        "deck" => "deck",
        "subDeck" => "sub_deck",
        "pieceNo1" => "piece_mark_no",
        "pieceDescription1" => "piece_description",
        "pieceNo2" => "piece_mark_no02",
        "pieceDescription2" => "piece_description_no02",
        _ => return None,
    })
}

fn qc_request_field(key: &str) -> Option<(&'static str, &'static str, FieldKind)> {
    Some(match key {
        "fitUpRequestNo" => ("FitUp", "request_no", FieldKind::Text),
        "fitUpRequestDate" => ("FitUp", "request_date", FieldKind::Date),
        "fitUpRemark" => ("FitUp", "notes", FieldKind::Text),
        "visualRequestNo" => ("VT", "request_no", FieldKind::Text),
        "visualRequestDate" => ("VT", "request_date", FieldKind::Date),
        "visualRemark" => ("VT", "notes", FieldKind::Text),
        _ => return None,
    })
}

fn ndt_request_field(key: &str) -> Option<(&'static str, FieldKind)> {
    Some(match key {
        "ndtRequestNo" => ("request_no", FieldKind::Text),
        "ndtRequestDate" => ("request_date", FieldKind::Date),
        "ndtRemark" => ("notes", FieldKind::Text),
        _ => return None,
    })
}

fn report_field(key: &str) -> Option<(&'static str, &'static str, FieldKind)> {
    Some(match key {
        "traceabilityReportNo" => ("Traceability", "report_no", FieldKind::Text),
        "summaryReportNo" => ("Summary", "report_no", FieldKind::Text),
        "summaryReportDate" => ("Summary", "report_date", FieldKind::Date),
        "summaryRemark" => ("Summary", "notes", FieldKind::Text),
        "irnReportNo" => ("IRN", "report_no", FieldKind::Text),
        "irnReportDate" => ("IRN", "report_date", FieldKind::Date),
        "hardnessReportNo" => ("Hardness", "report_no", FieldKind::Text),
        "laminationReportNo" => ("Lamination", "report_no", FieldKind::Text),
        "laminationReportDate" => ("Lamination", "report_date", FieldKind::Date),
        _ => return None,
    })
}

fn report_key(kind: &str, field: &str) -> &'static str {
    match (kind, field) {
        ("Traceability", _) => "traceabilityReportNo",
        ("Summary", "report_no") => "summaryReportNo",
        ("Summary", "report_date") => "summaryReportDate",
        ("IRN", "report_no") => "irnReportNo",
        ("IRN", "report_date") => "irnReportDate",
        ("Hardness", _) => "hardnessReportNo",
        ("Lamination", "report_no") => "laminationReportNo",
        ("Lamination", _) => "laminationReportDate",
        _ => "values",
    }
}

fn evidence_field(key: &str) -> bool {
    matches!(
        key,
        "fitUpReportNo"
            | "fitUpReportDate"
            | "fitUpResult"
            | "visualReportNo"
            | "visualReportDate"
            | "visualResult"
            | "visualInspector"
            | "weldingCompletedDate"
            | "qcVisualRemark"
            | "utReportNo"
            | "utResult"
            | "utReportDate"
            | "utEntryDate"
            | "pautReportNo"
            | "pautResult"
            | "pautReportDate"
            | "rtReportNo"
            | "rtResult"
            | "rtReportDate"
            | "mtReportNo"
            | "mtResult"
            | "mtReportDate"
            | "ptReportNo"
            | "ptResult"
            | "ptReportDate"
            | "mtagReportNo"
            | "mtagResult"
            | "mtagReportDate"
            | "defectId"
            | "defectLengthSize"
            | "defectLength"
            | "defectType"
            | "defectTypeLength"
            | "defectLocation"
    )
}

fn parse_date(text: &str) -> Option<NaiveDate> {
    let text = text.trim();
    NaiveDate::parse_from_str(text, "%d/%m/%Y")
        .ok()
        .or_else(|| NaiveDate::parse_from_str(text, "%Y-%m-%d").ok())
}

/// Apply a Data Control row patch.
///
/// <para>Mutable registers (weld map, request headers, report documents) are
/// updated in place with a version/audit trail. QC verdict/result cells are
/// append-only and therefore REFUSED here: the grid opens the QC result dialog,
/// which records a new attempt through the normal QC endpoint.</para>
pub async fn update(
    pool: &PgPool,
    project: &ProjectRef,
    user: &CurrentUser,
    map: &PermissionMap,
    patch: &DataControlPatch,
) -> ApiResult<DataControlRowDto> {
    if patch.values.is_empty() {
        return Err(ApiError::invalid("values", "No changed cells."));
    }
    let mut weld: BTreeMap<&'static str, Option<String>> = BTreeMap::new();
    let mut qc: QcChanges = BTreeMap::new();
    let mut ndt: Vec<(&'static str, FieldKind, Option<String>, String)> = Vec::new();
    let mut reports: BTreeMap<&'static str, BTreeMap<&'static str, Option<String>>> =
        BTreeMap::new();

    for (key, value) in &patch.values {
        if let Some(column) = weld_column(key) {
            weld.insert(column, value.clone());
            continue;
        }
        if let Some((method, column, kind)) = qc_request_field(key) {
            qc.entry(method)
                .or_default()
                .push((column, kind, value.clone(), key.clone()));
            continue;
        }
        if let Some((column, kind)) = ndt_request_field(key) {
            ndt.push((column, kind, value.clone(), key.clone()));
            continue;
        }
        if let Some((kind, field, _)) = report_field(key) {
            reports
                .entry(kind)
                .or_default()
                .insert(field, value.clone());
            continue;
        }
        if evidence_field(key) {
            return Err(ApiError::invalid(
                key,
                "Open the QC result dialog to append this evidence; the ledger is append-only.",
            ));
        }
        return Err(ApiError::invalid(
            key,
            "This column is derived; edit its source instead.",
        ));
    }

    let needs_weld = !weld.is_empty();
    let needs_quality = !qc.is_empty() || !ndt.is_empty() || !reports.is_empty();
    if !needs_weld && !needs_quality {
        return Err(ApiError::invalid("values", "No editable cells."));
    }
    if needs_weld {
        crate::permission_gate::ensure(user, map, &project.code, crate::permissions::WELDMAP_EDIT)?;
    }
    if needs_quality {
        crate::permission_gate::ensure(user, map, &project.code, crate::permissions::QUALITY_EDIT)?;
    }

    let weld_row = crate::db::query(
        "SELECT id, version
         FROM weld_map_row
         WHERE project_id = $1 AND weld_map_drawing_no = $2::citext AND joint_no = $3::citext
         ORDER BY id DESC LIMIT 1",
    )
    .bind(project.id)
    .bind(&patch.drawing_no)
    .bind(&patch.joint_no)
    .fetch_optional(pool)
    .await?;
    let Some(weld_row) = weld_row else {
        return Err(ApiError::not_found("Joint not found in the weld map."));
    };
    let weld_map_id: i64 = weld_row.get("id");
    let current_version: i32 = weld_row.get("version");
    if needs_weld && current_version != patch.version {
        return Err(ApiError::conflict(
            "This row was changed by somebody else while you were editing it.",
            ConflictBody {
                resource: "data_control".into(),
                id: weld_map_id,
                expected_version: patch.version,
                current_version,
                changed_by: None,
                changed_at: None,
                changed_fields: weld.keys().map(|key| (*key).to_string()).collect(),
                current: None,
            },
        ));
    }

    let mut tx = pool.begin().await?;
    if needs_weld {
        let updated = update_weld_map(
            &mut tx,
            project.id,
            weld_map_id,
            current_version,
            &weld,
            user,
        )
        .await?;
        if !updated {
            return Err(ApiError::conflict(
                "This row was changed by somebody else while you were editing it.",
                ConflictBody {
                    resource: "data_control".into(),
                    id: weld_map_id,
                    expected_version: patch.version,
                    current_version,
                    changed_by: None,
                    changed_at: None,
                    changed_fields: weld.keys().map(|key| (*key).to_string()).collect(),
                    current: None,
                },
            ));
        }
    }
    update_qc_requests(&mut tx, project.id, &patch.drawing_no, &patch.joint_no, &qc).await?;
    update_ndt_request(
        &mut tx,
        project.id,
        &patch.drawing_no,
        &patch.joint_no,
        &ndt,
    )
    .await?;
    for (kind, fields) in &reports {
        upsert_report(
            &mut tx,
            project.id,
            &patch.drawing_no,
            &patch.joint_no,
            kind,
            fields,
            user,
        )
        .await?;
    }

    let after = serde_json::json!({
        "drawingNo": patch.drawing_no,
        "jointNo": patch.joint_no,
        "values": patch.values,
    });
    let entity_id = format!("{}/{}", patch.drawing_no, patch.joint_no);
    crate::audit::record(
        &mut tx,
        crate::audit::AuditRecord {
            org_id: user.org_id,
            project_id: Some(project.id),
            operation_id: None,
            entity: "data_control",
            entity_id: Some(&entity_id),
            action: "Update",
            before: None,
            after: Some(after.clone()),
            diff: after,
            actor_id: Some(user.id),
        },
    )
    .await?;
    tx.commit().await?;

    let facts = crate::qc_data::load(pool, project.id).await?;
    let joint = facts
        .get(&(patch.drawing_no.clone(), patch.joint_no.clone()))
        .ok_or_else(|| ApiError::not_found("Joint disappeared after the update."))?;
    Ok(row(joint))
}

async fn update_weld_map(
    tx: &mut crate::db::PgConnection,
    project_id: i64,
    id: i64,
    version: i32,
    fields: &BTreeMap<&'static str, Option<String>>,
    user: &CurrentUser,
) -> ApiResult<bool> {
    let mut assignments = Vec::new();
    let mut values: Vec<Option<String>> = Vec::new();
    let mut index = 1;
    for (column, value) in fields {
        assignments.push(format!("{column} = ${index}"));
        values.push(value.clone());
        index += 1;
    }
    assignments.push("version = version + 1".to_string());
    assignments.push("updated_at = now()".to_string());
    assignments.push(format!("updated_by = ${index}"));
    let id_index = index + 1;
    let version_index = index + 2;
    let project_index = index + 3;
    let sql = format!(
        "UPDATE weld_map_row SET {} WHERE id = ${id_index} AND version = ${version_index} AND project_id = ${project_index} RETURNING id",
        assignments.join(", ")
    );
    let mut query = crate::db::query(&sql);
    for value in values {
        query = query.bind(value);
    }
    let updated = query
        .bind(user.id)
        .bind(id)
        .bind(version)
        .bind(project_id)
        .fetch_optional(&mut *tx)
        .await?;
    Ok(updated.is_some())
}

async fn update_qc_requests(
    tx: &mut crate::db::PgConnection,
    project_id: i64,
    drawing: &str,
    joint: &str,
    fields: &QcChanges,
) -> ApiResult<()> {
    for (method, changes) in fields {
        let id: Option<i64> = crate::db::query(
            "SELECT id FROM qc_inspection
             WHERE project_id = $1 AND weld_map_drawing_no = $2::citext AND joint_no = $3::citext
               AND method = $4
             ORDER BY id DESC LIMIT 1",
        )
        .bind(project_id)
        .bind(drawing)
        .bind(joint)
        .bind(*method)
        .fetch_optional(&mut *tx)
        .await?
        .map(|row| row.get("id"));
        let Some(id) = id else {
            return Err(ApiError::invalid(
                "values",
                format!("No {method} inspection to edit on this joint."),
            ));
        };

        let mut sql = String::from("UPDATE qc_inspection SET ");
        let mut binds: Vec<Bind> = Vec::new();
        for (column, kind, value, key) in changes {
            if !binds.is_empty() {
                sql.push_str(", ");
            }
            sql.push_str(&format!("{column} = ${}", binds.len() + 1));
            match kind {
                FieldKind::Text => binds.push(Bind::Text(value.clone())),
                FieldKind::Date => {
                    let text = value.as_deref().unwrap_or_default();
                    let date = parse_date(text)
                        .ok_or_else(|| ApiError::invalid(key, "Use a valid date (dd/MM/yyyy)."))?;
                    binds.push(Bind::Date(date));
                }
            }
        }
        sql.push_str(&format!(" WHERE id = ${}", binds.len() + 1));
        let mut query = crate::db::query(&sql);
        for bind in binds {
            query = match bind {
                Bind::Text(value) => query.bind(value),
                Bind::Date(value) => query.bind(value),
            };
        }
        query.bind(id).execute(&mut *tx).await?;
    }
    Ok(())
}

async fn update_ndt_request(
    tx: &mut crate::db::PgConnection,
    project_id: i64,
    drawing: &str,
    joint: &str,
    fields: &[(&'static str, FieldKind, Option<String>, String)],
) -> ApiResult<()> {
    if fields.is_empty() {
        return Ok(());
    }
    let id: Option<i64> = crate::db::query(
        "SELECT q.id
         FROM qc_ndt_request q
         JOIN qc_inspection i ON i.ndt_request_id = q.id
         WHERE i.project_id = $1 AND i.weld_map_drawing_no = $2::citext
           AND i.joint_no = $3::citext
         ORDER BY q.id DESC LIMIT 1",
    )
    .bind(project_id)
    .bind(drawing)
    .bind(joint)
    .fetch_optional(&mut *tx)
    .await?
    .map(|row| row.get("id"));
    let Some(id) = id else {
        return Err(ApiError::invalid(
            "values",
            "No NDT request exists on this joint to edit.",
        ));
    };

    let mut sql = String::from("UPDATE qc_ndt_request SET ");
    let mut binds: Vec<Bind> = Vec::new();
    for (column, kind, value, key) in fields {
        if !binds.is_empty() {
            sql.push_str(", ");
        }
        sql.push_str(&format!("{column} = ${}", binds.len() + 1));
        match kind {
            FieldKind::Text => {
                if *column == "request_no"
                    && value.as_deref().is_none_or(|text| text.trim().is_empty())
                {
                    return Err(ApiError::invalid(key, "Request number is required."));
                }
                binds.push(Bind::Text(value.clone()));
            }
            FieldKind::Date => {
                let text = value.as_deref().unwrap_or_default();
                let date = parse_date(text)
                    .ok_or_else(|| ApiError::invalid(key, "Use a valid date (dd/MM/yyyy)."))?;
                binds.push(Bind::Date(date));
            }
        }
    }
    sql.push_str(&format!(" WHERE id = ${}", binds.len() + 1));
    let mut query = crate::db::query(&sql);
    for bind in binds {
        query = match bind {
            Bind::Text(value) => query.bind(value),
            Bind::Date(value) => query.bind(value),
        };
    }
    query.bind(id).execute(&mut *tx).await?;
    Ok(())
}

async fn upsert_report(
    tx: &mut crate::db::PgConnection,
    project_id: i64,
    drawing: &str,
    joint: &str,
    kind: &str,
    fields: &BTreeMap<&'static str, Option<String>>,
    user: &CurrentUser,
) -> ApiResult<()> {
    crate::db::query(
        "DELETE FROM report_document_joint l
         USING report_document d
         WHERE l.report_id = d.id AND l.project_id = $1
           AND l.weld_map_drawing_no = $2::citext AND l.joint_no = $3::citext
           AND d.kind = $4",
    )
    .bind(project_id)
    .bind(drawing)
    .bind(joint)
    .bind(kind)
    .execute(&mut *tx)
    .await?;

    let report_no = fields
        .get("report_no")
        .cloned()
        .flatten()
        .filter(|text| !text.trim().is_empty());
    let Some(report_no) = report_no else {
        return Ok(());
    };
    let report_date = match fields.get("report_date") {
        None | Some(None) => None,
        Some(Some(text)) if text.trim().is_empty() => None,
        Some(Some(text)) => Some(parse_date(text).ok_or_else(|| {
            ApiError::invalid(report_key(kind, "report_date"), "Use dd/MM/yyyy.")
        })?),
    };
    let notes = fields.get("notes").cloned().flatten();
    let id: i64 = crate::db::query(
        "INSERT INTO report_document
             (project_id, kind, report_no, report_date, notes, created_by, updated_by)
         VALUES ($1, $2, $3, $4, $5, $6, $6)
         ON CONFLICT (project_id, kind, report_no)
         DO UPDATE SET report_date = COALESCE(EXCLUDED.report_date, report_document.report_date),
                       notes = COALESCE(EXCLUDED.notes, report_document.notes),
                       updated_at = now(), updated_by = EXCLUDED.updated_by,
                       version = report_document.version + 1
         RETURNING id",
    )
    .bind(project_id)
    .bind(kind)
    .bind(&report_no)
    .bind(report_date)
    .bind(notes)
    .bind(user.id)
    .fetch_one(&mut *tx)
    .await?
    .get("id");
    crate::db::query(
        "INSERT INTO report_document_joint
             (project_id, report_id, weld_map_drawing_no, joint_no, created_by)
         VALUES ($1, $2, $3::citext, $4::citext, $5)
         ON CONFLICT (report_id, weld_map_drawing_no, joint_no) DO NOTHING",
    )
    .bind(project_id)
    .bind(id)
    .bind(drawing)
    .bind(joint)
    .bind(user.id)
    .execute(&mut *tx)
    .await?;
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn result_codes_use_the_workbook_vocabulary() {
        assert_eq!(result_code(Some("Accept")), "ACC");
        assert_eq!(result_code(Some("Reject")), "REJ");
        assert_eq!(result_code(Some("Repair")), "REP");
        assert_eq!(result_code(Some("Rework")), "RWK");
        assert_eq!(result_code(Some("Pending")), "PEND");
        assert_eq!(result_code(None), "");
    }

    #[test]
    fn dates_use_dd_mm_yyyy() {
        let date = NaiveDate::from_ymd_opt(2026, 12, 2).expect("calendar date");
        assert_eq!(date_value(date), "02/12/2026");
    }

    #[test]
    fn a_blank_or_zero_percentage_is_not_required() {
        assert!(!required(None));
        assert!(!required(Some(&String::new())));
        assert!(!required(Some(&"0".to_string())));
        assert!(!required(Some(&"0%".to_string())));
        assert!(required(Some(&"1".to_string())));
        assert!(required(Some(&"100%".to_string())));
    }

    #[test]
    fn defect_measurements_drop_trailing_zeroes() {
        assert_eq!(
            decimal_text(Some(Decimal::new(37000, 3))),
            Some("37".to_string())
        );
    }

    #[test]
    fn the_patch_accepts_mutable_registers_and_refuses_evidence() {
        assert_eq!(weld_column("weldPosition"), Some("weld_position"));
        assert_eq!(weld_column("status"), None);
        assert_eq!(
            qc_request_field("fitUpRequestNo"),
            Some(("FitUp", "request_no", FieldKind::Text))
        );
        assert_eq!(
            ndt_request_field("ndtRequestDate"),
            Some(("request_date", FieldKind::Date))
        );
        assert_eq!(
            report_field("summaryReportNo"),
            Some(("Summary", "report_no", FieldKind::Text))
        );
        assert!(evidence_field("utResult"));
        assert!(evidence_field("defectType"));
        assert!(!evidence_field("weldPosition"));
        assert_eq!(report_key("Summary", "report_date"), "summaryReportDate");
    }
}
