//! QC Data Control — the evidence layer for one weld joint (port of
//! `QcInspectionService` + `QcControlService`, api-contract §3.3b).
//!
//! <para>QC is APPEND-ONLY fact keeping, not a second production pipeline: an
//! inspection request is a fact, its result is a fact appended once, defects
//! and repairs and hold/release events are facts. The only mutable rows are
//! the two NULL → fact-id links (`qc_inspection.result_inspection_id`,
//! `qc_repair.reexam_inspection_id`) and the job approval's single
//! `Prepared → Approved` transition — all guarded by the database triggers
//! from migrations 0011–0020, so a write the service misses cannot silently
//! rewrite history.</para>
//!
//! <para>Everything a caller can act on leaves through the .NET envelopes:
//! mutations answer 201 with `MutationResult` (§1.8), shape refusals are 400
//! `validation_failed` with `fieldErrors`, business-rule refusals are 422
//! `rejected_by_rule`, duplicates are 422 `unique_violation` — QC never
//! answers 409, because there is no version on an append-only fact to be
//! stale. Reads use the shared paged envelope (§1.4).</para>
//!
//! <para>Gates, in the order `ProjectsService` applies them: the project is
//! looked up by `code + org_id + deleted_at IS NULL` FIRST (cross-org, deleted
//! and never-created codes are the same 404 to a caller), then membership via
//! `CurrentUser::ensure_can_access`, then the catalogue key — `quality.view`
//! for reads and the summary, `quality.edit` for evidence writes, and
//! `quality.approve` for the two release-shaped actions (hold release, job
//! decision). The map rides in request extensions, loaded once per request by
//! `permission_gate::load_for_request` (routes under
//! `/api/v1/projects/{code}/qc/…` name a project, so the middleware preloads
//! it; an Admin bypasses the map and the pure rule still judges).</para>
//!
//! <para>Makers and checkers are different people, three times over: the
//! person who set a hold cannot release it, the person who prepared a QC job
//! cannot decide it, and the database re-checks both (0019's maker-checker
//! constraint, 0011's hold guard). Every write records its audit entry on the
//! SAME transaction as the fact, and every write is replay-safe through the
//! Idempotency-Key middleware (user + method + path + body hash) — no handler
//! here touches that store itself.</para>
//!
//! <para>STATUS: routes live in `routes.rs`. The five `:{verb}` operations are
//! registered with a WHOLE-SEGMENT `{tail}` capture, NOT a `{id}:verb`
//! template — matchit (axum's router) rejects a parameter with a static
//! suffix in one segment ("Dynamic suffixes are not currently supported") and
//! panics at router construction, so the URL the client calls is unchanged
//! while the route captures `{id}:{verb}` whole and the tail extractors below
//! read it apart:
//!   GET  /api/v1/projects/{code}/qc/inspections                          → `list_qc_inspections`
//!   POST /api/v1/projects/{code}/qc/inspections                          → `create_qc_inspection`
//!   POST /api/v1/projects/{code}/qc/inspections/{tail} (id:result)       → `record_qc_inspection_result`
//!   GET  /api/v1/projects/{code}/qc/inspections/{id}/defects             → `list_qc_inspection_defects`
//!   POST /api/v1/projects/{code}/qc/inspections/{id}/defects             → `add_qc_inspection_defect`
//!   POST /api/v1/projects/{code}/qc/inspections/{id}/repairs             → `create_qc_repair`
//!   POST /api/v1/projects/{code}/qc/holds                                → `set_qc_hold`
//!   POST /api/v1/projects/{code}/qc/holds/{tail} (id:release)            → `release_qc_hold`
//!   GET  /api/v1/projects/{code}/qc/holds                                → `list_qc_holds`
//!   GET  /api/v1/projects/{code}/qc/joints/{drawingNo}/{jointNo}/summary → `get_joint_qc_summary`
//!   POST /api/v1/projects/{code}/qc/repairs/{tail} (id:qualification)    → `check_qc_repair_qualification`
//!   POST /api/v1/projects/{code}/qc/jobs                                 → `prepare_qc_job_approval`
//!   GET  /api/v1/projects/{code}/qc/jobs/{tail} (id | id:report)         → `get_qc_job_or_report`
//!   POST /api/v1/projects/{code}/qc/jobs/{tail} (id:approve)             → `approve_qc_job`
//!   GET  /api/v1/projects/{code}/qc/inspections:export                   → `export_qc_inspections`
//!   GET  /api/v1/projects/{code}/qc/report                               → `export_qc_report`</para>
//!
//! <para>All five Excel operations use the shared `wms-file` codec. The two
//! Vietnamese report endpoints additionally render PDF and DOCX through the same
//! format-neutral model, and an approved job always reads its frozen snapshot.
//! `tests/qc_service.rs` drives this module against a scratch database and checks
//! the HTTP envelope, authorization fences, audit trail and file shapes.</para>

#![allow(clippy::explicit_auto_deref)]

use std::collections::BTreeMap;
use std::str::FromStr;

use chrono::{NaiveDate, SecondsFormat, Utc};
use rust_decimal::Decimal;
use rust_decimal::prelude::{FromPrimitive, ToPrimitive};
use serde::Serialize;
use wms_contract::qc::{
    AddDefectRequest, AmendmentDto, ApproveJobRequest, CheckQualificationRequest,
    CreateAmendmentRequest, CreateInspectionRequest, CreateJobApprovalRequest, CreateRepairRequest,
    DecideAmendmentRequest, DefectDto, HoldDto, InspectionDto, InspectionMethod, InspectionResult,
    JobApprovalDto, JobApprovalEvidenceDto, JobApprovalSnapshotJointDto, JointQcSummaryDto,
    MethodSummaryDto, NewInspectionDefect, QualificationDto, RecordInspectionReportRequest,
    RecordInspectionResultRequest, ReleaseHoldRequest, RepairDto, SetHoldRequest,
};
use wms_core::quality::{
    InspectionDefectInput, InspectionEvidenceInput, InspectionLifecycleRules,
    InspectionRequestInput, InspectionResultInput, InspectionResults, JobApprovalInput,
    JobApprovalRules, JointQcEvidence, QcHoldInput, QcHoldTargets, QcRepairInput,
    QualificationDecision, QualificationJobInput, QualificationRangeInput, QualificationRangeRules,
};

use crate::AppState;
use crate::auth::CurrentUser;
use crate::db::{PgConnection, PgPool, Postgres, Row, Transaction};
use crate::error::{ApiError, ApiResult};
use crate::http_errors::{ApiJson, ApiPath, ApiQuery};
use crate::materials::ProjectRef;
use crate::permission_gate::PermissionMap;
use axum::extract::FromRequestParts;
use axum::http::StatusCode;

mod amendment;
mod approval;
mod defect;
mod hold;
mod inspection;
mod orphan;
mod repair;

#[cfg(test)]
pub(crate) use approval::evidence_json;
pub(crate) use approval::{EvidenceQuery, evidence_rows, read_job, snapshot_of_job};
pub use approval::{decide_job, get_job, prepare_job};
pub use defect::{add_defect, list_defects};
pub(crate) use hold::joint_open_holds;
pub use hold::{joint_summary, list_holds, release_hold, set_hold};
pub(crate) use inspection::insert_request;
pub use inspection::{create_request, list_inspections, record_report, record_result};
pub use orphan::{OrphanListQuery, list_orphan_joints};
pub use repair::{check_qualification, create_repair};

// ---------------------------------------------------------------- envelopes

/// The paged list envelope (api-contract §1.4) — the same seven fields
/// `routes::PagedBody` carries, with the same maths. Kept local because that
/// type is `pub(crate)`, and this module must compile both inside the server
/// crate and inside the `qc_service` integration test (which reaches this
/// file through `#[path]` until `pub mod qc;` is declared in lib.rs). When
/// the module is wired, this struct can be swapped for `PagedBody` in one
/// place — the wire shape below is what must not drift.
#[derive(Debug, Serialize)]
pub struct QcPaged<T: Serialize> {
    pub items: Vec<T>,
    pub total: i64,
    pub page: i32,
    #[serde(rename = "pageSize")]
    pub page_size: i32,
    #[serde(rename = "pageCount")]
    pub page_count: i64,
    #[serde(rename = "hasMore")]
    pub has_more: bool,
    #[serde(rename = "isEmpty")]
    pub is_empty: bool,
}

impl<T: Serialize> QcPaged<T> {
    pub fn new(items: Vec<T>, total: i64, page: i32, page_size: i32) -> Self {
        let page_count = if page_size <= 0 {
            i64::from(total > 0)
        } else {
            (total + (page_size as i64) - 1) / (page_size as i64)
        };
        let has_more = page_size > 0 && (page as i64) * (page_size as i64) < total;
        Self {
            is_empty: items.is_empty(),
            items,
            total,
            page,
            page_size,
            page_count,
            has_more,
        }
    }
}

/// A file the export/report endpoints hand back. The content type matches the
/// format the caller asked for; the file name matches .NET's
/// `QcReportBuilder.FileName` shape so a browser download reads the same on
/// either server.
pub struct QcFileExport {
    pub content: Vec<u8>,
    pub file_name: String,
    pub content_type: &'static str,
    pub row_count: i32,
    pub revision: String,
    pub discipline: String,
    pub template: Option<String>,
}

impl QcFileExport {
    pub fn register(content: Vec<u8>, file_name: String) -> Self {
        Self {
            content,
            content_type: "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
            file_name,
            row_count: 0,
            revision: String::new(),
            discipline: String::new(),
            template: None,
        }
    }
}

/// What an import wrote, in the wire shape the desktop decodes.
///
/// <para>The contract calls this `ImportReport` with `rowCount`, `created`,
/// `updated` and `warnings`. The QC port originally answered `rows` /
/// `createdRequests` / `createdFacts`, which made a SUCCESSFUL QC import look
/// like a serialization failure to `WmsApi::import_file` (`missing field
/// rowCount`) — the desktop showed an error after the server had committed. The
/// QC split is kept in the audit document, not on this wire contract.</para>
#[derive(Debug, Serialize)]
pub struct ImportReport {
    #[serde(rename = "rowCount")]
    pub row_count: i32,
    pub created: i32,
    pub updated: i32,
    pub warnings: Vec<String>,
}

/// The bytes + name of an upload, so the import service has one signature
/// whatever the router eventually uses to hand the body over (multipart
/// feature, or a raw-body read).
pub struct ImportSource<'a> {
    pub file_name: &'a str,
    pub content: &'a [u8],
}

// ---------------------------------------------------------------- catalogue

/// The `method` column stores the catalogue spelling ("FitUp", "VT", …),
/// which is also exactly what the contract enum serializes — but the enum's
/// `label()` spells FitUp "Fit-up" for humans, so the DB mapping below keeps
/// the two apart instead of round-tripping through a display string.
pub(crate) fn method_of_db(value: &str) -> Option<InspectionMethod> {
    match value {
        "FitUp" => Some(InspectionMethod::FitUp),
        "VT" => Some(InspectionMethod::VT),
        "RT" => Some(InspectionMethod::RT),
        "UT" => Some(InspectionMethod::UT),
        "MT" => Some(InspectionMethod::MT),
        "PT" => Some(InspectionMethod::PT),
        "PMI" => Some(InspectionMethod::PMI),
        "PWHT" => Some(InspectionMethod::PWHT),
        "PAUT" => Some(InspectionMethod::PAUT),
        "MTAG" => Some(InspectionMethod::MTAG),
        _ => None,
    }
}

fn method_label(value: InspectionMethod) -> &'static str {
    match value {
        InspectionMethod::FitUp => "FitUp",
        InspectionMethod::VT => "VT",
        InspectionMethod::RT => "RT",
        InspectionMethod::UT => "UT",
        InspectionMethod::MT => "MT",
        InspectionMethod::PT => "PT",
        InspectionMethod::PMI => "PMI",
        InspectionMethod::PWHT => "PWHT",
        InspectionMethod::PAUT => "PAUT",
        InspectionMethod::MTAG => "MTAG",
    }
}

fn result_of_db(value: &str) -> Option<InspectionResult> {
    match value {
        "Pending" => Some(InspectionResult::Pending),
        "Accept" => Some(InspectionResult::Accept),
        "Reject" => Some(InspectionResult::Reject),
        "Repair" => Some(InspectionResult::Repair),
        "Rework" => Some(InspectionResult::Rework),
        _ => None,
    }
}

fn result_label(value: InspectionResult) -> &'static str {
    match value {
        InspectionResult::Pending => "Pending",
        InspectionResult::Accept => "Accept",
        InspectionResult::Reject => "Reject",
        InspectionResult::Repair => "Repair",
        InspectionResult::Rework => "Rework",
    }
}

/// `nameof(QualificationDecision)` on the wire — the decision string the
/// client compares, and the one stored inside an approval snapshot.
fn decision_label(value: QualificationDecision) -> &'static str {
    match value {
        QualificationDecision::Eligible => "Eligible",
        QualificationDecision::NotEligible => "NotEligible",
        QualificationDecision::NotJudged => "NotJudged",
    }
}

// ------------------------------------------------------------------ scalars

/// An f64 from a contract request into the exact decimal PostgreSQL stores.
/// A value whose magnitude cannot live in the 96-bit decimal mantissa cannot
/// be a supported measurement or percentage either, so the sentinel overflows
/// every rule cap (MAX_MEASUREMENT ≈ 1e15, coverage ≤ 100) and the value is
/// refused by the same validation the .NET decimal binding refuses it with.
pub(crate) fn decimal_of(value: f64) -> Decimal {
    Decimal::from_f64(value).unwrap_or(Decimal::from_parts(u32::MAX, u32::MAX, u32::MAX, false, 0))
}

/// A stored NUMERIC to the contract's f64 — exact for every scale these
/// columns hold (2–3 fractional digits), and shortest round-trip JSON
/// printing keeps the wire text clean.
fn f64_of(value: Decimal) -> f64 {
    value.to_f64().unwrap_or_default()
}

pub(crate) fn clean(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|trimmed| !trimmed.is_empty())
        .map(str::to_string)
}

/// An audit timestamp as text — the same RFC3339 shape
/// `routes::dotnet_utc_json` produces. Kept local for the same `pub(crate)`
/// reason as `QcPaged` above.
fn iso_utc(value: chrono::DateTime<Utc>) -> String {
    value.to_rfc3339_opts(SecondsFormat::Micros, true)
}

