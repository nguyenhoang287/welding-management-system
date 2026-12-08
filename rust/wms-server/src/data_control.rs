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
use wms_core::quality::{
    CompletionInput, EditStamp, MethodVerdict, completion_and_issues, error_summary, last_edit,
    ndt_technician, required_methods as core_required_methods,
};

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
    #[serde(default)]
    pub template: Option<bool>,
    #[serde(rename = "dryRun", default)]
    pub dry_run: Option<bool>,
}

impl DataControlQuery {
    pub fn page(&self) -> usize {
        self.page.unwrap_or(1).max(1) as usize
    }

    pub fn size(&self) -> usize {
        let size = self.page_size.unwrap_or(200);
        // 0 means "no limit", the escape every other list in this server
        // documents; a negative size is a typo and keeps the default.
        if size < 0 {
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
    let items = if size == 0 {
        rows
    } else {
        let start = (page - 1) * size;
        rows.into_iter().skip(start).take(size).collect()
    };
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
        let row = row(joint, project.timezone);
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
pub fn row(facts: &JointFacts, tz: chrono_tz::Tz) -> DataControlRowDto {
    let mut values: BTreeMap<String, String> = DATA_CONTROL_COLUMNS
        .iter()
        .map(|column| (column.key.to_string(), String::new()))
        .collect();

    let fit_up = latest(facts, "FitUp");
    let visual = latest(facts, "VT");
    let required = core_required_methods(&facts.requirements);
    let verdict = |inspection: Option<&crate::qc_data::Inspection>| {
        inspection.map(|item| MethodVerdict {
            method: item.method.clone(),
            accepted: item.result.as_deref() == Some("Accept"),
            pending: item
                .result
                .as_deref()
                .is_none_or(|value| value == "Pending"),
            has_report: item
                .report_no
                .as_deref()
                .is_some_and(|value| !value.trim().is_empty()),
            date: item.inspection_date,
        })
    };
    let verdicts: Vec<MethodVerdict> = ["UT", "PAUT", "RT", "MT", "PT", "MTAG", "PWHT", "LAM"]
        .iter()
        .filter_map(|method| verdict(latest(facts, method)))
        .collect();
    // LAM is a UT lamination check: an accepted UT proves the examination, but
    // the customer's Lamination report document is the deliverable. Both are
    // required when the numeric LAM percentage is above zero; the shared rule
    // keeps the QC summary and the approval snapshot agreeing with this grid.
    let lamination_required = flag(requirement(facts, "LAM")) == "x";
    let lamination_report_present = facts
        .reports
        .iter()
        .any(|document| document.kind == "Lamination" && !document.report_no.trim().is_empty());
    let input = CompletionInput {
        required: required.clone(),
        verdicts,
        fit_up: verdict(fit_up),
        visual: verdict(visual),
        open_holds: facts.open_holds,
        missing_wps: facts
            .wps_no
            .as_deref()
            .is_none_or(|value| value.trim().is_empty()),
        wps_unlinked: facts.wps_needs_review,
        missing_position: facts
            .weld_position
            .as_deref()
            .is_none_or(|value| value.trim().is_empty()),
        missing_location: facts
            .weld_location
            .as_deref()
            .is_none_or(|value| value.trim().is_empty()),
        open_repair: facts.open_repair,
        lamination_report_missing: lamination_required && !lamination_report_present,
    };
    let (status, issues) = completion_and_issues(&input);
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
    set_opt(&mut values, "ndtByLength", facts.length_ndt.clone());
    // NDTByLength is the recorded NDT length; Lamination request/result cells
    // stay blank until that module exists (documented in the plan).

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
        set_opt(&mut values, "defectTypeLength", decimal_text(defect.length));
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
    set(&mut values, "qcTime", &time_text(qc_at, tz));
    set(
        &mut values,
        "qcDate",
        &date_text(qc_at.map(|at| at.with_timezone(&tz).date_naive())),
    );

    // Requirement flags.
    set(&mut values, "lamFlag", flag(requirement(facts, "LAM")));
    set(&mut values, "utFlag", flag(requirement(facts, "UT")));
    set(&mut values, "pautFlag", flag(requirement(facts, "PAUT")));
    set(&mut values, "rtFlag", flag(requirement(facts, "RT")));
    set(&mut values, "mtFlag", flag(requirement(facts, "MT")));
    set(&mut values, "ptFlag", flag(requirement(facts, "PT")));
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
            .map(|at| date_value(at.with_timezone(&tz).date_naive())),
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
        modified.map(|stamp| datetime_value(stamp.at, tz)),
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

fn datetime_value(value: DateTime<Utc>, tz: chrono_tz::Tz) -> String {
    // The project's timezone decides the displayed wall clock; storage is UTC.
    value
        .with_timezone(&tz)
        .format("%d/%m/%Y %H:%M")
        .to_string()
}

fn time_text(value: Option<DateTime<Utc>>, tz: chrono_tz::Tz) -> String {
    value
        .map(|at| at.with_timezone(&tz).format("%H:%M").to_string())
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

/// A method is required only when its normalised numeric requirement is > 0.
fn requirement<'a>(
    facts: &'a crate::qc_data::JointFacts,
    method: &str,
) -> Option<&'a wms_core::quality::NdtRequirement> {
    facts.requirements.iter().find(|item| item.method == method)
}

fn flag(requirement: Option<&wms_core::quality::NdtRequirement>) -> &'static str {
    if requirement.is_some_and(|item| {
        !item.needs_review
            && item
                .percent
                .is_some_and(|percent| percent > rust_decimal::Decimal::ZERO)
    }) {
        "x"
    } else {
        ""
    }
}

fn latest<'a>(
    facts: &'a crate::qc_data::JointFacts,
    method: &str,
) -> Option<&'a crate::qc_data::Inspection> {
    facts
        .inspections
        .iter()
        .filter(|inspection| inspection.method == method)
        .max_by_key(|inspection| inspection.id)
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
        inspection.and_then(|inspection| inspection.report_no.clone()),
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
// ---------------------------------------------------------------------------
// Row patch
// ---------------------------------------------------------------------------

pub(crate) fn weld_column(key: &str) -> Option<&'static str> {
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

/// Cells that used to be writable through this endpoint but are not any more.
///
/// <para>QC request headers are append-only evidence (the database trigger rejects
/// any UPDATE), and an NDT request header is shared by every joint of that request —
/// editing it from one grid row silently changed all the other rows. Both are now
/// edited from their own screens, never from the per-joint grid.</para>
fn frozen_field(key: &str) -> bool {
    matches!(
        key,
        "fitUpRequestNo"
            | "fitUpRequestDate"
            | "fitUpRemark"
            | "visualRequestNo"
            | "visualRequestDate"
            | "visualRemark"
            | "ndtRequestNo"
            | "ndtRequestDate"
            | "ndtRemark"
    )
}

fn report_field(key: &str) -> Option<(&'static str, &'static str)> {
    Some(match key {
        "traceabilityReportNo" => ("Traceability", "report_no"),
        "summaryReportNo" => ("Summary", "report_no"),
        "summaryReportDate" => ("Summary", "report_date"),
        "summaryRemark" => ("Summary", "notes"),
        "irnReportNo" => ("IRN", "report_no"),
        "irnReportDate" => ("IRN", "report_date"),
        "hardnessReportNo" => ("Hardness", "report_no"),
        "laminationReportNo" => ("Lamination", "report_no"),
        "laminationReportDate" => ("Lamination", "report_date"),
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

pub(crate) fn parse_date(text: &str) -> Option<NaiveDate> {
    let text = text.trim();
    NaiveDate::parse_from_str(text, "%d/%m/%Y")
        .ok()
        .or_else(|| NaiveDate::parse_from_str(text, "%Y-%m-%d").ok())
}

/// Apply a Data Control row patch.
///
/// <para>Only weld-map metadata and report-document numbers/dates/remarks are
/// updated in place, with a version/audit trail. QC request headers are frozen,
/// NDT request headers are edited from the Request NDT screen, and QC
/// verdict/result cells are append-only: the grid opens the QC dialog, which
/// records evidence through the normal QC endpoint.</para>
pub async fn update(
    pool: &PgPool,
    project: &ProjectRef,
    user: &CurrentUser,
    map: &PermissionMap,
    patch: &DataControlPatch,
) -> ApiResult<DataControlRowDto> {
    let mut tx = pool.begin().await?;
    apply(&mut tx, project, user, map, patch).await?;
    tx.commit().await?;
    // The handler reloads the read model for its response; drop the cache
    // BEFORE that load, because the request middleware only invalidates after
    // the response has been produced.
    crate::qc_data::invalidate_all();

    let facts = crate::qc_data::load(pool, project.id).await?;
    let joint = facts
        .get(&(patch.drawing_no.clone(), patch.joint_no.clone()))
        .ok_or_else(|| ApiError::not_found("Joint disappeared after the update."))?;
    Ok(row(joint, project.timezone))
}

/// Apply many row patches in ONE transaction and rebuild the read model ONCE.
/// This is the path the desktop paste uses; a 200-row paste must not trigger
/// 200 full-project loads.
pub async fn update_batch(
    pool: &PgPool,
    project: &ProjectRef,
    user: &CurrentUser,
    map: &PermissionMap,
    patches: &[DataControlPatch],
) -> ApiResult<Vec<DataControlRowDto>> {
    if patches.is_empty() {
        return Err(ApiError::invalid("rows", "No rows to update."));
    }
    let mut tx = pool.begin().await?;
    for patch in patches {
        apply(&mut tx, project, user, map, patch).await?;
    }
    tx.commit().await?;
    crate::qc_data::invalidate_all();

    let facts = crate::qc_data::load(pool, project.id).await?;
    patches
        .iter()
        .map(|patch| {
            facts
                .get(&(patch.drawing_no.clone(), patch.joint_no.clone()))
                .map(|joint| row(joint, project.timezone))
                .ok_or_else(|| ApiError::not_found("Joint disappeared after the update."))
        })
        .collect()
}

async fn apply(
    tx: &mut crate::db::PgConnection,
    project: &ProjectRef,
    user: &CurrentUser,
    map: &PermissionMap,
    patch: &DataControlPatch,
) -> ApiResult<()> {
    if patch.values.is_empty() {
        return Err(ApiError::invalid("values", "No changed cells."));
    }
    let mut weld: BTreeMap<String, Option<String>> = BTreeMap::new();
    let mut reports: BTreeMap<String, BTreeMap<String, Option<String>>> = BTreeMap::new();

    for (key, value) in &patch.values {
        if let Some(column) = weld_column(key) {
            weld.insert(column.to_string(), value.clone());
            continue;
        }
        if frozen_field(key) {
            return Err(ApiError::invalid(
                key,
                "This cell is read-only. Edit it from the QC request or the NDT request screen.",
            ));
        }
        if let Some((kind, field)) = report_field(key) {
            reports
                .entry(kind.to_string())
                .or_default()
                .insert(field.to_string(), value.clone());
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
    let needs_quality = !reports.is_empty();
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
    .fetch_optional(&mut *tx)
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
                changed_fields: weld.keys().cloned().collect(),
                current: None,
            },
        ));
    }

    let before_doc: Option<serde_json::Value> = if needs_weld {
        crate::db::query("SELECT to_jsonb(m) AS doc FROM weld_map_row m WHERE id = $1")
            .bind(weld_map_id)
            .fetch_optional(&mut *tx)
            .await?
            .map(|row| row.get::<serde_json::Value, _>("doc"))
    } else {
        None
    };
    if needs_weld {
        let updated =
            update_weld_map(tx, project.id, weld_map_id, current_version, &weld, user).await?;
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
                    changed_fields: weld.keys().cloned().collect(),
                    current: None,
                },
            ));
        }
    }
    for (kind, fields) in &reports {
        upsert_report(
            tx,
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
    // One operation id ties the before/after document to the replay-safe batch
    // the desktop sent, so two audit rows from one paste can be grouped.
    let operation_id = crate::materials::new_operation_id();
    crate::audit::record(
        tx,
        crate::audit::AuditRecord {
            org_id: user.org_id,
            project_id: Some(project.id),
            operation_id: Some(&operation_id),
            entity: "data_control",
            entity_id: Some(&entity_id),
            action: "Update",
            before: before_doc.clone(),
            after: Some(after.clone()),
            diff: serde_json::json!({ "before": before_doc, "after": after }),
            actor_id: Some(user.id),
        },
    )
    .await?;
    Ok(())
}
async fn update_weld_map(
    tx: &mut crate::db::PgConnection,
    project_id: i64,
    id: i64,
    version: i32,
    fields: &BTreeMap<String, Option<String>>,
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

pub(crate) async fn upsert_report(
    tx: &mut crate::db::PgConnection,
    project_id: i64,
    drawing: &str,
    joint: &str,
    kind: &str,
    fields: &BTreeMap<String, Option<String>>,
    user: &CurrentUser,
) -> ApiResult<()> {
    // Read the current link BEFORE touching it. A patch carrying only a date or a
    // remark must not silently drop the report document this joint is linked to.
    let current = crate::db::query(
        "SELECT d.id, d.report_no, d.report_date, d.notes
         FROM report_document_joint l
         JOIN report_document d ON d.id = l.report_id
         WHERE l.project_id = $1 AND l.weld_map_drawing_no = $2::citext
           AND l.joint_no = $3::citext AND d.kind = $4
         ORDER BY d.id DESC LIMIT 1",
    )
    .bind(project_id)
    .bind(drawing)
    .bind(joint)
    .bind(kind)
    .fetch_optional(&mut *tx)
    .await?;

    let carried_no = fields.get("report_no");
    let report_no = match carried_no {
        Some(Some(text)) if !text.trim().is_empty() => Some(text.trim().to_string()),
        Some(_) => None, // an explicit blank clears the cell
        None => current
            .as_ref()
            .map(|row| row.get::<String, _>("report_no")),
    };
    let Some(report_no) = report_no else {
        if carried_no.is_some() {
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
        }
        return Ok(());
    };

    let report_date = match fields.get("report_date") {
        None => current
            .as_ref()
            .and_then(|row| row.get::<Option<NaiveDate>, _>("report_date")),
        Some(Some(text)) if text.trim().is_empty() => None,
        Some(Some(text)) => Some(parse_date(text).ok_or_else(|| {
            ApiError::invalid(report_key(kind, "report_date"), "Use dd/MM/yyyy.")
        })?),
        Some(None) => None,
    };
    let notes = match fields.get("notes") {
        None => current
            .as_ref()
            .and_then(|row| row.get::<Option<String>, _>("notes")),
        Some(value) => value.clone(),
    };

    let id: i64 = crate::db::query(
        "INSERT INTO report_document
             (project_id, kind, report_no, report_date, notes, created_by, updated_by)
         VALUES ($1, $2, $3, $4, $5, $6, $6)
         ON CONFLICT (project_id, kind, report_no)
         DO UPDATE SET report_date = EXCLUDED.report_date,
                       notes = EXCLUDED.notes,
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
    .await
    .map_err(|error| crate::qc::map_qc_write_error_shared(error, Some(&report_no)))?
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

    // Only now remove the superseded links: the joint always keeps at least one.
    crate::db::query(
        "DELETE FROM report_document_joint l
         USING report_document d
         WHERE l.report_id = d.id AND l.project_id = $1
           AND l.weld_map_drawing_no = $2::citext AND l.joint_no = $3::citext
           AND d.kind = $4 AND l.report_id <> $5",
    )
    .bind(project_id)
    .bind(drawing)
    .bind(joint)
    .bind(kind)
    .bind(id)
    .execute(&mut *tx)
    .await?;
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_zero_page_size_asks_for_every_row() {
        // 0 is the "no limit" escape the desktop sends for "All rows"; a
        // negative size is a typo and keeps the default.
        let all: DataControlQuery =
            serde_json::from_value(serde_json::json!({ "pageSize": 0 })).unwrap();
        assert_eq!(all.size(), 0);
        let default: DataControlQuery = serde_json::from_value(serde_json::json!({})).unwrap();
        assert_eq!(default.size(), 200);
        let typo: DataControlQuery =
            serde_json::from_value(serde_json::json!({ "pageSize": -5 })).unwrap();
        assert_eq!(typo.size(), 200);
    }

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
    fn the_project_timezone_decides_the_displayed_date() {
        let instant = chrono::DateTime::parse_from_rfc3339("2026-12-04T20:30:00Z")
            .expect("instant")
            .with_timezone(&chrono::Utc);
        let vietnam = datetime_value(instant, chrono_tz::Asia::Ho_Chi_Minh);
        let utc = datetime_value(instant, chrono_tz::UTC);
        assert_eq!(vietnam, "05/12/2026 03:30");
        assert_eq!(utc, "04/12/2026 20:30");
        assert_ne!(vietnam, utc, "the same instant must render per project tz");
    }

    #[test]
    fn dates_use_dd_mm_yyyy() {
        let date = NaiveDate::from_ymd_opt(2026, 12, 2).expect("calendar date");
        assert_eq!(date_value(date), "02/12/2026");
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
        assert!(frozen_field("fitUpRequestNo"));
        assert!(frozen_field("fitUpRequestDate"));
        assert!(frozen_field("fitUpRemark"));
        assert!(frozen_field("visualRequestNo"));
        assert!(frozen_field("visualRequestDate"));
        assert!(frozen_field("visualRemark"));
        assert!(frozen_field("ndtRequestNo"));
        assert!(frozen_field("ndtRequestDate"));
        assert!(frozen_field("ndtRemark"));
        assert!(!frozen_field("weldPosition"));
        assert_eq!(
            report_field("summaryReportNo"),
            Some(("Summary", "report_no"))
        );
        assert!(evidence_field("utResult"));
        assert!(evidence_field("defectType"));
        assert!(!evidence_field("weldPosition"));
        assert_eq!(report_key("Summary", "report_date"), "summaryReportDate");
    }
}