/// A stored NUMERIC as a JSON number — the same construction
/// `materials::decimal_to_json` uses, for the same reason: the text
/// PostgreSQL returned is exactly representable, a float round trip is not.
fn json_number(value: Decimal) -> serde_json::Value {
    serde_json::Value::Number(
        serde_json::Number::from_str(&value.to_string())
            .expect("a PostgreSQL NUMERIC is a valid JSON number"),
    )
}

/// The request id a QC fact carries on the wire ("QC-" + 16 uppercase hex) —
/// the same shape `QcRepository.InsertRequest` generates, and always
/// server-generated: a caller-supplied id would be a second naming authority
/// for immutable evidence.
fn new_request_id() -> String {
    format!(
        "QC-{}",
        uuid::Uuid::new_v4().simple().to_string()[..16].to_uppercase()
    )
}

fn new_job_no() -> String {
    format!(
        "QCJ-{}",
        uuid::Uuid::new_v4().simple().to_string()[..16].to_uppercase()
    )
}

/// The machine-read requirements line stored on a repair: the weld-map job as
/// it stood when the repair was written, appended after a newline so later
/// weld-map revisions cannot change what the qualification judged. The
/// marker `\n{"process"` is how both servers find the line again.
///
/// <para>The object text is assembled BY HAND in the .NET anonymous-object
/// property order (process, position, baseMaterial, thickness,
/// outsideDiameter, backing). serde_json without `preserve_order` sorts keys,
/// and a line that started `{"baseMaterial"` would defeat the marker search
/// on BOTH servers — the .NET regexp reads this same column, so the key order
/// is wire behaviour, not style. Each value goes through serde_json's own
/// escaper, so the assembled text is always valid JSON.</para>
fn requirement_snapshot(
    process: Option<&str>,
    position: Option<&str>,
    base_material: Option<&str>,
    thickness: Option<Decimal>,
    outside_diameter: Option<Decimal>,
    backing: Option<&str>,
) -> String {
    let text = |value: Option<&str>| -> String {
        value
            .map(|value| serde_json::Value::String(value.to_string()).to_string())
            .unwrap_or_else(|| "null".to_string())
    };
    let number = |value: Option<Decimal>| -> String {
        value
            .map(|value| value.to_string())
            .unwrap_or_else(|| "null".to_string())
    };
    format!(
        "{{\"process\":{},\"position\":{},\"baseMaterial\":{},\"thickness\":{},\
         \"outsideDiameter\":{},\"backing\":{}}}",
        text(process),
        text(position),
        text(base_material),
        number(thickness),
        number(outside_diameter),
        text(backing),
    )
}

/// The stored human notes without the machine line: everything before the
/// LAST marker, trimmed — a repair whose caller wrote no notes reads as
/// `null`, never as a lone JSON object a human could be thought to have
/// typed. Port of `QcQualificationMapping.WithoutJobRequirements`.
fn strip_job_requirements(notes: Option<&str>) -> Option<String> {
    let notes = notes?;
    let cut_at = notes.rfind("\n{\"process\"").map(|at| at + 1);
    let text = match cut_at {
        Some(at) => notes[..at].trim(),
        None => notes.trim(),
    };
    clean(Some(text))
}

/// The stored machine line back into the job input the qualification rules
/// read, dated at the repair — `QcQualificationMapping.JobRequirements`. A
/// line that is not JSON (hand-edited row) means the requirements are
/// unknown, which the rules then answer as NotJudged, never Eligible.
fn parse_job_requirements(notes: Option<&str>, repair_date: NaiveDate) -> QualificationJobInput {
    let mut job = QualificationJobInput {
        action_date: Some(repair_date),
        process: None,
        position: None,
        base_material: None,
        thickness: None,
        outside_diameter: None,
        backing: None,
    };
    let Some(notes) = notes else {
        return job;
    };
    let Some(at) = notes.rfind("\n{\"process\"") else {
        return job;
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&notes[at + 1..]) else {
        return job;
    };
    let text = |key: &str| -> Option<String> {
        value
            .get(key)
            .and_then(serde_json::Value::as_str)
            .map(str::to_string)
    };
    let number = |key: &str| -> Option<Decimal> {
        value
            .get(key)
            .and_then(serde_json::Value::as_f64)
            .and_then(Decimal::from_f64)
            .or_else(|| {
                value
                    .get(key)
                    .and_then(serde_json::Value::as_str)
                    .and_then(|text| text.parse().ok())
            })
    };
    job.process = text("process");
    job.position = text("position");
    job.base_material = text("baseMaterial");
    job.thickness = number("thickness");
    job.outside_diameter = number("outsideDiameter");
    job.backing = text("backing");
    job
}

// -------------------------------------------------------------------- rows

const INSPECTION_SELECT: &str = "i.id, i.request_id, i.project_id, i.weld_map_drawing_no, \
     i.joint_no, i.method, i.request_date, i.request_no, i.coverage_percent, \
     COALESCE(r.result, 'Pending') AS result, r.inspection_date, r.report_no, \
     r.acceptance_standard, r.acceptance_clause, \
     COALESCE(r.inspector, i.inspector) AS inspector, \
     r.notes AS result_notes, i.notes, r.id AS result_inspection_id, i.repair_id, \
     i.created_at, i.created_by, u.display_name AS created_by_name \
     FROM qc_inspection i \
     LEFT JOIN qc_inspection_result r ON r.id = i.result_inspection_id \
     LEFT JOIN app_user u ON u.id = i.created_by";

#[derive(Debug, Clone)]
pub struct InspectionRow {
    pub id: i64,
    pub request_id: String,
    pub project_id: i64,
    pub weld_map_drawing_no: String,
    pub joint_no: String,
    pub method: String,
    pub request_date: NaiveDate,
    pub request_no: Option<String>,
    pub coverage_percent: Option<Decimal>,
    pub result: String,
    pub inspection_date: Option<NaiveDate>,
    pub report_no: Option<String>,
    pub acceptance_standard: Option<String>,
    pub acceptance_clause: Option<String>,
    pub inspector: Option<String>,
    pub notes: Option<String>,
    pub result_inspection_id: Option<i64>,
    pub repair_id: Option<i64>,
    pub created_by: Option<i64>,
    pub created_by_name: Option<String>,
    pub created_at: chrono::DateTime<Utc>,
}

fn map_inspection(row: crate::db::PgRow) -> InspectionRow {
    // The DTO prefers the result's notes when a result is linked — the row is
    // "the attempt AND its outcome", and the outcome's notes are the ones a
    // reader is asking about.
    let result_notes: Option<String> = row.get("result_notes");
    let request_notes: Option<String> = row.get("notes");
    InspectionRow {
        id: row.get("id"),
        request_id: row.get("request_id"),
        project_id: row.get("project_id"),
        weld_map_drawing_no: row.get("weld_map_drawing_no"),
        joint_no: row.get("joint_no"),
        method: row.get("method"),
        request_date: row.get("request_date"),
        request_no: row.get("request_no"),
        coverage_percent: row.get("coverage_percent"),
        result: row.get("result"),
        inspection_date: row.get("inspection_date"),
        report_no: row.get("report_no"),
        acceptance_standard: row.get("acceptance_standard"),
        acceptance_clause: row.get("acceptance_clause"),
        inspector: row.get("inspector"),
        notes: result_notes.or(request_notes),
        result_inspection_id: row.get("result_inspection_id"),
        repair_id: row.get("repair_id"),
        created_by: row.get("created_by"),
        created_by_name: row.get("created_by_name"),
        created_at: row.get("created_at"),
    }
}

fn to_inspection_dto(row: &InspectionRow) -> ApiResult<InspectionDto> {
    let method = method_of_db(&row.method).ok_or_else(|| {
        ApiError::new_internal("An inspection row carries a method outside the catalogue.")
    })?;
    let result = result_of_db(&row.result).ok_or_else(|| {
        ApiError::new_internal("An inspection row carries a result outside the catalogue.")
    })?;
    Ok(InspectionDto {
        id: row.id,
        weld_map_drawing_no: row.weld_map_drawing_no.clone(),
        joint_no: row.joint_no.clone(),
        method,
        request_date: row.request_date,
        request_no: row.request_no.clone(),
        coverage_percent: row.coverage_percent,
        result,
        inspection_date: row.inspection_date,
        report_no: row.report_no.clone(),
        acceptance_standard: row.acceptance_standard.clone(),
        acceptance_clause: row.acceptance_clause.clone(),
        inspector: row.inspector.clone(),
        notes: row.notes.clone(),
        result_inspection_id: row.result_inspection_id,
        repair_id: row.repair_id,
        created_by: row.created_by,
        created_by_name: row.created_by_name.clone(),
        created_at: row.created_at,
    })
}

const REPAIR_SELECT: &str = "rp.id, rp.result_id AS inspection_id, rp.project_id, rp.weld_map_drawing_no, \
     rp.joint_no, rp.repair_date, rp.welder_id, w.name AS welder_name, rp.wps_revision_id, \
     d.wps_no, rev.revision AS wps_revision, rp.certificate_id, c.code AS certificate_code, \
     rp.required_reexam_method, rp.reexam_inspection_id, rp.notes, rp.created_at, \
     rp.created_by, u.display_name AS created_by_name \
     FROM qc_repair rp \
     LEFT JOIN welder w ON w.id = rp.welder_id \
     LEFT JOIN wps_revision rev ON rev.id = rp.wps_revision_id \
     LEFT JOIN wps_document d ON d.id = rev.wps_document_id \
     LEFT JOIN certificate c ON c.id = rp.certificate_id \
     LEFT JOIN app_user u ON u.id = rp.created_by";

#[derive(Debug, Clone)]
pub struct RepairRow {
    pub id: i64,
    pub inspection_id: i64,
    pub weld_map_drawing_no: String,
    pub joint_no: String,
    pub repair_date: NaiveDate,
    pub welder_id: Option<i64>,
    pub welder_name: Option<String>,
    pub wps_revision_id: Option<i64>,
    pub wps_no: Option<String>,
    pub wps_revision: Option<String>,
    pub certificate_id: Option<i64>,
    pub certificate_code: Option<String>,
    pub required_reexam_method: String,
    pub reexam_inspection_id: Option<i64>,
    pub notes: Option<String>,
    pub created_by: Option<i64>,
    pub created_by_name: Option<String>,
    pub created_at: chrono::DateTime<Utc>,
}

fn map_repair(row: crate::db::PgRow) -> RepairRow {
    RepairRow {
        id: row.get("id"),
        inspection_id: row.get("inspection_id"),
        weld_map_drawing_no: row.get("weld_map_drawing_no"),
        joint_no: row.get("joint_no"),
        repair_date: row.get("repair_date"),
        welder_id: row.get("welder_id"),
        welder_name: row.get("welder_name"),
        wps_revision_id: row.get("wps_revision_id"),
        wps_no: row.get("wps_no"),
        wps_revision: row.get("wps_revision"),
        certificate_id: row.get("certificate_id"),
        certificate_code: row.get("certificate_code"),
        required_reexam_method: row.get("required_reexam_method"),
        reexam_inspection_id: row.get("reexam_inspection_id"),
        notes: row.get("notes"),
        created_by: row.get("created_by"),
        created_by_name: row.get("created_by_name"),
        created_at: row.get("created_at"),
    }
}

fn to_repair_dto(row: &RepairRow) -> ApiResult<RepairDto> {
    let method = method_of_db(&row.required_reexam_method).ok_or_else(|| {
        ApiError::new_internal("A repair row carries a re-exam method outside the catalogue.")
    })?;
    Ok(RepairDto {
        id: row.id,
        inspection_id: row.inspection_id,
        repair_date: row.repair_date,
        welder_id: row.welder_id,
        welder_name: row.welder_name.clone(),
        wps_revision_id: row.wps_revision_id,
        wps_no: row.wps_no.clone(),
        wps_revision: row.wps_revision.clone(),
        certificate_id: row.certificate_id,
        certificate_code: row.certificate_code.clone(),
        required_reexam_method: method,
        reexam_inspection_id: row.reexam_inspection_id,
        notes: strip_job_requirements(row.notes.as_deref()),
        created_by: row.created_by,
        created_by_name: row.created_by_name.clone(),
        created_at: row.created_at,
    })
}

const HOLD_SELECT: &str = "h.id, h.target_type, h.spool_code, h.weld_map_drawing_no, h.joint_no, \
     h.hold_id, h.action, h.reason, h.actor_id, u.display_name AS actor_name, h.created_at \
     FROM qc_hold_event h LEFT JOIN app_user u ON u.id = h.actor_id";

#[derive(Debug, Clone)]
pub struct HoldRow {
    pub id: i64,
    pub target_type: String,
    pub spool_code: Option<String>,
    pub weld_map_drawing_no: Option<String>,
    pub joint_no: Option<String>,
    pub hold_id: Option<i64>,
    pub action: String,
    pub reason: String,
    pub actor_id: Option<i64>,
    pub actor_name: Option<String>,
    pub created_at: chrono::DateTime<Utc>,
}

fn map_hold(row: crate::db::PgRow) -> HoldRow {
    HoldRow {
        id: row.get("id"),
        target_type: row.get("target_type"),
        spool_code: row.get("spool_code"),
        weld_map_drawing_no: row.get("weld_map_drawing_no"),
        joint_no: row.get("joint_no"),
        hold_id: row.get("hold_id"),
        action: row.get("action"),
        reason: row.get("reason"),
        actor_id: row.get("actor_id"),
        actor_name: row.get("actor_name"),
        created_at: row.get("created_at"),
    }
}

fn to_hold_dto(row: &HoldRow) -> HoldDto {
    HoldDto {
        id: row.id,
        target_type: row.target_type.clone(),
        spool_code: row.spool_code.clone(),
        weld_map_drawing_no: row.weld_map_drawing_no.clone(),
        joint_no: row.joint_no.clone(),
        hold_id: row.hold_id,
        action: row.action.clone(),
        reason: row.reason.clone(),
        actor_id: row.actor_id,
        actor_name: row.actor_name.clone(),
        created_at: row.created_at,
    }
}

#[derive(Debug, Clone)]
pub struct DefectRow {
    pub id: i64,
    pub inspection_id: i64,
    pub defect_type: String,
    pub location: String,
    pub size: Option<Decimal>,
    pub length: Option<Decimal>,
    pub unit: Option<String>,
    pub notes: Option<String>,
    pub created_by: Option<i64>,
    pub created_by_name: Option<String>,
    pub created_at: chrono::DateTime<Utc>,
}

fn map_defect(row: crate::db::PgRow) -> DefectRow {
    DefectRow {
        id: row.get("id"),
        inspection_id: row.get("inspection_id"),
        defect_type: row.get("defect_type"),
        location: row.get("location"),
        size: row.get("size"),
        length: row.get("length"),
        unit: row.get("unit"),
        notes: row.get("notes"),
        created_by: row.get("created_by"),
        created_by_name: row.get("created_by_name"),
        created_at: row.get("created_at"),
    }
}

fn to_defect_dto(row: &DefectRow) -> DefectDto {
    DefectDto {
        id: row.id,
        inspection_id: row.inspection_id,
        defect_type: row.defect_type.clone(),
        location: row.location.clone(),
        size: row.size.map(f64_of),
        length: row.length.map(f64_of),
        unit: row.unit.clone(),
        notes: row.notes.clone(),
        created_by: row.created_by,
        created_by_name: row.created_by_name.clone(),
        created_at: row.created_at,
    }
}

// ------------------------------------------------------ qualification reads

/// One qualification document as it stood beside a repair: the certificate
/// first, the WPS revision filling every blank the certificate leaves — the
/// exact fallback order `QcQualificationMapping.ToRange` applies.
struct QualificationRow {
    repair_id: i64,
    weld_map_drawing_no: String,
    joint_no: String,
    repair_date: NaiveDate,
    welder_id: Option<i64>,
    wps_revision_id: Option<i64>,
    certificate_id: Option<i64>,
    cert_process: Option<String>,
    cert_position: Option<String>,
    cert_material: Option<String>,
    cert_thickness_range: Option<String>,
    cert_od_range: Option<String>,
    cert_backing: Option<String>,
    cert_issued: Option<NaiveDate>,
    cert_valid_until: Option<NaiveDate>,
    wps_process: Option<String>,
    wps_position: Option<String>,
    wps_material: Option<String>,
    wps_thickness_range: Option<String>,
    wps_od_range: Option<String>,
    wps_backing: Option<String>,
    wps_status: Option<String>,
    notes: Option<String>,
}

impl QualificationRow {
    fn to_range(&self) -> QualificationRangeInput {
        QualificationRangeInput {
            process: self.cert_process.clone().or(self.wps_process.clone()),
            position: self.cert_position.clone().or(self.wps_position.clone()),
            base_material: self.cert_material.clone().or(self.wps_material.clone()),
            thickness_range: self
                .cert_thickness_range
                .clone()
                .or(self.wps_thickness_range.clone()),
            outside_diameter_range: self.cert_od_range.clone().or(self.wps_od_range.clone()),
            backing: self.cert_backing.clone().or(self.wps_backing.clone()),
            issued_date: self.cert_issued,
            valid_until: self.cert_valid_until,
            wps_status: self.wps_status.clone(),
        }
    }

    fn job_requirements(&self) -> QualificationJobInput {
        parse_job_requirements(self.notes.as_deref(), self.repair_date)
    }
}

fn map_qualification(row: crate::db::PgRow) -> QualificationRow {
    QualificationRow {
        repair_id: row.get("id"),
        weld_map_drawing_no: row.get("weld_map_drawing_no"),
        joint_no: row.get("joint_no"),
        repair_date: row.get("repair_date"),
        welder_id: row.get("welder_id"),
        wps_revision_id: row.get("wps_revision_id"),
        certificate_id: row.get("certificate_id"),
        cert_process: row.get("cert_process"),
        cert_position: row.get("cert_position"),
        cert_material: row.get("cert_material"),
        cert_thickness_range: row.get("cert_thickness"),
        cert_od_range: row.get("cert_od"),
        cert_backing: row.get("cert_backing"),
        cert_issued: row.get("cert_issued"),
        cert_valid_until: row.get("cert_valid"),
        wps_process: row.get("wps_process"),
        wps_position: row.get("wps_position"),
        wps_material: row.get("wps_base_material"),
        wps_thickness_range: row.get("wps_thickness"),
        wps_od_range: row.get("wps_od"),
        wps_backing: row.get("wps_backing"),
        wps_status: row.get("wps_status"),
        notes: row.get("notes"),
    }
}

/// The weld-map job requirements for one joint: the row's own custom columns
/// first, the newest Approved WPS revision filling the blanks —
/// `QcRepository.GetJointRequirements`. An unparsable number is NO value, not
/// zero: zero thickness would qualify a repair that a missing one must leave
/// NotJudged.
struct RequirementRow {
    process: Option<String>,
    position: Option<String>,
    base_material: Option<String>,
    thickness: Option<Decimal>,
    outside_diameter: Option<Decimal>,
    backing: Option<String>,
}

fn parse_invariant_decimal(text: Option<&str>) -> Option<Decimal> {
    let text = text?.trim();
    if text.is_empty() {
        return None;
    }
    text.parse().ok()
}

async fn joint_requirements(
    executor: &mut PgConnection,
    project_id: i64,
    drawing_no: &str,
    joint_no: &str,
) -> ApiResult<RequirementRow> {
    let row = crate::db::query(
        "SELECT m.wps_no, m.thickness_weld,
                m.extra_json->>'Process' AS process,
                m.extra_json->>'Position' AS position,
                m.extra_json->>'BaseMaterial' AS base_material,
                m.extra_json->>'OutsideDiameter' AS outside_diameter,
                m.extra_json->>'Backing' AS backing,
                rev.process AS wps_process, rev.\"position\" AS wps_position,
                rev.base_material AS wps_base_material,
                rev.thickness_range AS wps_thickness, rev.od_range AS wps_od,
                rev.backing AS wps_backing
         FROM weld_map_row m
         LEFT JOIN wps_document d ON d.wps_no = m.wps_no
             AND d.project_id = m.project_id AND d.deleted_at IS NULL
         LEFT JOIN wps_revision rev ON rev.wps_document_id = d.id
             AND rev.status = 'Approved' AND rev.deleted_at IS NULL
         WHERE m.project_id = $1 AND m.weld_map_drawing_no = $2::citext
           AND m.joint_no = $3::citext
         ORDER BY m.id DESC LIMIT 1",
    )
    .bind(project_id)
    .bind(drawing_no)
    .bind(joint_no)
    .fetch_optional(&mut *executor)
    .await?;
    Ok(row
        .map(|row| RequirementRow {
            process: row
                .get::<Option<String>, _>("process")
                .or(row.get::<Option<String>, _>("wps_process")),
            position: row
                .get::<Option<String>, _>("position")
                .or(row.get::<Option<String>, _>("wps_position")),
            base_material: row
                .get::<Option<String>, _>("base_material")
                .or(row.get::<Option<String>, _>("wps_base_material")),
            thickness: parse_invariant_decimal(row.get::<Option<&str>, _>("thickness_weld")),
            outside_diameter: parse_invariant_decimal(
                row.get::<Option<&str>, _>("outside_diameter"),
            ),
            backing: row
                .get::<Option<String>, _>("backing")
                .or(row.get::<Option<String>, _>("wps_backing")),
        })
        .unwrap_or(RequirementRow {
            process: None,
            position: None,
            base_material: None,
            thickness: None,
            outside_diameter: None,
            backing: None,
        }))
}

// ------------------------------------------------------------ joint evidence

/// The evidence inputs one joint's summary is derived from: per-inspection
/// open-repair / pending-reexam / closed-repair counts (the same subqueries
/// the .NET `GetJointEvidence` runs), the weld map's required NDT methods, and
/// the open-hold count across the joint AND its spool. No production-stage
/// state is read here — the six-stage pipeline stays owned by its own rules.
async fn joint_evidence(
    executor: &mut PgConnection,
    project_id: i64,
    drawing_no: &str,
    joint_no: &str,
) -> ApiResult<JointQcEvidence> {
    let rows = crate::db::query(
        "SELECT i.method, COALESCE(r.result, 'Pending') AS result,
                (SELECT count(*)::int FROM qc_repair rp
                 WHERE rp.result_id = r.id
                   AND NOT EXISTS (SELECT 1 FROM qc_inspection ri WHERE ri.id = rp.reexam_inspection_id)
                ) AS open_repairs,
                (SELECT count(*)::int FROM qc_repair rp
                 WHERE rp.result_id = r.id
                   AND EXISTS (SELECT 1 FROM qc_inspection ri
                               LEFT JOIN qc_inspection_result rr ON rr.inspection_id = ri.id
                               WHERE ri.id = rp.reexam_inspection_id
                                 AND COALESCE(rr.result, 'Pending') <> 'Accept')
                ) AS pending_reexams,
                (SELECT count(*)::int FROM qc_repair rp
                 WHERE rp.result_id = r.id
                   AND EXISTS (SELECT 1 FROM qc_inspection ri
                               JOIN qc_inspection_result rr ON rr.inspection_id = ri.id
                               WHERE ri.id = rp.reexam_inspection_id AND rr.result = 'Accept')
                ) AS closed_repairs
         FROM qc_inspection i
         LEFT JOIN qc_inspection_result r ON r.id = i.result_inspection_id
         WHERE i.project_id = $1 AND i.weld_map_drawing_no = $2::citext
           AND i.joint_no = $3::citext
         ORDER BY i.id",
    )
    .bind(project_id)
    .bind(drawing_no)
    .bind(joint_no)
    .fetch_all(&mut *executor)
    .await?;

    let mut inspections = Vec::with_capacity(rows.len());
    for row in rows {
        inspections.push(InspectionEvidenceInput {
            method: row.get("method"),
            result: row.get("result"),
            inspection_count: 1,
            open_repair_count: row.get("open_repairs"),
            pending_reexam_count: row.get("pending_reexams"),
            closed_repair_count: row.get("closed_repairs"),
        });
    }

    let required_methods =
        joint_required_methods(&mut *executor, project_id, drawing_no, joint_no).await?;
    let open_hold_count =
        joint_open_holds(&mut *executor, project_id, drawing_no, joint_no).await?;
    // LAM is a UT lamination check. The UT accept is the examination; the
    // customer's Lamination report document is the deliverable that proves it.
    // One round trip answers both halves of the rule.
    let lamination = crate::db::query(
        "SELECT
             EXISTS (
                 SELECT 1 FROM joint_ndt_requirement r
                 JOIN joint j ON j.id = r.joint_id
                 WHERE r.project_id = $1 AND j.weld_map_drawing_no = $2::citext
                   AND j.joint_no = $3::citext AND r.method = 'LAM'
                   AND NOT r.needs_review AND r.percent > 0
             ) AS required,
             EXISTS (
                 SELECT 1 FROM report_document_joint l
                 JOIN report_document d ON d.id = l.report_id
                 WHERE l.project_id = $1 AND l.weld_map_drawing_no = $2::citext
                   AND l.joint_no = $3::citext AND d.kind = 'Lamination'
                   AND d.report_no IS NOT NULL AND btrim(d.report_no) <> ''
             ) AS report_present",
    )
    .bind(project_id)
    .bind(drawing_no)
    .bind(joint_no)
    .fetch_one(&mut *executor)
    .await?;
    Ok(JointQcEvidence {
        inspections,
        required_methods,
        open_hold_count,
        lamination_required: lamination.get("required"),
        lamination_report_present: lamination.get("report_present"),
    })
}

/// The same evidence inputs for MANY joints in four statements.
///
/// <para>An approval target can be a spool of fifty joints, and the per-joint
/// read costs five round trips inside one transaction. The targets travel as
/// two citext arrays and every query is a join against `unnest`, so the number
/// of round trips is constant instead of proportional to the spool. A joint
/// absent from a map simply has no rows for that input, exactly like the
/// single-joint read returning an empty list.</para>
pub(crate) async fn joint_evidence_batch(
    executor: &mut PgConnection,
    project_id: i64,
    targets: &[(String, String)],
) -> ApiResult<BTreeMap<(String, String), JointQcEvidence>> {
    let mut evidence: BTreeMap<(String, String), JointQcEvidence> = targets
        .iter()
        .map(|(drawing, joint)| ((drawing.clone(), joint.clone()), JointQcEvidence::default()))
        .collect();
    if targets.is_empty() {
        return Ok(evidence);
    }
    let drawings: Vec<&str> = targets
        .iter()
        .map(|(drawing, _)| drawing.as_str())
        .collect();
    let joints: Vec<&str> = targets.iter().map(|(_, joint)| joint.as_str()).collect();

    let rows = crate::db::query(
        "WITH target AS (
             SELECT * FROM unnest($2::citext[], $3::citext[]) AS t(drawing_no, joint_no)
         )
         SELECT t.drawing_no::text AS drawing_no, t.joint_no::text AS joint_no,
                i.method, COALESCE(r.result, 'Pending') AS result,
                (SELECT count(*)::int FROM qc_repair rp
                 WHERE rp.result_id = r.id
                   AND NOT EXISTS (SELECT 1 FROM qc_inspection ri WHERE ri.id = rp.reexam_inspection_id)
                ) AS open_repairs,
                (SELECT count(*)::int FROM qc_repair rp
                 WHERE rp.result_id = r.id
                   AND EXISTS (SELECT 1 FROM qc_inspection ri
                               LEFT JOIN qc_inspection_result rr ON rr.inspection_id = ri.id
                               WHERE ri.id = rp.reexam_inspection_id
                                 AND COALESCE(rr.result, 'Pending') <> 'Accept')
                ) AS pending_reexams,
                (SELECT count(*)::int FROM qc_repair rp
                 WHERE rp.result_id = r.id
                   AND EXISTS (SELECT 1 FROM qc_inspection ri
                               JOIN qc_inspection_result rr ON rr.inspection_id = ri.id
                               WHERE ri.id = rp.reexam_inspection_id AND rr.result = 'Accept')
                ) AS closed_repairs
         FROM target t
         JOIN qc_inspection i
           ON i.project_id = $1
          AND i.weld_map_drawing_no = t.drawing_no
          AND i.joint_no = t.joint_no
         LEFT JOIN qc_inspection_result r ON r.id = i.result_inspection_id
         ORDER BY i.id",
    )
    .bind(project_id)
    .bind(&drawings)
    .bind(&joints)
    .fetch_all(&mut *executor)
    .await?;
    for row in rows {
        let key = (
            row.get::<String, _>("drawing_no"),
            row.get::<String, _>("joint_no"),
        );
        if let Some(entry) = evidence.get_mut(&key) {
            entry.inspections.push(InspectionEvidenceInput {
                method: row.get("method"),
                result: row.get("result"),
                inspection_count: 1,
                open_repair_count: row.get("open_repairs"),
                pending_reexam_count: row.get("pending_reexams"),
                closed_repair_count: row.get("closed_repairs"),
            });
        }
    }

    // Requirements go through the same pure rule as the single-joint read, so
    // an ambiguous legacy cell stays "to review" for every caller.
    let rows = crate::db::query(
        "WITH target AS (
             SELECT * FROM unnest($2::citext[], $3::citext[]) AS t(drawing_no, joint_no)
         )
         SELECT t.drawing_no::text AS drawing_no, t.joint_no::text AS joint_no,
                r.method, r.percent, r.needs_review
         FROM target t
         JOIN joint j
           ON j.project_id = $1
          AND j.weld_map_drawing_no = t.drawing_no
          AND j.joint_no = t.joint_no
         JOIN joint_ndt_requirement r ON r.joint_id = j.id AND r.project_id = $1
         ORDER BY r.method",
    )
    .bind(project_id)
    .bind(&drawings)
    .bind(&joints)
    .fetch_all(&mut *executor)
    .await?;
    let mut requirements: BTreeMap<(String, String), Vec<wms_core::quality::NdtRequirement>> =
        BTreeMap::new();
    for row in rows {
        let key = (
            row.get::<String, _>("drawing_no"),
            row.get::<String, _>("joint_no"),
        );
        requirements
            .entry(key)
            .or_default()
            .push(wms_core::quality::NdtRequirement {
                method: row.get("method"),
                percent: row.get::<Option<Decimal>, _>("percent"),
                needs_review: row.get("needs_review"),
            });
    }
    for (key, entry) in evidence.iter_mut() {
        if let Some(found) = requirements.get(key) {
            entry.required_methods = wms_core::quality::required_methods(found);
        }
    }

    let rows = crate::db::query(
        "WITH target AS (
             SELECT * FROM unnest($2::citext[], $3::citext[]) AS t(drawing_no, joint_no)
         ),
         spool_of AS (
             SELECT t.drawing_no, t.joint_no,
                    (SELECT COALESCE(NULLIF(m.extra_json->>'SpoolCode', ''), m.piece_mark_no::text)
                     FROM weld_map_row m
                     WHERE m.project_id = $1
                       AND m.weld_map_drawing_no = t.drawing_no
                       AND m.joint_no = t.joint_no
                     ORDER BY m.id DESC LIMIT 1) AS spool_code
             FROM target t
         )
         SELECT s.drawing_no::text AS drawing_no, s.joint_no::text AS joint_no,
                (SELECT count(*)::int
                 FROM qc_hold_event h
                 LEFT JOIN qc_hold_event rel ON rel.hold_id = h.id AND rel.action = 'Release'
                 WHERE h.project_id = $1 AND h.action = 'Set' AND rel.id IS NULL
                   AND ((h.target_type = 'Joint'
                         AND h.weld_map_drawing_no = s.drawing_no
                         AND h.joint_no = s.joint_no)
                        OR (h.target_type = 'Spool'
                            AND s.spool_code IS NOT NULL
                            AND h.spool_code = s.spool_code::citext))) AS holds
         FROM spool_of s",
    )
    .bind(project_id)
    .bind(&drawings)
    .bind(&joints)
    .fetch_all(&mut *executor)
    .await?;
    for row in rows {
        let key = (
            row.get::<String, _>("drawing_no"),
            row.get::<String, _>("joint_no"),
        );
        if let Some(entry) = evidence.get_mut(&key) {
            entry.open_hold_count = row.get("holds");
        }
    }

    let rows = crate::db::query(
        "WITH target AS (
             SELECT * FROM unnest($2::citext[], $3::citext[]) AS t(drawing_no, joint_no)
         )
         SELECT t.drawing_no::text AS drawing_no, t.joint_no::text AS joint_no,
                EXISTS (
                    SELECT 1 FROM joint_ndt_requirement r
                    JOIN joint j ON j.id = r.joint_id
                    WHERE r.project_id = $1
                      AND j.weld_map_drawing_no = t.drawing_no
                      AND j.joint_no = t.joint_no
                      AND r.method = 'LAM' AND NOT r.needs_review AND r.percent > 0
                ) AS required,
                EXISTS (
                    SELECT 1 FROM report_document_joint l
                    JOIN report_document d ON d.id = l.report_id
                    WHERE l.project_id = $1
                      AND l.weld_map_drawing_no = t.drawing_no
                      AND l.joint_no = t.joint_no
                      AND d.kind = 'Lamination'
                      AND d.report_no IS NOT NULL AND btrim(d.report_no) <> ''
                ) AS report_present
         FROM target t",
    )
    .bind(project_id)
    .bind(&drawings)
    .bind(&joints)
    .fetch_all(&mut *executor)
    .await?;
    for row in rows {
        let key = (
            row.get::<String, _>("drawing_no"),
            row.get::<String, _>("joint_no"),
        );
        if let Some(entry) = evidence.get_mut(&key) {
            entry.lamination_required = row.get("required");
            entry.lamination_report_present = row.get("report_present");
        }
    }

    Ok(evidence)
}

/// The required NDT methods of one joint, read from the numeric projection
/// (`joint_ndt_requirement`) through the one pure rule in `wms-core` — the
/// same rule the Data Control grid and the Weld Summary use. An ambiguous
/// legacy cell is "to review", never "required with an unknown extent"; the
/// summary treats an empty required list as NOT complete (an empty checklist
/// is not evidence that nothing was required).
async fn joint_required_methods(
    executor: &mut PgConnection,
    project_id: i64,
    drawing_no: &str,
    joint_no: &str,
) -> ApiResult<Vec<String>> {
    let requirements =
        crate::qc_requirements::load(&mut *executor, project_id, drawing_no, joint_no).await?;
    Ok(wms_core::quality::required_methods(&requirements))
}

fn summary_dto(
    drawing: &str,
    joint: &str,
    summary: wms_core::quality::JointQcSummary,
) -> ApiResult<JointQcSummaryDto> {
    let mut methods = Vec::with_capacity(summary.methods.len());
    for method in summary.methods {
        let label = method_of_db(&method.method).ok_or_else(|| {
            ApiError::new_internal("A summary method is outside the evidence catalogue.")
        })?;
        methods.push(MethodSummaryDto {
            method: label,
            required: method.required,
            complete: method.complete,
            pending: method.pending,
        });
    }
    Ok(JointQcSummaryDto {
        weld_map_drawing_no: drawing.to_string(),
        joint_no: joint.to_string(),
        complete: summary.complete,
        has_unresolved_reject_or_repair: summary.has_unresolved_reject_or_repair,
        has_hold: summary.has_hold,
        open_hold_count: summary.open_hold_count,
        methods,
    })
}

// ------------------------------------------------------------------- gates

/// The org fence has already been crossed by the time a gate runs (the
/// project was found in the CALLER's org, so cross-org codes answered 404 on
/// the way in); the gate now checks membership first, then the one catalogue
/// key this operation needs — the .NET `View`/`Edit`/`Approve` trio in one
/// shape.
fn gate(
    user: &CurrentUser,
    map: &PermissionMap,
    project: &ProjectRef,
    permission: &str,
) -> ApiResult<()> {
    crate::permission_gate::ensure(user, map, &project.code, permission)
}

fn gate_view(user: &CurrentUser, map: &PermissionMap, project: &ProjectRef) -> ApiResult<()> {
    gate(user, map, project, crate::permissions::QUALITY_VIEW)
}

fn gate_edit(user: &CurrentUser, map: &PermissionMap, project: &ProjectRef) -> ApiResult<()> {
    gate(user, map, project, crate::permissions::QUALITY_EDIT)
}

fn gate_approve(user: &CurrentUser, map: &PermissionMap, project: &ProjectRef) -> ApiResult<()> {
    gate(user, map, project, crate::permissions::QUALITY_APPROVE)
}

/// A joint exists when the WELD MAP carries it. The natural key is the pair
/// of citext columns, not a weld_map_row id: the register re-imports in
/// batches and row ids move with it.
async fn require_joint(
    executor: &mut PgConnection,
    project_id: i64,
    drawing_no: &str,
    joint_no: &str,
) -> ApiResult<()> {
    let exists: i64 = crate::db::query_scalar(
        "SELECT count(*) FROM weld_map_row
         WHERE project_id = $1 AND weld_map_drawing_no = $2::citext AND joint_no = $3::citext",
    )
    .bind(project_id)
    .bind(drawing_no)
    .bind(joint_no)
    .fetch_one(&mut *executor)
    .await?;
    if exists == 0 {
        return Err(ApiError::not_found(
            "The joint is not in this project's weld map.",
        ));
    }
    Ok(())
}

async fn read_inspection(
    executor: &mut PgConnection,
    project_id: i64,
    id: i64,
) -> ApiResult<InspectionRow> {
    crate::db::query(&format!(
        "SELECT {INSPECTION_SELECT} WHERE i.project_id = $1 AND i.id = $2"
    ))
    .bind(project_id)
    .bind(id)
    .fetch_optional(&mut *executor)
    .await?
    .map(map_inspection)
    .ok_or_else(|| ApiError::not_found("The inspection was not found in this project."))
}

/// Lock the request row FIRST, then read it. Two simultaneous results must
/// not both pass the once-guard: the second one sees the link the first
/// committed and is refused by the rule, not by a lucky race.
async fn lock_inspection(
    executor: &mut PgConnection,
    project_id: i64,
    id: i64,
) -> ApiResult<InspectionRow> {
    let locked: Option<i64> = crate::db::query_scalar(
        "SELECT id FROM qc_inspection WHERE project_id = $1 AND id = $2 FOR UPDATE",
    )
    .bind(project_id)
    .bind(id)
    .fetch_optional(&mut *executor)
    .await?;
    if locked.is_none() {
        return Err(ApiError::not_found(
            "The inspection was not found in this project.",
        ));
    }
    read_inspection(&mut *executor, project_id, id).await
}

async fn read_repair(
    executor: &mut PgConnection,
    project_id: i64,
    id: i64,
) -> ApiResult<RepairRow> {
    crate::db::query(&format!(
        "SELECT {REPAIR_SELECT} WHERE rp.project_id = $1 AND rp.id = $2"
    ))
    .bind(project_id)
    .bind(id)
    .fetch_optional(&mut *executor)
    .await?
    .map(map_repair)
    .ok_or_else(|| ApiError::not_found("The repair was not found in this project."))
}

async fn lock_repair(
    executor: &mut PgConnection,
    project_id: i64,
    id: i64,
) -> ApiResult<RepairRow> {
    let locked: Option<i64> = crate::db::query_scalar(
        "SELECT id FROM qc_repair WHERE project_id = $1 AND id = $2 FOR UPDATE",
    )
    .bind(project_id)
    .bind(id)
    .fetch_optional(&mut *executor)
    .await?;
    if locked.is_none() {
        return Err(ApiError::not_found(
            "The repair was not found in this project.",
        ));
    }
    read_repair(&mut *executor, project_id, id).await
}

async fn read_hold(executor: &mut PgConnection, project_id: i64, id: i64) -> ApiResult<HoldRow> {
    crate::db::query(&format!(
        "SELECT {HOLD_SELECT} WHERE h.project_id = $1 AND h.id = $2"
    ))
    .bind(project_id)
    .bind(id)
    .fetch_optional(&mut *executor)
    .await?
    .map(map_hold)
    .ok_or_else(|| ApiError::not_found("The hold was not found in this project."))
}

async fn lock_hold(executor: &mut PgConnection, project_id: i64, id: i64) -> ApiResult<HoldRow> {
    let locked: Option<i64> = crate::db::query_scalar(
        "SELECT id FROM qc_hold_event WHERE project_id = $1 AND id = $2 FOR UPDATE",
    )
    .bind(project_id)
    .bind(id)
    .fetch_optional(&mut *executor)
    .await?;
    if locked.is_none() {
        return Err(ApiError::not_found(
            "The hold was not found in this project.",
        ));
    }
    read_hold(&mut *executor, project_id, id).await
}

/// The report number as COMPARED: the unique index from migration 0020 keys
/// `project + lower(btrim(report_no))`, so the pre-check must compare the
/// same key — " rt-1 " must find the stored "RT-1" or the pre-check
/// green-lights a write the index then refuses (a 500 where a named 422
/// belongs).
async fn find_report_owner(
    executor: &mut PgConnection,
    project_id: i64,
    report_no: &str,
) -> ApiResult<Option<i64>> {
    Ok(crate::db::query(
        "SELECT inspection_id FROM qc_inspection_result
         WHERE project_id = $1 AND report_no IS NOT NULL AND btrim(report_no) <> ''
           AND lower(btrim(report_no)) = lower(btrim($2::text))
         ORDER BY id LIMIT 1",
    )
    .bind(project_id)
    .bind(report_no)
    .fetch_optional(&mut *executor)
    .await?
    .and_then(|row| row.get("inspection_id")))
}

/// Unique collisions are named refusals, not bare 500s — each constraint the
/// store can raise maps to the field the caller chose, the way
/// `Concurrency.GuardAgainstDuplicateKey` does on the .NET side. QC answers
/// 422 for all of them; never a 409.
pub(crate) fn map_qc_write_error(error: crate::db::Error, report_no: Option<&str>) -> ApiError {
    if let crate::db::Error::Database(ref database_error) = error
        && database_error.is_unique_violation()
    {
        let constraint = database_error.constraint().unwrap_or("");
        if database_error
            .message()
            .contains("Report number already belongs to a")
        {
            return ApiError::unique_violation(
                Some("reportNo"),
                "This report number already belongs to a different kind of QC record.",
            );
        }
        match constraint {
            "uq_qc_inspection_result_report_key"
            | "idx_qc_inspection_result_report"
            | "qc_inspection_result_inspection_id_key"
            | "qc_inspection_result_pkey" => {
                return ApiError::unique_violation(
                    Some("reportNo"),
                    match report_no {
                        Some(no) => {
                            format!("Report number '{no}' is already used in this project.")
                        }
                        None => "This inspection already has a result.".to_string(),
                    },
                );
            }
            "uq_qc_inspection_attempt" => {
                return ApiError::rejected_by_rule(
                    "This inspection attempt was created concurrently; retry the write.",
                );
            }
            "qc_repair_inspection_id_key" => {
                return ApiError::unique_violation(
                    Some("inspectionId"),
                    "This inspection result already has a repair.",
                );
            }
            _ => {}
        }
    }
    ApiError::from(error)
}

/// One audit entry, written on the SAME transaction as its fact. The
/// documents come from the row states, so the diff cannot disagree with what
/// was stored — the redaction and structural-key rules of `audit::for_row`
/// apply unchanged. The entity/action names match the .NET QC service so the
/// trail reads the same no matter which server wrote the fact.
pub(crate) struct AuditWrite<'a> {
    pub org_id: i64,
    pub actor_id: i64,
    pub operation_id: &'a str,
    pub entity: &'a str,
    pub action: &'a str,
    pub before: Option<serde_json::Value>,
    pub after: serde_json::Value,
}

pub(crate) async fn audit(
    tx: &mut Transaction<'_, Postgres>,
    write: AuditWrite<'_>,
) -> ApiResult<()> {
    let AuditWrite {
        org_id,
        actor_id,
        operation_id,
        entity,
        action,
        before,
        after,
    } = write;
    let documents = crate::audit::for_row(
        entity,
        action,
        before.as_ref(),
        Some(&after),
        Some(actor_id),
        Some(org_id),
    )?;
    crate::audit::record(
        tx,
        crate::audit::AuditRecord {
            org_id: documents.org_id,
            project_id: documents.project_id,
            operation_id: Some(operation_id),
            entity,
            entity_id: documents.entity_id.as_deref(),
            action,
            before: documents.before,
            after: documents.after,
            diff: documents.diff,
            actor_id: Some(actor_id),
        },
    )
    .await
}

fn inspection_document(row: &InspectionRow) -> serde_json::Value {
    serde_json::json!({
        "id": row.id,
        "request_id": row.request_id,
        "project_id": row.project_id,
        "weld_map_drawing_no": row.weld_map_drawing_no,
        "joint_no": row.joint_no,
        "method": row.method,
        "request_date": row.request_date.to_string(),
        "request_no": row.request_no,
        "inspector": row.inspector,
        "coverage_percent": row.coverage_percent.map(|value| value.to_string()),
        "result": row.result,
        "inspection_date": row.inspection_date.map(|value| value.to_string()),
        "report_no": row.report_no,
        "acceptance_standard": row.acceptance_standard,
        "acceptance_clause": row.acceptance_clause,
        "notes": row.notes,
        "result_inspection_id": row.result_inspection_id,
        "repair_id": row.repair_id,
        "created_by": row.created_by,
        "created_at": iso_utc(row.created_at),
    })
}

fn repair_document(row: &RepairRow) -> serde_json::Value {
    serde_json::json!({
        "id": row.id,
        "inspection_id": row.inspection_id,
        "weld_map_drawing_no": row.weld_map_drawing_no,
        "joint_no": row.joint_no,
        "repair_date": row.repair_date.to_string(),
        "welder_id": row.welder_id,
        "wps_revision_id": row.wps_revision_id,
        "certificate_id": row.certificate_id,
        "required_reexam_method": row.required_reexam_method,
        "reexam_inspection_id": row.reexam_inspection_id,
        "notes": row.notes,
        "created_by": row.created_by,
        "created_at": iso_utc(row.created_at),
    })
}

fn hold_document(row: &HoldRow) -> serde_json::Value {
    serde_json::json!({
        "id": row.id,
        "target_type": row.target_type,
        "spool_code": row.spool_code,
        "weld_map_drawing_no": row.weld_map_drawing_no,
        "joint_no": row.joint_no,
        "hold_id": row.hold_id,
        "action": row.action,
        "reason": row.reason,
        "actor_id": row.actor_id,
        "created_at": iso_utc(row.created_at),
    })
}

fn job_document(row: &JobRow) -> serde_json::Value {
    serde_json::json!({
        "id": row.id,
        "job_no": row.job_no,
        "project_id": row.project_id,
        "target_type": row.target_type,
        "spool_code": row.spool_code,
        "weld_map_drawing_no": row.weld_map_drawing_no,
        "joint_no": row.joint_no,
        "note": row.note,
        "status": row.status,
        "prepared_by": row.prepared_by,
        "prepared_at": iso_utc(row.prepared_at),
        "approved_by": row.approved_by,
        "approved_at": row.approved_at.map(iso_utc),
        "decision_note": row.decision_note,
        "rule_version": row.rule_version,
    })
}

// ------------------------------------------------------------ job approvals

#[derive(Debug, Clone)]
pub struct JobRow {
    pub id: i64,
    pub project_id: i64,
    pub job_no: String,
    pub target_type: String,
    pub spool_code: Option<String>,
    pub weld_map_drawing_no: Option<String>,
    pub joint_no: Option<String>,
    pub note: Option<String>,
    pub status: String,
    pub prepared_by: i64,
    pub prepared_by_name: Option<String>,
    pub prepared_at: chrono::DateTime<Utc>,
    pub approved_by: Option<i64>,
    pub approved_by_name: Option<String>,
    pub approved_at: Option<chrono::DateTime<Utc>>,
    pub decision_note: Option<String>,
    pub rule_version: Option<String>,
    pub snapshot_json: String,
}

const JOB_SELECT: &str = "j.id, j.project_id, j.job_no, j.target_type, j.spool_code, \
     j.weld_map_drawing_no, j.joint_no, j.note, j.status, \
     j.prepared_by, pu.display_name AS prepared_by_name, j.prepared_at, \
     j.approved_by, au.display_name AS approved_by_name, j.approved_at, \
     j.decision_note, j.rule_version, j.snapshot_json::text AS snapshot_json, j.updated_at \
     FROM qc_job_approval j \
     LEFT JOIN app_user pu ON pu.id = j.prepared_by \
     LEFT JOIN app_user au ON au.id = j.approved_by";

/// One evidence row: an inspection attempt with its result (when one is
/// linked), its defects' totals, and the repair (if any) hanging off the
/// result — the read `QcRepository.ReportRows` serves and an approval
/// snapshot freezes.
#[derive(Debug, Clone)]
pub struct EvidenceRow {
    pub request_id: String,
    pub weld_map_drawing_no: String,
    pub joint_no: String,
    pub method: String,
    pub request_date: NaiveDate,
    pub request_no: Option<String>,
    pub coverage_percent: Option<Decimal>,
    pub result: String,
    pub inspection_date: Option<NaiveDate>,
    pub report_no: Option<String>,
    pub acceptance_standard: Option<String>,
    pub acceptance_clause: Option<String>,
    pub inspector: Option<String>,
    pub defect_count: i32,
    pub total_defect_length: Option<Decimal>,
    pub defect_unit: Option<String>,
    pub repair_id: Option<i64>,
    pub welder_id: Option<i64>,
    pub welder_name: Option<String>,
    pub wps_revision_id: Option<i64>,
    pub wps_no: Option<String>,
    pub certificate_id: Option<i64>,
}

// ================================================================= services

/// Page 1 is the first page; size 0 means "no limit" and is for export only.
/// The same normalisation every list in the server applies.
fn page_window(page: Option<i32>, size: Option<i32>) -> (i32, i32) {
    let page = page.unwrap_or(1).max(1);
    let size = size.unwrap_or(200);
    let size = if size < 0 { 200 } else { size.min(1000) };
    (page, size)
}

/// The filters of `GET /qc/inspections` (and the range the report reuses).
#[derive(Debug, serde::Deserialize)]
pub struct QcListQuery {
    #[serde(rename = "drawingNo", default)]
    pub drawing_no: Option<String>,
    #[serde(rename = "jointNo", default)]
    pub joint_no: Option<String>,
    #[serde(default)]
    pub method: Option<String>,
    #[serde(default)]
    pub result: Option<String>,
    #[serde(default)]
    pub page: Option<i32>,
    #[serde(rename = "pageSize", default)]
    pub page_size: Option<i32>,
}

impl QcListQuery {
    fn window(&self) -> (i32, i32) {
        page_window(self.page, self.page_size)
    }

    fn offset(&self) -> i64 {
        let (page, size) = self.window();
        ((page - 1) as i64) * (size as i64)
    }
}

/// The filters of `GET /qc/holds` — a spool code, unlike the inspections
/// list, and no method/result (a hold has neither).
#[derive(Debug, serde::Deserialize)]
pub struct HoldListQuery {
    #[serde(rename = "drawingNo", default)]
    pub drawing_no: Option<String>,
    #[serde(rename = "jointNo", default)]
    pub joint_no: Option<String>,
    #[serde(rename = "spoolCode", default)]
    pub spool_code: Option<String>,
    #[serde(default)]
    pub page: Option<i32>,
    #[serde(rename = "pageSize", default)]
    pub page_size: Option<i32>,
}

impl HoldListQuery {
    fn offset(&self) -> i64 {
        let (page, size) = page_window(self.page, self.page_size);
        ((page - 1) as i64) * (size as i64)
    }
}

/// Decide a prepared QC job (`quality.approve`, 201 on commit). The ONLY
/// transition any QC row has: `Prepared → Approved`, in one transaction that
/// locks the job, locks the weld-map targets, re-reads the live evidence,
/// lets `JobApprovalRules` judge it, and freezes what it judged into the
/// snapshot. The database guard (0019) re-checks the actor, the note, the
/// rule version and the non-empty snapshot; maker-checker is enforced both
/// here and by the constraint.
/// One joint's live evidence grouped for a job decision: joint key, spool,
/// summary flags and one `(method, complete, pending)` line per evidence row.
type QcDecisionRow = (
    (String, String),
    Option<String>,
    bool,
    bool,
    i32,
    Vec<(String, bool, bool)>,
);

// ---------------------------------------------------- file-shaped operations

fn file_format_error(format: Option<&str>) -> ApiResult<wms_file::DocumentFormat> {
    crate::reports::parse_format(format)
}

/// Append the Inspections (+ optional Defects) sheets of one workbook
/// atomically (`quality.edit`). All-or-nothing: every row is validated —
/// against the file, the weld map, the once-guards and the 0020 report
/// uniqueness — before the first INSERT, and the whole file is one
/// transaction, so `rowErrors` can name spreadsheet rows without any partial
/// write ever existing.
///
/// <para>STATUS: the HTTP multipart part and the XLSX decode both sit with
/// the router work that wires this module; today the function refuses before
/// touching the store (see the module header). The signature already matches
/// the contract: bytes + file name in, an all-or-nothing report out.</para>
pub async fn import_inspections(
    pool: &PgPool,
    project: &ProjectRef,
    source: &ImportSource<'_>,
    user: &CurrentUser,
    map: &PermissionMap,
) -> ApiResult<ImportReport> {
    gate_edit(user, map, project)?;
    let bytes = source.content.to_vec();
    let (grid, defects, source_sha256) = tokio::task::spawn_blocking(move || -> ApiResult<_> {
        use sha2::Digest;
        let grid =
            wms_file::read_sheet_or_default(&bytes, wms_core::imports::qc_import::SHEET, true)
                .map_err(|error| ApiError::invalid("file", error.to_string()))?
                .unwrap_or_else(|| wms_file::Grid {
                    sheet_name: wms_core::imports::qc_import::SHEET.to_string(),
                    rows: Vec::new(),
                });
        let defects = wms_file::read_sheet_or_default(
            &bytes,
            wms_core::imports::qc_import::DEFECT_SHEET,
            false,
        )
        .map_err(|error| ApiError::invalid("file", error.to_string()))?;
        let source_sha256 = hex::encode(sha2::Sha256::digest(&bytes));
        Ok((grid, defects, source_sha256))
    })
    .await
    .map_err(|error| ApiError::new_internal(format!("workbook decode failed: {error}")))??;
    crate::qc_import_service::import_workbook(
        pool,
        project,
        source.file_name,
        &source_sha256,
        &grid,
        defects.as_ref(),
        user,
    )
    .await
}

/// Export the register in import shape, or the bare template
/// (`quality.view`). Read-only — an export must never create evidence.
pub async fn export_register(
    pool: &PgPool,
    project: &ProjectRef,
    template: bool,
    user: &CurrentUser,
    map: &PermissionMap,
) -> ApiResult<QcFileExport> {
    gate_view(user, map, project)?;
    let columns = wms_core::imports::qc_import::COLUMNS;
    let mut rows = vec![wms_core::imports::GridRow {
        source_row: 1,
        cells: columns
            .iter()
            .map(|(_, header)| Some((*header).to_string()))
            .collect(),
    }];
    if template {
        rows.push(wms_core::imports::GridRow {
            source_row: 2,
            cells: vec![
                Some("WM-EXAMPLE".into()),
                Some("J-1".into()),
                Some("RT".into()),
                Some("2026-11-20".into()),
                Some("REQ-1".into()),
                Some("Inspector".into()),
                Some("100".into()),
                Some("2026-11-21".into()),
                Some("RT-EXAMPLE".into()),
                Some("AWS D1.1".into()),
                Some("6.9".into()),
                Some("Reject".into()),
                Some("Inspector".into()),
                Some("Rejected sample only".into()),
                Some("Reject detail".into()),
            ],
        });
    } else {
        let found = crate::db::query(
            "SELECT i.weld_map_drawing_no::text AS drawing_no, i.joint_no::text AS joint_no,
                    i.method, i.request_date::text AS request_date, i.request_no,
                    COALESCE(r.inspector, i.inspector) AS inspector,
                    i.coverage_percent::text AS coverage_percent,
                    r.inspection_date::text AS inspection_date, r.report_no,
                    r.acceptance_standard, r.acceptance_clause,
                    COALESCE(r.result, 'Pending') AS result,
                    r.inspector AS result_inspector, i.notes, r.notes AS result_notes
             FROM qc_inspection i
             LEFT JOIN qc_inspection_result r ON r.id = i.result_inspection_id
             WHERE i.project_id = $1
             ORDER BY COALESCE(r.inspection_date, i.request_date), i.id",
        )
        .bind(project.id)
        .fetch_all(pool)
        .await?;
        for (index, row) in found.iter().enumerate() {
            let read = |name: &str| -> Option<String> {
                row.get::<Option<String>, _>(name)
                    .filter(|text| !text.is_empty())
            };
            rows.push(wms_core::imports::GridRow {
                source_row: index + 2,
                cells: [
                    "drawing_no",
                    "joint_no",
                    "method",
                    "request_date",
                    "request_no",
                    "inspector",
                    "coverage_percent",
                    "inspection_date",
                    "report_no",
                    "acceptance_standard",
                    "acceptance_clause",
                    "result",
                    "result_inspector",
                    "notes",
                    "result_notes",
                ]
                .iter()
                .map(|field| read(field))
                .collect(),
            });
        }
    }
    let data_rows = rows.len().saturating_sub(1) as i32;
    let grid = wms_core::imports::Grid {
        sheet_name: wms_core::imports::qc_import::SHEET.to_string(),
        rows,
    };
    let content = tokio::task::spawn_blocking(move || -> ApiResult<Vec<u8>> {
        if template {
            let inspections_style = wms_file::GridStyle {
                typed: [
                    (3, wms_file::CellKind::Date),
                    (6, wms_file::CellKind::Decimal),
                    (7, wms_file::CellKind::Date),
                ]
                .into_iter()
                .collect(),
                freeze_header: true,
                autofit: Some((12.0, 50.0)),
            };
            let defect_columns = wms_core::imports::qc_import::DEFECT_COLUMNS;
            let defect_grid = wms_core::imports::Grid {
                sheet_name: wms_core::imports::qc_import::DEFECT_SHEET.to_string(),
                rows: vec![
                    wms_core::imports::GridRow {
                        source_row: 1,
                        cells: defect_columns
                            .iter()
                            .map(|(_, header)| Some((*header).to_string()))
                            .collect(),
                    },
                    wms_core::imports::GridRow {
                        source_row: 2,
                        cells: vec![
                            Some("WM-EXAMPLE".into()),
                            Some("J-1".into()),
                            Some("RT-EXAMPLE".into()),
                            Some("Crack".into()),
                            Some("Root".into()),
                            Some("1".into()),
                            Some("12.5".into()),
                            Some("mm".into()),
                            Some("Example only".into()),
                        ],
                    },
                ],
            };
            let defect_style = wms_file::GridStyle {
                typed: [
                    (5, wms_file::CellKind::Integer),
                    (6, wms_file::CellKind::Decimal),
                ]
                .into_iter()
                .collect(),
                freeze_header: false,
                autofit: Some((12.0, 50.0)),
            };
            wms_file::write_grids_styled(&[
                (&grid.sheet_name, &grid, &inspections_style),
                (&defect_grid.sheet_name, &defect_grid, &defect_style),
            ])
            .map_err(|error| ApiError::new_internal(error.to_string()))
        } else {
            wms_file::write_grid(&grid.sheet_name, &grid)
                .map_err(|error| ApiError::new_internal(error.to_string()))
        }
    })
    .await
    .map_err(|error| ApiError::new_internal(format!("report rendering failed: {error}")))??;
    let file_name = if template {
        "qc-inspections-template.xlsx".to_string()
    } else {
        format!("qc-inspections-{}.xlsx", project.code)
    };
    let mut export = QcFileExport::register(content, file_name);
    export.row_count = data_rows;
    export.revision = chrono::Utc::now().format("%Y%m%d%H%M").to_string();
    export.discipline = "QC".to_string();
    export.template = Some(if template { "true" } else { "xlsx" }.to_string());
    Ok(export)
}

/// The filters of the QC register report, grouped so the handler signature
/// stays readable as the report grows.
pub struct QcReportQuery<'a> {
    pub format: Option<&'a str>,
    pub from: Option<NaiveDate>,
    pub to: Option<NaiveDate>,
    pub drawing_no: Option<&'a str>,
    pub joint_no: Option<&'a str>,
    pub method: Option<&'a str>,
    pub result: Option<&'a str>,
}

/// The separate Vietnamese QC register report as xlsx/pdf/docx
/// (`quality.view`), every filtered row, logged to `export_log` when the
/// capability is enabled. The format argument is validated exactly like .NET
/// before anything else, so a caller on the wrong format learns that first.
pub async fn export_report(
    pool: &PgPool,
    project: &ProjectRef,
    query: QcReportQuery<'_>,
    user: &CurrentUser,
    map: &PermissionMap,
) -> ApiResult<QcFileExport> {
    let QcReportQuery {
        format,
        from,
        to,
        drawing_no,
        joint_no,
        method,
        result,
    } = query;
    gate_view(user, map, project)?;
    let format = file_format_error(format)?;
    if let (Some(from), Some(to)) = (from, to)
        && from > to
    {
        return Err(ApiError::invalid(
            "toDate",
            "toDate cannot precede fromDate.",
        ));
    }
    let method = clean(method);
    if let Some(method) = &method
        && method_of_db(method).is_none()
    {
        return Err(ApiError::invalid(
            "method",
            "Method must be FitUp, VT, RT, UT, MT, PT, PMI, PWHT, PAUT or MTAG.",
        ));
    }
    let result = clean(result);
    if let Some(result) = &result
        && result_of_db(result).is_none()
    {
        return Err(ApiError::invalid(
            "result",
            "Result must be Pending, Accept, Reject, Repair or Rework.",
        ));
    }
    let mut connection = pool.acquire().await?;
    let evidence = evidence_rows(
        &mut connection,
        project.id,
        EvidenceQuery {
            from,
            to,
            drawing_no,
            joint_no,
            method: method.as_deref(),
            result: result.as_deref(),
        },
    )
    .await?;
    let rows = evidence
        .into_iter()
        .map(|(row, summary, decision)| {
            crate::reports::QcRow::from_live(
                row,
                summary.complete,
                summary.has_unresolved_reject_or_repair,
                summary.open_hold_count,
                decision,
            )
        })
        .collect();
    let report = crate::reports::QcReport {
        project_code: project.code.clone(),
        project_name: project.name.clone(),
        client: clean(Some(&project.client)),
        generated_at_utc: Utc::now(),
        from_date: from,
        to_date: to,
        drawing_filter: clean(drawing_no),
        joint_filter: clean(joint_no),
        method_filter: method,
        result_filter: result,
        rule_version: QualificationRangeRules::RULE_VERSION.to_string(),
        rows,
    };
    let stem = report.file_stem();
    let model = crate::reports::qc_model(report);
    crate::reports::render_blocking(format, stem, model).await
}

/// Render an APPROVED job from its immutable snapshot, never from live
/// evidence (`quality.view`) — the whole point of the snapshot is that the
/// report cannot drift from what was signed.
pub async fn export_job_report(
    pool: &PgPool,
    project: &ProjectRef,
    id: i64,
    format: Option<&str>,
    user: &CurrentUser,
    map: &PermissionMap,
) -> ApiResult<QcFileExport> {
    gate_view(user, map, project)?;
    let format = file_format_error(format)?;
    let mut conn = pool.acquire().await?;
    let job = read_job(&mut conn, project.id, id).await?;
    if job.status != "Approved" {
        return Err(ApiError::rejected_by_rule(
            "Only an approved QC job has a report snapshot.",
        ));
    }
    let joints = snapshot_of_job(&job);
    if joints.iter().all(|joint| joint.evidence.is_empty()) {
        return Err(ApiError::rejected_by_rule(
            "The approved QC job has no evidence snapshot.",
        ));
    }
    let mut rows = Vec::new();
    for joint in &joints {
        for evidence in &joint.evidence {
            rows.push(crate::reports::QcRow::from_snapshot(
                joint.weld_map_drawing_no.clone(),
                joint.joint_no.clone(),
                joint.complete,
                joint.has_unresolved_reject_or_repair,
                joint.open_hold_count,
                evidence.clone(),
            ));
        }
    }
    let generated_at = job.approved_at.unwrap_or_else(Utc::now);
    let report = crate::reports::QcReport {
        project_code: project.code.clone(),
        project_name: project.name.clone(),
        client: None,
        generated_at_utc: generated_at,
        from_date: None,
        to_date: None,
        drawing_filter: None,
        joint_filter: None,
        method_filter: None,
        result_filter: None,
        rule_version: job
            .rule_version
            .clone()
            .unwrap_or_else(|| QualificationRangeRules::RULE_VERSION.to_string()),
        rows,
    };
    let stem = report.file_stem();
    let model = crate::reports::qc_model(report);
    let mut export = crate::reports::render_blocking(format, stem, model).await?;
    // QcControlService logs the job number as the export template while the
    // discipline stays the report family ("QC"). Swapping them breaks audit
    // parity even though the downloaded bytes are identical.
    export.template = Some(format!("QCJOB-{}", job.job_no));
    export.discipline = "QC".to_string();
    Ok(export)
}

/// Shared aliases for the transactional QC import service.
pub(crate) fn method_from_db_text(value: &str) -> Option<InspectionMethod> {
    method_of_db(value)
}

pub(crate) fn clean_shared(value: Option<&str>) -> Option<String> {
    clean(value)
}

pub(crate) fn map_qc_write_error_shared(
    error: crate::db::Error,
    report_no: Option<&str>,
) -> ApiError {
    map_qc_write_error(error, report_no)
}

pub(crate) async fn audit_shared(
    tx: &mut PgConnection,
    org_id: i64,
    actor_id: i64,
    operation_id: &str,
    entity: &str,
    action: &str,
    after: Option<serde_json::Value>,
) -> ApiResult<()> {
    let after = after.unwrap_or(serde_json::Value::Null);
    let documents = crate::audit::for_row(
        entity,
        action,
        None,
        Some(&after),
        Some(actor_id),
        Some(org_id),
    )?;
    crate::audit::record(
        tx,
        crate::audit::AuditRecord {
            org_id: documents.org_id,
            project_id: documents.project_id,
            operation_id: Some(operation_id),
            entity,
            entity_id: documents.entity_id.as_deref(),
            action,
            before: None,
            after: None,
            diff: documents.diff,
            actor_id: Some(actor_id),
        },
    )
    .await
}

// ================================================================= handlers

fn require_user(user: Option<axum::Extension<CurrentUser>>) -> ApiResult<CurrentUser> {
    user.map(|axum::Extension(user)| user)
        .ok_or_else(ApiError::not_signed_in)
}

/// The project the URL names, found in the CALLER's org only — the org fence
/// every project-scoped endpoint crosses first. Cross-org, deleted and
/// never-created codes are all "no such project": a 403 here would confirm
/// the existence of something the caller may not know about.
async fn project_of(pool: &PgPool, code: &str, user: &CurrentUser) -> ApiResult<ProjectRef> {
    crate::materials::find_project_by_code(pool, code, user.org_id).await
}

/// The route's path parameters, in route order. Every id-addressed QC route
/// carries at least `{code}` plus one more parameter, and axum's `Path<String>`
/// refuses a map of MORE THAN ONE parameter ("invalid type: map"), so the
/// extractors below read the ordered list — not the last URL segment, because
/// `/inspections/{id}/defects` ends in the literal `defects` while the id is
/// the final parameter.
async fn path_params<S>(parts: &mut axum::http::request::Parts, state: &S) -> Option<Vec<String>>
where
    S: Send + Sync,
{
    axum::extract::Path::<Vec<String>>::from_request_parts(parts, state)
        .await
        .ok()
        .map(|path| path.0)
}

/// `{code}` from a route that may also carry `{tail}`, `{id}` or `{jointNo}`.
/// `ApiPath<String>` rejects a multi-parameter map with 400, which is the wrong
/// refusal for a perfectly valid route.
pub struct QcCode(pub String);

/// The `{drawingNo}/{jointNo}` pair after `{code}`. A tuple `Path` extractor
/// cannot skip the project code, and the ordered vector is the only shape axum
/// gives when more than one parameter is present.
pub struct QcJointTail(pub String, pub String);

impl<S> axum::extract::FromRequestParts<S> for QcJointTail
where
    S: Send + Sync,
{
    type Rejection = axum::response::Response;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        state: &S,
    ) -> Result<Self, Self::Rejection> {
        path_params(parts, state)
            .await
            .and_then(|params| {
                let mut iter = params.into_iter().skip(1);
                Some((iter.next()?, iter.next()?))
            })
            .map(|(drawing, joint)| Self(drawing, joint))
            .ok_or_else(|| StatusCode::NOT_FOUND.into_response())
    }
}

impl<S> axum::extract::FromRequestParts<S> for QcCode
where
    S: Send + Sync,
{
    type Rejection = axum::response::Response;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        state: &S,
    ) -> Result<Self, Self::Rejection> {
        path_params(parts, state)
            .await
            .and_then(|params| params.first().cloned())
            .map(Self)
            .ok_or_else(|| StatusCode::NOT_FOUND.into_response())
    }
}

async fn last_param<S>(parts: &mut axum::http::request::Parts, state: &S) -> Option<String>
where
    S: Send + Sync,
{
    path_params(parts, state)
        .await
        .and_then(|mut params| params.pop())
}

/// The `…/{id}:{verb}` tail of a QC action route. matchit (axum's router)
/// cannot put a static suffix in the same segment as a parameter — "Dynamic
/// suffixes are not currently supported" — so the route captures the WHOLE
/// segment (`{tail}`) and this extractor reads it apart. A non-numeric id or
/// a verb the route does not serve is the same "unknown route" 404 the .NET
/// `{id}:result` route template gives, including the empty body.
macro_rules! qc_action_tail {
    ($name:ident, $verb:literal) => {
        pub struct $name(pub i64);

        impl<S> axum::extract::FromRequestParts<S> for $name
        where
            S: Send + Sync,
        {
            type Rejection = axum::response::Response;

            async fn from_request_parts(
                parts: &mut axum::http::request::Parts,
                state: &S,
            ) -> Result<Self, Self::Rejection> {
                let Some(tail) = last_param(parts, state).await else {
                    return Err(StatusCode::NOT_FOUND.into_response());
                };
                let Some((id, verb)) = tail.split_once(':') else {
                    return Err(StatusCode::NOT_FOUND.into_response());
                };
                if verb != $verb {
                    return Err(StatusCode::NOT_FOUND.into_response());
                }
                id.parse::<i64>()
                    .map(Self)
                    .map_err(|_| StatusCode::NOT_FOUND.into_response())
            }
        }
    };
}

qc_action_tail!(QcResultTail, "result");
qc_action_tail!(QcReleaseTail, "release");
qc_action_tail!(QcQualificationTail, "qualification");
qc_action_tail!(QcApproveTail, "approve");
qc_action_tail!(QcAmendmentApplyTail, "apply");

/// The plain `{id}` tail — the defect and repair sub-routes, whose last
/// PARAMETER is the row id even when the last URL SEGMENT is the literal
/// `defects`. Same refusal as the framework's `NumericId`: an empty 404 that
/// matches the .NET `{id:long}` route constraint.
pub struct QcRawId(pub i64);

impl<S> axum::extract::FromRequestParts<S> for QcRawId
where
    S: Send + Sync,
{
    type Rejection = axum::response::Response;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        state: &S,
    ) -> Result<Self, Self::Rejection> {
        let Some(tail) = last_param(parts, state).await else {
            return Err(StatusCode::NOT_FOUND.into_response());
        };
        tail.parse::<i64>()
            .map(Self)
            .map_err(|_| StatusCode::NOT_FOUND.into_response())
    }
}

/// The one job route that serves BOTH `…/jobs/{id}` and `…/jobs/{id}:report`:
/// the same single-segment shape, so one handler dispatches on the tail.
pub struct QcJobTail {
    pub id: i64,
    pub is_report: bool,
}

impl<S> axum::extract::FromRequestParts<S> for QcJobTail
where
    S: Send + Sync,
{
    type Rejection = axum::response::Response;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        state: &S,
    ) -> Result<Self, Self::Rejection> {
        let Some(tail) = last_param(parts, state).await else {
            return Err(StatusCode::NOT_FOUND.into_response());
        };
        match tail.split_once(':') {
            None => tail
                .parse::<i64>()
                .map(|id| Self {
                    id,
                    is_report: false,
                })
                .map_err(|_| StatusCode::NOT_FOUND.into_response()),
            Some((id, "report")) => id
                .parse::<i64>()
                .map(|id| Self {
                    id,
                    is_report: true,
                })
                .map_err(|_| StatusCode::NOT_FOUND.into_response()),
            Some(_) => Err(StatusCode::NOT_FOUND.into_response()),
        }
    }
}

pub async fn list_qc_inspections(
    axum::extract::State(state): axum::extract::State<AppState>,
    QcCode(code): QcCode,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<PermissionMap>,
    ApiQuery(query): ApiQuery<QcListQuery>,
) -> ApiResult<axum::Json<QcPaged<InspectionDto>>> {
    let user = require_user(user.map(axum::Extension))?;
    let project = project_of(&state.pool, &code, &user).await?;
    list_inspections(&state.pool, &project, &query, &user, &map)
        .await
        .map(axum::Json)
}

#[derive(Debug, serde::Deserialize)]
pub struct AmendmentListQuery {
    #[serde(rename = "inspectionId", default)]
    pub inspection_id: Option<i64>,
}

pub async fn propose_qc_amendment(
    axum::extract::State(state): axum::extract::State<AppState>,
    QcCode(code): QcCode,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<PermissionMap>,
    ApiJson(request): ApiJson<CreateAmendmentRequest>,
) -> ApiResult<(
    axum::http::StatusCode,
    axum::Json<crate::materials::MutationBody<AmendmentDto>>,
)> {
    let user = require_user(user.map(axum::Extension))?;
    let project = project_of(&state.pool, &code, &user).await?;
    let data = amendment::propose(&state.pool, &project, &request, &user, &map).await?;
    Ok((
        axum::http::StatusCode::CREATED,
        axum::Json(crate::materials::MutationBody::committed(
            crate::materials::new_operation_id(),
            data,
        )),
    ))
}

pub async fn apply_qc_amendment(
    axum::extract::State(state): axum::extract::State<AppState>,
    QcCode(code): QcCode,
    QcAmendmentApplyTail(id): QcAmendmentApplyTail,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<PermissionMap>,
    ApiJson(request): ApiJson<DecideAmendmentRequest>,
) -> ApiResult<(
    axum::http::StatusCode,
    axum::Json<crate::materials::MutationBody<AmendmentDto>>,
)> {
    let user = require_user(user.map(axum::Extension))?;
    let project = project_of(&state.pool, &code, &user).await?;
    let data = amendment::apply(&state.pool, &project, id, &request, &user, &map).await?;
    Ok((
        axum::http::StatusCode::CREATED,
        axum::Json(crate::materials::MutationBody::committed(
            crate::materials::new_operation_id(),
            data,
        )),
    ))
}

pub async fn list_qc_amendments(
    axum::extract::State(state): axum::extract::State<AppState>,
    QcCode(code): QcCode,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<PermissionMap>,
    ApiQuery(query): ApiQuery<AmendmentListQuery>,
) -> ApiResult<axum::Json<Vec<AmendmentDto>>> {
    let user = require_user(user.map(axum::Extension))?;
    let project = project_of(&state.pool, &code, &user).await?;
    crate::permission_gate::ensure(&user, &map, &project.code, crate::permissions::QUALITY_VIEW)?;
    Ok(axum::Json(
        amendment::list(&state.pool, &project, query.inspection_id).await?,
    ))
}
pub async fn create_qc_inspection(
    axum::extract::State(state): axum::extract::State<AppState>,
    QcCode(code): QcCode,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<PermissionMap>,
    ApiJson(request): ApiJson<CreateInspectionRequest>,
) -> ApiResult<(
    axum::http::StatusCode,
    axum::Json<crate::materials::MutationBody<InspectionDto>>,
)> {
    let user = require_user(user.map(axum::Extension))?;
    let project = project_of(&state.pool, &code, &user).await?;
    let data = create_request(&state.pool, &project, &request, &user, &map).await?;
    Ok((
        axum::http::StatusCode::CREATED,
        axum::Json(crate::materials::MutationBody::committed(
            crate::materials::new_operation_id(),
            data,
        )),
    ))
}

pub async fn record_qc_inspection_result(
    axum::extract::State(state): axum::extract::State<AppState>,
    QcCode(code): QcCode,
    QcResultTail(id): QcResultTail,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<PermissionMap>,
    ApiJson(request): ApiJson<RecordInspectionResultRequest>,
) -> ApiResult<(
    axum::http::StatusCode,
    axum::Json<crate::materials::MutationBody<InspectionDto>>,
)> {
    let user = require_user(user.map(axum::Extension))?;
    if request.inspection_id != id {
        // The body and the URL name the same attempt, or the caller has
        // mixed two screens' state — refused before any gate so the message
        // names the mismatch, the way the .NET endpoint does.
        return Err(ApiError::invalid(
            "inspectionId",
            "Inspection id must match the URL.",
        ));
    }
    let project = project_of(&state.pool, &code, &user).await?;
    let data = record_result(&state.pool, &project, &request, &user, &map).await?;
    Ok((
        axum::http::StatusCode::CREATED,
        axum::Json(crate::materials::MutationBody::committed(
            crate::materials::new_operation_id(),
            data,
        )),
    ))
}

pub async fn record_qc_inspection_report(
    axum::extract::State(state): axum::extract::State<AppState>,
    QcCode(code): QcCode,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<PermissionMap>,
    ApiJson(request): ApiJson<RecordInspectionReportRequest>,
) -> ApiResult<(
    axum::http::StatusCode,
    axum::Json<crate::materials::MutationBody<InspectionDto>>,
)> {
    let user = require_user(user.map(axum::Extension))?;
    let project = project_of(&state.pool, &code, &user).await?;
    let data = record_report(&state.pool, &project, &request, &user, &map).await?;
    Ok((
        axum::http::StatusCode::CREATED,
        axum::Json(crate::materials::MutationBody::committed(
            crate::materials::new_operation_id(),
            data,
        )),
    ))
}

pub async fn list_qc_inspection_defects(
    axum::extract::State(state): axum::extract::State<AppState>,
    QcCode(code): QcCode,
    QcRawId(id): QcRawId,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<PermissionMap>,
) -> ApiResult<axum::Json<Vec<DefectDto>>> {
    let user = require_user(user.map(axum::Extension))?;
    let project = project_of(&state.pool, &code, &user).await?;
    list_defects(&state.pool, &project, id, &user, &map)
        .await
        .map(axum::Json)
}

pub async fn add_qc_inspection_defect(
    axum::extract::State(state): axum::extract::State<AppState>,
    QcCode(code): QcCode,
    QcRawId(id): QcRawId,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<PermissionMap>,
    ApiJson(request): ApiJson<AddDefectRequest>,
) -> ApiResult<(
    axum::http::StatusCode,
    axum::Json<crate::materials::MutationBody<DefectDto>>,
)> {
    let user = require_user(user.map(axum::Extension))?;
    if request.inspection_id != id {
        return Err(ApiError::invalid(
            "inspectionId",
            "Inspection id must match the URL.",
        ));
    }
    let project = project_of(&state.pool, &code, &user).await?;
    let data = add_defect(&state.pool, &project, &request, &user, &map).await?;
    Ok((
        axum::http::StatusCode::CREATED,
        axum::Json(crate::materials::MutationBody::committed(
            crate::materials::new_operation_id(),
            data,
        )),
    ))
}

pub async fn create_qc_repair(
    axum::extract::State(state): axum::extract::State<AppState>,
    QcCode(code): QcCode,
    QcRawId(id): QcRawId,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<PermissionMap>,
    ApiJson(request): ApiJson<CreateRepairRequest>,
) -> ApiResult<(
    axum::http::StatusCode,
    axum::Json<crate::materials::MutationBody<RepairDto>>,
)> {
    let user = require_user(user.map(axum::Extension))?;
    if request.inspection_id != id {
        return Err(ApiError::invalid(
            "inspectionId",
            "Inspection id must match the URL.",
        ));
    }
    let project = project_of(&state.pool, &code, &user).await?;
    let data = create_repair(&state.pool, &project, &request, &user, &map).await?;
    Ok((
        axum::http::StatusCode::CREATED,
        axum::Json(crate::materials::MutationBody::committed(
            crate::materials::new_operation_id(),
            data,
        )),
    ))
}

pub async fn set_qc_hold(
    axum::extract::State(state): axum::extract::State<AppState>,
    QcCode(code): QcCode,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<PermissionMap>,
    ApiJson(request): ApiJson<SetHoldRequest>,
) -> ApiResult<(
    axum::http::StatusCode,
    axum::Json<crate::materials::MutationBody<HoldDto>>,
)> {
    let user = require_user(user.map(axum::Extension))?;
    let project = project_of(&state.pool, &code, &user).await?;
    let data = set_hold(&state.pool, &project, &request, &user, &map).await?;
    Ok((
        axum::http::StatusCode::CREATED,
        axum::Json(crate::materials::MutationBody::committed(
            crate::materials::new_operation_id(),
            data,
        )),
    ))
}

pub async fn release_qc_hold(
    axum::extract::State(state): axum::extract::State<AppState>,
    QcCode(code): QcCode,
    QcReleaseTail(id): QcReleaseTail,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<PermissionMap>,
    ApiJson(request): ApiJson<ReleaseHoldRequest>,
) -> ApiResult<(
    axum::http::StatusCode,
    axum::Json<crate::materials::MutationBody<HoldDto>>,
)> {
    let user = require_user(user.map(axum::Extension))?;
    if request.hold_id != id {
        return Err(ApiError::invalid("holdId", "Hold id must match the URL."));
    }
    let project = project_of(&state.pool, &code, &user).await?;
    let data = release_hold(&state.pool, &project, &request, &user, &map).await?;
    Ok((
        axum::http::StatusCode::CREATED,
        axum::Json(crate::materials::MutationBody::committed(
            crate::materials::new_operation_id(),
            data,
        )),
    ))
}

pub async fn list_qc_holds(
    axum::extract::State(state): axum::extract::State<AppState>,
    QcCode(code): QcCode,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<PermissionMap>,
    ApiQuery(query): ApiQuery<HoldListQuery>,
) -> ApiResult<axum::Json<QcPaged<HoldDto>>> {
    let user = require_user(user.map(axum::Extension))?;
    let project = project_of(&state.pool, &code, &user).await?;
    list_holds(&state.pool, &project, &query, &user, &map)
        .await
        .map(axum::Json)
}

/// `GET /qc/orphan-joints` — evidence rows whose joint is not in the catalogue.
pub async fn list_qc_orphan_joints(
    axum::extract::State(state): axum::extract::State<AppState>,
    QcCode(code): QcCode,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<PermissionMap>,
    ApiQuery(query): ApiQuery<OrphanListQuery>,
) -> ApiResult<axum::Json<QcPaged<wms_contract::qc::OrphanJointDto>>> {
    let user = require_user(user.map(axum::Extension))?;
    let project = project_of(&state.pool, &code, &user).await?;
    list_orphan_joints(&state.pool, &project, &query, &user, &map)
        .await
        .map(axum::Json)
}

pub async fn get_joint_qc_summary(
    axum::extract::State(state): axum::extract::State<AppState>,
    QcCode(code): QcCode,
    QcJointTail(drawing_no, joint_no): QcJointTail,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<PermissionMap>,
) -> ApiResult<axum::Json<JointQcSummaryDto>> {
    let user = require_user(user.map(axum::Extension))?;
    let project = project_of(&state.pool, &code, &user).await?;
    joint_summary(&state.pool, &project, &drawing_no, &joint_no, &user, &map)
        .await
        .map(axum::Json)
}

pub async fn check_qc_repair_qualification(
    axum::extract::State(state): axum::extract::State<AppState>,
    QcCode(code): QcCode,
    QcQualificationTail(id): QcQualificationTail,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<PermissionMap>,
    ApiJson(request): ApiJson<CheckQualificationRequest>,
) -> ApiResult<axum::Json<QualificationDto>> {
    let user = require_user(user.map(axum::Extension))?;
    if request.repair_id != id {
        return Err(ApiError::invalid(
            "repairId",
            "Repair id must match the URL.",
        ));
    }
    let project = project_of(&state.pool, &code, &user).await?;
    check_qualification(&state.pool, &project, id, &request, &user, &map)
        .await
        .map(axum::Json)
}

pub async fn prepare_qc_job_approval(
    axum::extract::State(state): axum::extract::State<AppState>,
    QcCode(code): QcCode,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<PermissionMap>,
    ApiJson(request): ApiJson<CreateJobApprovalRequest>,
) -> ApiResult<(
    axum::http::StatusCode,
    axum::Json<crate::materials::MutationBody<JobApprovalDto>>,
)> {
    let user = require_user(user.map(axum::Extension))?;
    let project = project_of(&state.pool, &code, &user).await?;
    let data = prepare_job(&state.pool, &project, &request, &user, &map).await?;
    Ok((
        axum::http::StatusCode::CREATED,
        axum::Json(crate::materials::MutationBody::committed(
            crate::materials::new_operation_id(),
            data,
        )),
    ))
}

/// `GET …/qc/jobs/{tail}` serves both a job read (`{tail}` = the id) and its
/// report (`{tail}` = `{id}:report`) — the two share one segment shape, so
/// one handler dispatches on the tail the way the .NET route table does with
/// two distinct templates.
pub async fn get_qc_job_or_report(
    axum::extract::State(state): axum::extract::State<AppState>,
    ApiPath((code, _tail)): ApiPath<(String, String)>,
    tail: QcJobTail,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<PermissionMap>,
    ApiQuery(query): ApiQuery<ExportQuery>,
) -> ApiResult<axum::response::Response> {
    let user = require_user(user.map(axum::Extension))?;
    let project = project_of(&state.pool, &code, &user).await?;
    if !tail.is_report {
        let job = get_job(&state.pool, &project, tail.id, &user, &map).await?;
        return Ok((axum::http::StatusCode::OK, axum::Json(job)).into_response());
    }
    let export = export_job_report(
        &state.pool,
        &project,
        tail.id,
        query.format.as_deref(),
        &user,
        &map,
    )
    .await?;
    if state.config.enable_writes {
        record_export(&state.pool, &project, &export, &user).await?;
    }
    Ok(file_response(export))
}

async fn record_export(
    pool: &PgPool,
    project: &ProjectRef,
    export: &QcFileExport,
    user: &CurrentUser,
) -> ApiResult<()> {
    let mut tx = pool.begin().await?;
    crate::export_log::record(
        &mut tx,
        crate::export_log::ExportRecord {
            project_id: project.id,
            revision: &export.revision,
            discipline: &export.discipline,
            file_name: &export.file_name,
            row_count: export.row_count,
            template: export.template.as_deref(),
        },
        user,
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

pub async fn approve_qc_job(
    axum::extract::State(state): axum::extract::State<AppState>,
    QcCode(code): QcCode,
    QcApproveTail(id): QcApproveTail,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<PermissionMap>,
    ApiJson(request): ApiJson<ApproveJobRequest>,
) -> ApiResult<(
    axum::http::StatusCode,
    axum::Json<crate::materials::MutationBody<JobApprovalDto>>,
)> {
    let user = require_user(user.map(axum::Extension))?;
    let project = project_of(&state.pool, &code, &user).await?;
    let data = decide_job(&state.pool, &project, id, &request, &user, &map).await?;
    Ok((
        axum::http::StatusCode::CREATED,
        axum::Json(crate::materials::MutationBody::committed(
            crate::materials::new_operation_id(),
            data,
        )),
    ))
}

#[derive(Debug, serde::Deserialize)]
pub struct ExportQuery {
    #[serde(default)]
    pub format: Option<String>,
    #[serde(rename = "fromDate", default)]
    pub from_date: Option<NaiveDate>,
    #[serde(rename = "toDate", default)]
    pub to_date: Option<NaiveDate>,
    #[serde(rename = "drawingNo", default)]
    pub drawing_no: Option<String>,
    #[serde(rename = "jointNo", default)]
    pub joint_no: Option<String>,
    #[serde(default)]
    pub method: Option<String>,
    #[serde(default)]
    pub result: Option<String>,
}

#[derive(Debug, serde::Deserialize)]
pub struct TemplateQuery {
    #[serde(default)]
    pub template: bool,
}

pub async fn export_qc_inspections(
    axum::extract::State(state): axum::extract::State<AppState>,
    QcCode(code): QcCode,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<PermissionMap>,
    ApiQuery(query): ApiQuery<TemplateQuery>,
) -> ApiResult<axum::response::Response> {
    let user = require_user(user.map(axum::Extension))?;
    let project = project_of(&state.pool, &code, &user).await?;
    let export = export_register(&state.pool, &project, query.template, &user, &map).await?;
    if !query.template && state.config.enable_writes {
        record_export(&state.pool, &project, &export, &user).await?;
    }
    Ok(file_response(export))
}

pub async fn export_qc_report(
    axum::extract::State(state): axum::extract::State<AppState>,
    QcCode(code): QcCode,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<PermissionMap>,
    ApiQuery(query): ApiQuery<ExportQuery>,
) -> ApiResult<axum::response::Response> {
    let user = require_user(user.map(axum::Extension))?;
    let project = project_of(&state.pool, &code, &user).await?;
    let export = export_report(
        &state.pool,
        &project,
        QcReportQuery {
            format: query.format.as_deref(),
            from: query.from_date,
            to: query.to_date,
            drawing_no: query.drawing_no.as_deref(),
            joint_no: query.joint_no.as_deref(),
            method: query.method.as_deref(),
            result: query.result.as_deref(),
        },
        &user,
        &map,
    )
    .await?;
    if state.config.enable_writes {
        record_export(&state.pool, &project, &export, &user).await?;
    }
    Ok(file_response(export))
}

fn file_response(export: QcFileExport) -> axum::response::Response {
    use axum::http::header::{CONTENT_DISPOSITION, CONTENT_TYPE};
    // The name embeds the project code, so it goes through the shared escaper
    // instead of a raw format!: a quote or CR/LF in a code otherwise injects a
    // header parameter or fails HeaderValue and 500s every export.
    let disposition = crate::register_export::content_disposition(&export.file_name);
    (
        axum::http::StatusCode::OK,
        [
            (CONTENT_TYPE, export.content_type),
            (CONTENT_DISPOSITION, disposition.as_str()),
        ],
        export.content,
    )
        .into_response()
}

use axum::response::IntoResponse;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    #[tokio::test]
    async fn qc_write_refusals_use_the_shared_422_envelope() {
        use axum::body::to_bytes;

        let cases = [
            (
                ApiError::rejected_by_rule("No active qualification is available."),
                "rejected_by_rule",
                "No active qualification is available.",
                None,
            ),
            (
                ApiError::unique_violation(Some("reportNo"), "Report number RT-1 already exists."),
                "unique_violation",
                "Report number RT-1 already exists.",
                Some("reportNo"),
            ),
        ];
        for (error, code, message, field) in cases {
            let response = error.into_response();
            let status = response.status();
            let bytes = to_bytes(response.into_body(), 64 * 1024).await.unwrap();
            let json: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(status, axum::http::StatusCode::UNPROCESSABLE_ENTITY);
            assert_eq!(json["error"]["code"], code);
            assert_eq!(json["error"]["message"], message);
            assert_eq!(json["error"]["rowErrors"], Value::Null);
            assert_eq!(json["error"]["conflict"], Value::Null);
            match field {
                Some(name) => assert_eq!(json["error"]["fieldErrors"][name], message),
                None => assert_eq!(json["error"]["fieldErrors"], Value::Null),
            }
        }
    }

    #[test]
    fn the_wire_request_bodies_deserialize_the_contract_shape() {
        let result: RecordInspectionResultRequest = serde_json::from_value(json!({
            "inspectionId": 7, "inspectionDate": "2026-11-24",
            "reportNo": "RT-1", "result": "Reject", "inspector": "Inspector A"
        }))
        .expect("result request");
        assert_eq!(result.inspection_id, 7);
        assert_eq!(result.result, InspectionResult::Reject);

        let repair: CreateRepairRequest = serde_json::from_value(json!({
            "inspectionId": 7, "repairDate": "2026-11-25",
            "requiredReexamMethod": "RT", "thickness": 12.0
        }))
        .expect("repair request");
        assert_eq!(repair.required_reexam_method, InspectionMethod::RT);

        let hold: SetHoldRequest = serde_json::from_value(json!({
            "targetType": "Joint", "weldMapDrawingNo": "WM-1",
            "jointNo": "J-1", "reason": "Waiting for NCR"
        }))
        .expect("hold request");
        assert_eq!(hold.target_type, "Joint");
    }

    #[test]
    fn catalogue_labels_round_trip_through_the_db_spelling() {
        for method in InspectionMethod::ALL {
            assert_eq!(method_of_db(method_label(method)), Some(method));
        }
        for result in [
            InspectionResult::Pending,
            InspectionResult::Accept,
            InspectionResult::Reject,
            InspectionResult::Repair,
            InspectionResult::Rework,
        ] {
            assert_eq!(result_of_db(result_label(result)), Some(result));
        }
        assert_eq!(method_of_db("Fit-up"), None);
    }

    #[test]
    fn the_requirements_line_is_stored_after_the_human_notes() {
        let snapshot = requirement_snapshot(
            Some("SMAW"),
            Some("3G"),
            Some("S355"),
            Some(Decimal::new(12, 0)),
            None,
            Some("Backing"),
        );
        let stored = format!("reground root pass\n{snapshot}");
        assert_eq!(
            strip_job_requirements(Some(&stored)).as_deref(),
            Some("reground root pass")
        );
        // No human notes: the row stores "\n{...}", and the DTO reads null,
        // never a lone JSON object a person could be thought to have typed.
        assert_eq!(strip_job_requirements(Some(&format!("\n{snapshot}"))), None);
        assert_eq!(strip_job_requirements(None), None);

        // The stored line parses back into the job input, dated at the repair.
        let job = parse_job_requirements(
            Some(&stored),
            NaiveDate::from_ymd_opt(2026, 11, 28).unwrap(),
        );
        assert_eq!(job.process.as_deref(), Some("SMAW"));
        assert_eq!(job.position.as_deref(), Some("3G"));
        assert_eq!(job.base_material.as_deref(), Some("S355"));
        assert_eq!(job.thickness, Some(Decimal::new(12, 0)));
        assert_eq!(job.outside_diameter, None);
        assert_eq!(job.backing.as_deref(), Some("Backing"));
        assert_eq!(
            job.action_date,
            Some(NaiveDate::from_ymd_opt(2026, 11, 28).unwrap())
        );
    }

    #[test]
    fn a_hand_edited_requirements_line_reads_as_unknown() {
        let job = parse_job_requirements(
            Some("notes\n{\"process\": NOT-JSON"),
            NaiveDate::from_ymd_opt(2026, 11, 28).unwrap(),
        );
        assert_eq!(job.process, None);
        let job = parse_job_requirements(None, NaiveDate::from_ymd_opt(2026, 11, 28).unwrap());
        assert_eq!(job.process, None);
    }

    #[test]
    fn the_frozen_evidence_row_skips_nulls_and_keeps_the_decision() {
        let row = EvidenceRow {
            request_id: "QC-ABC".into(),
            weld_map_drawing_no: "WM-1".into(),
            joint_no: "J-1".into(),
            method: "RT".into(),
            request_date: NaiveDate::from_ymd_opt(2026, 11, 24).unwrap(),
            request_no: Some("R-1".into()),
            coverage_percent: Some(Decimal::new(50, 0)),
            result: "Accept".into(),
            inspection_date: Some(NaiveDate::from_ymd_opt(2026, 11, 26).unwrap()),
            report_no: Some("RT-1".into()),
            acceptance_standard: Some("AWS D1.1".into()),
            acceptance_clause: Some("6.9".into()),
            inspector: Some("QC".into()),
            defect_count: 2,
            total_defect_length: None,
            defect_unit: None,
            repair_id: None,
            welder_id: None,
            welder_name: None,
            wps_revision_id: None,
            wps_no: None,
            certificate_id: None,
        };
        let value = evidence_json(&row, "Eligible");
        assert_eq!(value["requestId"], "QC-ABC");
        assert_eq!(value["method"], "RT");
        assert_eq!(value["result"], "Accept");
        assert_eq!(value["defectCount"], 2);
        assert_eq!(value["coveragePercent"], 50);
        assert_eq!(value["qualificationDecision"], "Eligible");
        // WhenWritingNull on the .NET side: an absent field is absent, not a
        // JSON null a reader would have to interpret.
        assert!(value.get("totalDefectLength").is_none());
        assert!(value.get("repairId").is_none());
        assert!(value.get("welderName").is_none());
    }

    #[test]
    fn ids_are_server_generated_in_the_reference_shape() {
        assert_eq!(new_request_id().len(), "QC-XXXXXXXXXXXXXXXX".len());
        assert!(new_request_id().starts_with("QC-"));
        assert!(new_job_no().starts_with("QCJ-"));
        assert_ne!(new_request_id(), new_request_id());
    }

    #[test]
    fn decimal_conversions_stay_exact_for_column_scales() {
        assert_eq!(f64_of(Decimal::new(1250, 2)), 12.5);
        assert_eq!(f64_of(Decimal::new(155, 1)), 15.5);
        assert_eq!(decimal_of(12.5), Decimal::new(125, 1));
        // Beyond the 96-bit mantissa the sentinel overflows every rule cap.
        let huge = decimal_of(f64::MAX);
        assert!(huge > InspectionLifecycleRules::MAX_MEASUREMENT);
        assert!(huge > Decimal::new(100, 0));
    }

    #[test]
    fn the_qc_import_report_is_the_register_shape_the_desktop_decodes() {
        // `WmsApi::import_file` deserialises `ImportReport` for every import
        // route. The QC port answered `rows`/`createdRequests`/`createdFacts`,
        // so a SUCCESSFUL QC import surfaced as "missing field rowCount".
        let value = serde_json::to_value(ImportReport {
            row_count: 3,
            created: 2,
            updated: 1,
            warnings: vec!["kept".into()],
        })
        .expect("serialize");
        assert_eq!(value["rowCount"], 3);
        assert_eq!(value["created"], 2);
        assert_eq!(value["updated"], 1);
        assert_eq!(value["warnings"][0], "kept");
        assert!(value.get("rows").is_none());
        assert!(value.get("createdRequests").is_none());
        assert!(value.get("createdFacts").is_none());
    }
}
