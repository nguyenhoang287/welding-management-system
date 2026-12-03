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
    AddDefectRequest, ApproveJobRequest, CheckQualificationRequest, CreateInspectionRequest,
    CreateJobApprovalRequest, CreateRepairRequest, DefectDto, HoldDto, InspectionDto,
    InspectionMethod, InspectionResult, JobApprovalDto, JobApprovalEvidenceDto,
    JobApprovalSnapshotJointDto, JointQcSummaryDto, MethodSummaryDto, NewInspectionDefect,
    QualificationDto, RecordInspectionReportRequest, RecordInspectionResultRequest,
    ReleaseHoldRequest, RepairDto, SetHoldRequest,
};
use wms_core::quality::{
    InspectionDefectInput, InspectionEvidenceInput, InspectionLifecycleRules, InspectionMethods,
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

const REPAIR_SELECT: &str = "rp.id, rp.inspection_id, rp.project_id, rp.weld_map_drawing_no, \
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
                 WHERE rp.inspection_id = r.id
                   AND NOT EXISTS (SELECT 1 FROM qc_inspection ri WHERE ri.id = rp.reexam_inspection_id)
                ) AS open_repairs,
                (SELECT count(*)::int FROM qc_repair rp
                 WHERE rp.inspection_id = r.id
                   AND EXISTS (SELECT 1 FROM qc_inspection ri
                               LEFT JOIN qc_inspection_result rr ON rr.inspection_id = ri.id
                               WHERE ri.id = rp.reexam_inspection_id
                                 AND COALESCE(rr.result, 'Pending') <> 'Accept')
                ) AS pending_reexams,
                (SELECT count(*)::int FROM qc_repair rp
                 WHERE rp.inspection_id = r.id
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
    Ok(JointQcEvidence {
        inspections,
        required_methods,
        open_hold_count,
    })
}

/// The required NDT methods of one joint, read from the newest weld-map row's
/// percentage columns — `ListJointMethods`. A blank or unparsable percentage
/// is "not required", never "required with an unknown extent"; the summary
/// treats an empty required list as NOT complete (an empty checklist is not
/// evidence that nothing was required).
async fn joint_required_methods(
    executor: &mut PgConnection,
    project_id: i64,
    drawing_no: &str,
    joint_no: &str,
) -> ApiResult<Vec<String>> {
    let row = crate::db::query(
        "SELECT DISTINCT ON (m.weld_map_drawing_no, m.joint_no)
                m.utlam_percent, m.ut_percent, m.mt_percent, m.rt_percent,
                m.pt_percent, m.paut_percent, m.id
         FROM weld_map_row m
         WHERE m.project_id = $1 AND m.weld_map_drawing_no = $2::citext
           AND m.joint_no = $3::citext
         ORDER BY m.weld_map_drawing_no, m.joint_no, m.id DESC",
    )
    .bind(project_id)
    .bind(drawing_no)
    .bind(joint_no)
    .fetch_optional(&mut *executor)
    .await?;
    let Some(row) = row else {
        return Ok(Vec::new());
    };
    let required = |column: &str| -> bool {
        let text = row.get::<Option<String>, _>(column);
        parse_invariant_decimal(text.as_deref().map(|text| text.trim_end_matches('%')))
            .is_some_and(|percent| percent > Decimal::ZERO)
    };
    let mut methods = Vec::new();
    if required("utlam_percent") || required("ut_percent") {
        methods.push(InspectionMethods::UT.to_string());
    }
    if required("mt_percent") {
        methods.push(InspectionMethods::MT.to_string());
    }
    if required("rt_percent") {
        methods.push(InspectionMethods::RT.to_string());
    }
    if required("pt_percent") {
        methods.push(InspectionMethods::PT.to_string());
    }
    if required("paut_percent") {
        methods.push(InspectionMethods::PAUT.to_string());
    }
    Ok(methods)
}

/// The open holds that stop one joint: Set events without a Release, on the
/// joint itself or on the spool the joint belongs to (`extra_json.SpoolCode`
/// falling back to the piece mark). The count is what the summary and the
/// approval gate both read.
async fn joint_open_holds(
    executor: &mut PgConnection,
    project_id: i64,
    drawing_no: &str,
    joint_no: &str,
) -> ApiResult<i32> {
    let spool: Option<String> = crate::db::query(
        "SELECT COALESCE(NULLIF(extra_json->>'SpoolCode', ''), piece_mark_no::text) AS spool_code
         FROM weld_map_row
         WHERE project_id = $1 AND weld_map_drawing_no = $2::citext AND joint_no = $3::citext
         ORDER BY id DESC LIMIT 1",
    )
    .bind(project_id)
    .bind(drawing_no)
    .bind(joint_no)
    .fetch_optional(&mut *executor)
    .await?
    .and_then(|row| row.get("spool_code"));

    let holds: i64 = crate::db::query_scalar(
        "SELECT count(*)
         FROM qc_hold_event h
         LEFT JOIN qc_hold_event rel ON rel.hold_id = h.id AND rel.action = 'Release'
         WHERE h.project_id = $1 AND h.action = 'Set' AND rel.id IS NULL
           AND ((h.target_type = 'Joint' AND h.weld_map_drawing_no = $2::citext AND h.joint_no = $3::citext)
                OR (h.target_type = 'Spool' AND $4::citext IS NOT NULL AND h.spool_code = $4::citext))",
    )
    .bind(project_id)
    .bind(drawing_no)
    .bind(joint_no)
    .bind(spool)
    .fetch_one(&mut *executor)
    .await?;
    Ok(holds as i32)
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
    if let crate::db::Error::Database(ref database_error) = error {
        if database_error.is_unique_violation() {
            let constraint = database_error.constraint().unwrap_or("");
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
                "qc_repair_inspection_id_key" => {
                    return ApiError::unique_violation(
                        Some("inspectionId"),
                        "This inspection result already has a repair.",
                    );
                }
                _ => {}
            }
        }
    }
    ApiError::from(error)
}

/// One audit entry, written on the SAME transaction as its fact. The
/// documents come from the row states, so the diff cannot disagree with what
/// was stored — the redaction and structural-key rules of `audit::for_row`
/// apply unchanged. The entity/action names match the .NET QC service so the
/// trail reads the same no matter which server wrote the fact.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn audit(
    tx: &mut Transaction<'_, Postgres>,
    org_id: i64,
    actor_id: i64,
    operation_id: &str,
    entity: &str,
    action: &str,
    before: Option<serde_json::Value>,
    after: serde_json::Value,
) -> ApiResult<()> {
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
        documents.org_id,
        documents.project_id,
        Some(operation_id),
        entity,
        documents.entity_id.as_deref(),
        action,
        documents.before,
        documents.after,
        documents.diff,
        Some(actor_id),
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

fn map_job(row: crate::db::PgRow) -> JobRow {
    JobRow {
        id: row.get("id"),
        project_id: row.get("project_id"),
        job_no: row.get("job_no"),
        target_type: row.get("target_type"),
        spool_code: row.get("spool_code"),
        weld_map_drawing_no: row.get("weld_map_drawing_no"),
        joint_no: row.get("joint_no"),
        note: row.get("note"),
        status: row.get("status"),
        prepared_by: row.get("prepared_by"),
        prepared_by_name: row.get("prepared_by_name"),
        prepared_at: row.get("prepared_at"),
        approved_by: row.get("approved_by"),
        approved_by_name: row.get("approved_by_name"),
        approved_at: row.get("approved_at"),
        decision_note: row.get("decision_note"),
        rule_version: row.get("rule_version"),
        snapshot_json: row.get("snapshot_json"),
    }
}

async fn read_job(executor: &mut PgConnection, project_id: i64, id: i64) -> ApiResult<JobRow> {
    crate::db::query(&format!(
        "SELECT {JOB_SELECT} WHERE j.project_id = $1 AND j.id = $2"
    ))
    .bind(project_id)
    .bind(id)
    .fetch_optional(&mut *executor)
    .await?
    .map(map_job)
    .ok_or_else(|| ApiError::not_found("The QC job approval was not found."))
}

/// The joints one approval target covers. `Joint` names one natural key;
/// `Spool` covers every joint whose `extra_json.SpoolCode` (or piece mark)
/// matches — the same join interpretation the .NET target list applies. One
/// statement for both shapes so every parameter is bound exactly once.
async fn approval_targets(
    executor: &mut PgConnection,
    project_id: i64,
    target_type: &str,
    spool_code: Option<&str>,
    drawing_no: Option<&str>,
    joint_no: Option<&str>,
) -> ApiResult<Vec<(String, String, Option<String>)>> {
    let rows = crate::db::query(
        "SELECT DISTINCT m.weld_map_drawing_no, m.joint_no,
                COALESCE(NULLIF(m.extra_json->>'SpoolCode',''), m.piece_mark_no::text) AS spool_code
         FROM weld_map_row m
         WHERE m.project_id = $1
           AND (($5 = 'Joint' AND m.weld_map_drawing_no = $2::citext AND m.joint_no = $3::citext)
             OR ($5 = 'Spool' AND COALESCE(NULLIF(m.extra_json->>'SpoolCode',''), m.piece_mark_no::text) = $4::citext))
         ORDER BY m.weld_map_drawing_no, m.joint_no",
    )
    .bind(project_id)
    .bind(drawing_no)
    .bind(joint_no)
    .bind(spool_code)
    .bind(target_type)
    .fetch_all(&mut *executor)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| {
            (
                row.get("weld_map_drawing_no"),
                row.get("joint_no"),
                row.get("spool_code"),
            )
        })
        .collect())
}

/// Lock the target joints FOR UPDATE and confirm the map still carries every
/// one of them. DISTINCT cannot sit below FOR UPDATE, so identity is compared
/// after the lock — `LockJointsForApproval`. The weld-map rows are locked
/// before any QC row in a job decision: one lock order, so an approval and a
/// result write can never deadlock against each other.
async fn lock_joints_for_approval(
    executor: &mut PgConnection,
    project_id: i64,
    targets: &[(String, String, Option<String>)],
) -> ApiResult<bool> {
    if targets.is_empty() {
        return Ok(false);
    }
    let mut wanted: Vec<(String, String)> = Vec::new();
    for (drawing, joint, _) in targets {
        let key = (drawing.trim().to_uppercase(), joint.trim().to_uppercase());
        if !wanted.contains(&key) {
            wanted.push(key);
        }
    }
    let drawings: Vec<&str> = wanted.iter().map(|(drawing, _)| drawing.as_str()).collect();
    let joints: Vec<&str> = wanted.iter().map(|(_, joint)| joint.as_str()).collect();
    let locked = crate::db::query(
        "SELECT m.weld_map_drawing_no::text AS drawing_no, m.joint_no::text AS joint_no
         FROM weld_map_row m
         JOIN unnest($2::citext[], $3::citext[]) AS w(weld_map_drawing_no, joint_no)
           ON m.weld_map_drawing_no = w.weld_map_drawing_no AND m.joint_no = w.joint_no
         WHERE m.project_id = $1
         ORDER BY m.weld_map_drawing_no::text, m.joint_no::text
         FOR UPDATE OF m",
    )
    .bind(project_id)
    .bind(&drawings)
    .bind(&joints)
    .fetch_all(&mut *executor)
    .await?;
    let locked_keys: Vec<(String, String)> = locked
        .into_iter()
        .map(|row| {
            (
                row.get::<Option<String>, _>("drawing_no")
                    .unwrap_or_default()
                    .to_uppercase(),
                row.get::<Option<String>, _>("joint_no")
                    .unwrap_or_default()
                    .to_uppercase(),
            )
        })
        .collect();
    Ok(wanted
        .iter()
        .all(|key| locked_keys.iter().any(|locked| locked == key)))
}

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

/// Every filtered attempt, with its per-joint summary and per-repair
/// qualification decision attached. `from`/`to` bound the effective date (the
/// result's inspection date, or the request date for still-pending attempts) —
/// the same window the .NET report applies. One evidence read per joint, not
/// per row: every row of a joint shares the same summary, and a joint with
/// ten attempts must not pay ten identical hold/required-method scans.
#[allow(clippy::too_many_arguments)]
async fn evidence_rows(
    executor: &mut PgConnection,
    project_id: i64,
    from: Option<NaiveDate>,
    to: Option<NaiveDate>,
    drawing_no: Option<&str>,
    joint_no: Option<&str>,
    method: Option<&str>,
    result: Option<&str>,
) -> ApiResult<Vec<(EvidenceRow, JointQcSummaryDto, String)>> {
    let rows = crate::db::query(
        "SELECT i.request_id, i.weld_map_drawing_no, i.joint_no, i.method,
                i.request_date, i.request_no, i.coverage_percent,
                COALESCE(r.result, 'Pending') AS result, r.inspection_date, r.report_no,
                r.acceptance_standard, r.acceptance_clause,
                COALESCE(r.inspector, i.inspector) AS inspector,
                (SELECT count(*)::int FROM qc_inspection_defect d
                 WHERE d.inspection_id = r.id) AS defect_count,
                (SELECT sum(d.length) FROM qc_inspection_defect d
                 WHERE d.inspection_id = r.id) AS defect_length,
                (SELECT d.unit FROM qc_inspection_defect d
                 WHERE d.inspection_id = r.id AND d.length IS NOT NULL LIMIT 1) AS defect_unit,
                rp.id AS repair_id, rp.welder_id, w.name AS welder_name,
                rp.wps_revision_id, wd.wps_no, rp.certificate_id
         FROM qc_inspection i
         LEFT JOIN qc_inspection_result r ON r.id = i.result_inspection_id
         LEFT JOIN qc_repair rp ON rp.inspection_id = r.id
         LEFT JOIN welder w ON w.id = rp.welder_id
         LEFT JOIN wps_revision rev ON rev.id = rp.wps_revision_id
         LEFT JOIN wps_document wd ON wd.id = rev.wps_document_id
         WHERE i.project_id = $1
           AND ($2::date IS NULL OR COALESCE(r.inspection_date, i.request_date) >= $2)
           AND ($3::date IS NULL OR COALESCE(r.inspection_date, i.request_date) <= $3)
           AND ($4::citext IS NULL OR i.weld_map_drawing_no = $4::citext)
           AND ($5::citext IS NULL OR i.joint_no = $5::citext)
           AND ($6::text IS NULL OR i.method = $6)
           AND ($7::text IS NULL OR COALESCE(r.result, 'Pending') = $7)
         ORDER BY COALESCE(r.inspection_date, i.request_date), i.id",
    )
    .bind(project_id)
    .bind(from)
    .bind(to)
    .bind(drawing_no)
    .bind(joint_no)
    .bind(method)
    .bind(result)
    .fetch_all(&mut *executor)
    .await?;

    map_evidence_rows(executor, project_id, rows).await
}

/// The evidence rows one approval target covers, read in ONE statement. The
/// decision used to call the single-joint read for every joint of a spool: a
/// 50-joint spool paid 50 evidence queries plus 50 summary queries inside one
/// transaction. The targets travel as two arrays and the filter is an EXISTS
/// over `unnest`, so the number of round trips no longer grows with the spool.
async fn evidence_rows_for_targets(
    executor: &mut PgConnection,
    project_id: i64,
    targets: &[(String, String, Option<String>)],
) -> ApiResult<Vec<(EvidenceRow, JointQcSummaryDto, String)>> {
    let drawings: Vec<&str> = targets
        .iter()
        .map(|(drawing, _, _)| drawing.as_str())
        .collect();
    let joints: Vec<&str> = targets.iter().map(|(_, joint, _)| joint.as_str()).collect();
    let rows = crate::db::query(
        "SELECT i.request_id, i.weld_map_drawing_no, i.joint_no, i.method,
                i.request_date, i.request_no, i.coverage_percent,
                COALESCE(r.result, 'Pending') AS result, r.inspection_date, r.report_no,
                r.acceptance_standard, r.acceptance_clause,
                COALESCE(r.inspector, i.inspector) AS inspector,
                (SELECT count(*)::int FROM qc_inspection_defect d
                 WHERE d.inspection_id = r.id) AS defect_count,
                (SELECT sum(d.length) FROM qc_inspection_defect d
                 WHERE d.inspection_id = r.id) AS defect_length,
                (SELECT d.unit FROM qc_inspection_defect d
                 WHERE d.inspection_id = r.id AND d.length IS NOT NULL LIMIT 1) AS defect_unit,
                rp.id AS repair_id, rp.welder_id, w.name AS welder_name,
                rp.wps_revision_id, wd.wps_no, rp.certificate_id
         FROM qc_inspection i
         LEFT JOIN qc_inspection_result r ON r.id = i.result_inspection_id
         LEFT JOIN qc_repair rp ON rp.inspection_id = r.id
         LEFT JOIN welder w ON w.id = rp.welder_id
         LEFT JOIN wps_revision rev ON rev.id = rp.wps_revision_id
         LEFT JOIN wps_document wd ON wd.id = rev.wps_document_id
         WHERE i.project_id = $1
           AND EXISTS (
               SELECT 1 FROM unnest($2::citext[], $3::citext[]) AS target(drawing_no, joint_no)
               WHERE i.weld_map_drawing_no = target.drawing_no
                 AND i.joint_no = target.joint_no)
         ORDER BY COALESCE(r.inspection_date, i.request_date), i.id",
    )
    .bind(project_id)
    .bind(&drawings)
    .bind(&joints)
    .fetch_all(&mut *executor)
    .await?;
    map_evidence_rows(executor, project_id, rows).await
}

/// Shared mapper for the one-joint and many-joint evidence reads. The summary
/// and the repair qualification stay cached per joint/repair, so a joint with
/// ten attempts still pays one summary read and one qualification read.
async fn map_evidence_rows(
    executor: &mut PgConnection,
    project_id: i64,
    rows: Vec<crate::db::PgRow>,
) -> ApiResult<Vec<(EvidenceRow, JointQcSummaryDto, String)>> {
    let mut summaries: BTreeMap<(String, String), JointQcSummaryDto> = BTreeMap::new();
    let mut decisions: BTreeMap<i64, String> = BTreeMap::new();
    let mut evidence = Vec::with_capacity(rows.len());
    for row in rows {
        let drawing: String = row.get("weld_map_drawing_no");
        let joint: String = row.get("joint_no");
        let key = (drawing.clone(), joint.clone());
        let summary = match summaries.get(&key) {
            Some(existing) => existing.clone(),
            None => {
                let derived = InspectionLifecycleRules::summarize(Some(
                    &joint_evidence(&mut *executor, project_id, &drawing, &joint).await?,
                ));
                let dto = summary_dto(&drawing, &joint, derived)?;
                summaries.insert(key, dto.clone());
                dto
            }
        };
        let repair_id: Option<i64> = row.get("repair_id");
        let decision = match repair_id {
            Some(repair_id) => match decisions.get(&repair_id) {
                Some(cached) => cached.clone(),
                None => {
                    let label =
                        match repair_qualification(&mut *executor, project_id, repair_id).await? {
                            Some(repair) => decision_label(
                                QualificationRangeRules::judgement(
                                    Some(&repair.job_requirements()),
                                    Some(&repair.to_range()),
                                )
                                .decision,
                            ),
                            None => decision_label(QualificationDecision::NotJudged),
                        };
                    decisions.insert(repair_id, label.to_string());
                    label.to_string()
                }
            },
            None => decision_label(QualificationDecision::NotJudged).to_string(),
        };
        let report = EvidenceRow {
            request_id: row.get("request_id"),
            weld_map_drawing_no: drawing,
            joint_no: joint,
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
            defect_count: row.get("defect_count"),
            total_defect_length: row.get("defect_length"),
            defect_unit: row.get("defect_unit"),
            repair_id,
            welder_id: row.get("welder_id"),
            welder_name: row.get("welder_name"),
            wps_revision_id: row.get("wps_revision_id"),
            wps_no: row.get("wps_no"),
            certificate_id: row.get("certificate_id"),
        };
        evidence.push((report, summary, decision));
    }
    Ok(evidence)
}

/// The qualification document beside one repair — the row, its WPS revision
/// and its certificate in one read (`GetRepairQualification`). The stored
/// requirements line is parsed in Rust rather than with the SQL
/// `regexp_replace`: both servers take everything after the LAST
/// `\n{"process"` marker, and a hand-edited row just means NotJudged.
async fn repair_qualification(
    executor: &mut PgConnection,
    project_id: i64,
    repair_id: i64,
) -> ApiResult<Option<QualificationRow>> {
    let row = crate::db::query(
        "SELECT rp.id, rp.weld_map_drawing_no, rp.joint_no, rp.repair_date,
                rp.welder_id, rp.wps_revision_id, rp.certificate_id, rp.notes,
                rev.process AS wps_process, rev.\"position\" AS wps_position,
                rev.base_material AS wps_base_material,
                rev.thickness_range AS wps_thickness, rev.od_range AS wps_od,
                rev.backing AS wps_backing, rev.status AS wps_status,
                c.process AS cert_process, c.\"position\" AS cert_position,
                c.base_metal AS cert_material, c.thickness_range AS cert_thickness,
                c.od_range AS cert_od, c.backing AS cert_backing,
                c.date_of_test AS cert_issued, c.valid_until AS cert_valid
         FROM qc_repair rp
         LEFT JOIN wps_revision rev ON rev.id = rp.wps_revision_id AND rev.deleted_at IS NULL
         LEFT JOIN certificate c ON c.id = rp.certificate_id AND c.deleted_at IS NULL
         WHERE rp.project_id = $1 AND rp.id = $2",
    )
    .bind(project_id)
    .bind(repair_id)
    .fetch_optional(&mut *executor)
    .await?;
    Ok(row.map(map_qualification))
}

/// The qualification document for the references a repair REQUEST carries —
/// the write gate reads the row that welder + WPS + certificate would produce
/// at the repair date (`GetQualificationForReferences`). No matching triple
/// means no qualification, and the rules answer NotJudged.
async fn qualification_for_references(
    executor: &mut PgConnection,
    project_id: i64,
    welder_id: i64,
    wps_revision_id: i64,
    certificate_id: i64,
) -> ApiResult<Option<QualificationRangeInput>> {
    // The repair row does not exist yet at this gate, so it cannot be part of
    // the lookup. The triple `wps + certificate + welder` IS the qualification
    // document the proposed repair would rely on.
    let row = crate::db::query(
        "SELECT rev.process AS wps_process, rev.\"position\" AS wps_position,
                rev.base_material AS wps_base_material,
                rev.thickness_range AS wps_thickness, rev.od_range AS wps_od,
                rev.backing AS wps_backing, rev.status AS wps_status,
                c.process AS cert_process, c.\"position\" AS cert_position,
                c.base_metal AS cert_material, c.thickness_range AS cert_thickness,
                c.od_range AS cert_od, c.backing AS cert_backing,
                c.date_of_test AS cert_issued, c.valid_until AS cert_valid
         FROM wps_revision rev
         JOIN wps_document d ON d.id = rev.wps_document_id
         JOIN certificate c ON c.id = $4
         JOIN welder w ON w.id = $2
         WHERE rev.id = $3 AND rev.project_id = $1 AND rev.deleted_at IS NULL
           AND d.project_id = $1 AND d.deleted_at IS NULL
           AND c.deleted_at IS NULL AND c.welder_id = w.id
         LIMIT 1",
    )
    .bind(project_id)
    .bind(welder_id)
    .bind(wps_revision_id)
    .bind(certificate_id)
    .fetch_optional(&mut *executor)
    .await?;
    Ok(row.map(|row| QualificationRangeInput {
        process: row
            .get::<Option<String>, _>("cert_process")
            .or_else(|| row.get("wps_process")),
        position: row
            .get::<Option<String>, _>("cert_position")
            .or_else(|| row.get("wps_position")),
        base_material: row
            .get::<Option<String>, _>("cert_material")
            .or_else(|| row.get("wps_base_material")),
        thickness_range: row
            .get::<Option<String>, _>("cert_thickness")
            .or_else(|| row.get("wps_thickness")),
        outside_diameter_range: row
            .get::<Option<String>, _>("cert_od")
            .or_else(|| row.get("wps_od")),
        backing: row
            .get::<Option<String>, _>("cert_backing")
            .or_else(|| row.get("wps_backing")),
        issued_date: row.get("cert_issued"),
        valid_until: row.get("cert_valid"),
        wps_status: row.get("wps_status"),
    }))
}

/// The approval snapshot a job reads back: joints with their frozen summary
/// and their embedded evidence. Written shape: a JSON array, each joint
/// carrying its `evidence` — what `DecideJobApproval` stores and what the
/// 0019 database guard requires (a non-empty array for an approval). A
/// top-level `evidence` block keyed by joint is tolerated for reads, the way
/// `QcControlService.ToDto` tolerates it.
fn snapshot_of_job(row: &JobRow) -> Vec<JobApprovalSnapshotJointDto> {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&row.snapshot_json) else {
        // A historical snapshot must remain readable as a record even if a
        // hand-edited row cannot be decoded — the same tolerance
        // `QcControlService.ToDto` shows on JsonException.
        return Vec::new();
    };
    let (joints, shared_evidence) = match &value {
        serde_json::Value::Array(joints) => (joints.as_slice(), None),
        serde_json::Value::Object(root) => {
            let joints = root.get("joints").and_then(serde_json::Value::as_array);
            let evidence = root.get("evidence").and_then(serde_json::Value::as_array);
            match joints {
                Some(joints) => (joints.as_slice(), evidence),
                None => return Vec::new(),
            }
        }
        _ => return Vec::new(),
    };

    joints
        .iter()
        .filter_map(|joint| {
            let drawing = joint.get("weldMapDrawingNo")?.as_str()?.to_string();
            let joint_no = joint.get("jointNo")?.as_str()?.to_string();
            let methods = joint
                .get("methods")
                .and_then(serde_json::Value::as_array)
                .map(|methods| {
                    methods
                        .iter()
                        // Same tolerance as the evidence rows: a snapshot
                        // line whose method string the catalogue does not
                        // know (a hand-edited row) is skipped, never typed
                        // into something it is not.
                        .filter_map(|method| {
                            let label = method_of_db(method.get("method")?.as_str()?)?;
                            Some(MethodSummaryDto {
                                method: label,
                                required: method
                                    .get("required")
                                    .and_then(serde_json::Value::as_bool)
                                    .unwrap_or(false),
                                complete: method
                                    .get("complete")
                                    .and_then(serde_json::Value::as_bool)
                                    .unwrap_or(false),
                                pending: method
                                    .get("pending")
                                    .and_then(serde_json::Value::as_bool)
                                    .unwrap_or(false),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            // Evidence may be embedded in the joint (the shape this server
            // writes) or carried once at the top level (a shape the client
            // readers accept); either way the rows match the joint key.
            let evidence = joint
                .get("evidence")
                .and_then(serde_json::Value::as_array)
                .map(|rows| rows.as_slice())
                .or(shared_evidence.map(Vec::as_slice))
                .unwrap_or(&[])
                .iter()
                .filter(|evidence| {
                    let same = |key: &str, expected: &str| {
                        evidence
                            .get(key)
                            .and_then(serde_json::Value::as_str)
                            .is_some_and(|value| value.eq_ignore_ascii_case(expected))
                    };
                    same("weldMapDrawingNo", &drawing) && same("jointNo", &joint_no)
                })
                .filter_map(evidence_dto)
                .collect();
            Some(JobApprovalSnapshotJointDto {
                weld_map_drawing_no: drawing,
                joint_no,
                spool_code: joint
                    .get("spoolCode")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string),
                complete: joint
                    .get("complete")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false),
                has_unresolved_reject_or_repair: joint
                    .get("hasUnresolvedRejectOrRepair")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false),
                open_hold_count: joint
                    .get("openHoldCount")
                    .and_then(serde_json::Value::as_i64)
                    .unwrap_or_default() as i32,
                methods,
                evidence,
            })
        })
        .collect()
}

/// One frozen evidence row out of the snapshot document. A row whose method
/// or result is outside the catalogue cannot be typed — skipped with a log
/// line rather than failing the whole read, because a historical snapshot is
/// a record first and a typed DTO second.
fn evidence_dto(row: &serde_json::Value) -> Option<JobApprovalEvidenceDto> {
    let text = |key: &str| -> Option<String> {
        row.get(key)
            .and_then(serde_json::Value::as_str)
            .map(str::to_string)
    };
    let date = |key: &str| -> Option<NaiveDate> {
        row.get(key)
            .and_then(serde_json::Value::as_str)
            .and_then(|value| NaiveDate::parse_from_str(value, "%Y-%m-%d").ok())
    };
    let number = |key: &str| -> Option<f64> {
        row.get(key)
            .and_then(serde_json::Value::as_f64)
            .or_else(|| {
                row.get(key)
                    .and_then(serde_json::Value::as_str)
                    .and_then(|value| value.parse().ok())
            })
    };
    let decimal = |key: &str| -> Option<Decimal> {
        row.get(key).and_then(|value| match value {
            serde_json::Value::Number(number) => number.to_string().parse().ok(),
            serde_json::Value::String(text) => text.parse().ok(),
            _ => None,
        })
    };
    let integer = |key: &str| -> Option<i64> {
        row.get(key)
            .and_then(serde_json::Value::as_i64)
            .or_else(|| {
                row.get(key)
                    .and_then(serde_json::Value::as_str)
                    .and_then(|value| value.parse().ok())
            })
    };
    let method = text("method").and_then(|value| method_of_db(&value))?;
    let result = text("result").and_then(|value| result_of_db(&value))?;
    Some(JobApprovalEvidenceDto {
        request_id: text("requestId").unwrap_or_default(),
        method,
        request_date: date("requestDate")?,
        result,
        request_no: text("requestNo"),
        coverage_percent: decimal("coveragePercent"),
        inspection_date: date("inspectionDate"),
        report_no: text("reportNo"),
        acceptance_standard: text("acceptanceStandard"),
        acceptance_clause: text("acceptanceClause"),
        inspector: text("inspector"),
        defect_count: integer("defectCount").unwrap_or_default() as i32,
        total_defect_length: number("totalDefectLength"),
        defect_unit: text("defectUnit"),
        qualification_decision: text("qualificationDecision")
            .unwrap_or_else(|| decision_label(QualificationDecision::NotJudged).to_string()),
        qualification_rule_version: text("qualificationRuleVersion")
            .unwrap_or_else(|| QualificationRangeRules::RULE_VERSION.to_string()),
        repair_id: integer("repairId"),
        welder_id: integer("welderId"),
        welder_name: text("welderName"),
        wps_revision_id: integer("wpsRevisionId"),
        wps_no: text("wpsNo"),
        certificate_id: integer("certificateId"),
    })
}

fn to_job_dto(row: &JobRow) -> JobApprovalDto {
    JobApprovalDto {
        id: row.id,
        project_id: row.project_id,
        job_no: row.job_no.clone(),
        target_type: row.target_type.clone(),
        spool_code: row.spool_code.clone(),
        weld_map_drawing_no: row.weld_map_drawing_no.clone(),
        joint_no: row.joint_no.clone(),
        note: row.note.clone(),
        status: row.status.clone(),
        prepared_by: row.prepared_by,
        prepared_by_name: row.prepared_by_name.clone(),
        prepared_at: row.prepared_at,
        approved_by: row.approved_by,
        approved_by_name: row.approved_by_name.clone(),
        approved_at: row.approved_at,
        decision_note: row.decision_note.clone(),
        rule_version: row.rule_version.clone(),
        snapshot: snapshot_of_job(row),
    }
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

/// List inspection attempts for one project, newest first (`quality.view`).
pub async fn list_inspections(
    pool: &PgPool,
    project: &ProjectRef,
    query: &QcListQuery,
    user: &CurrentUser,
    map: &PermissionMap,
) -> ApiResult<QcPaged<InspectionDto>> {
    gate_view(user, map, project)?;
    let (page, size) = query.window();
    let drawing = clean(query.drawing_no.as_deref());
    let joint = clean(query.joint_no.as_deref());
    let method = clean(query.method.as_deref());
    let result = clean(query.result.as_deref());

    let total: i64 = crate::db::query_scalar(
        "SELECT count(*) FROM qc_inspection i
         LEFT JOIN qc_inspection_result r ON r.id = i.result_inspection_id
         WHERE i.project_id = $1
           AND ($2::citext IS NULL OR i.weld_map_drawing_no = $2::citext)
           AND ($3::citext IS NULL OR i.joint_no = $3::citext)
           AND ($4::text IS NULL OR i.method = $4)
           AND ($5::text IS NULL OR COALESCE(r.result, 'Pending') = $5)",
    )
    .bind(project.id)
    .bind(&drawing)
    .bind(&joint)
    .bind(&method)
    .bind(&result)
    .fetch_one(pool)
    .await?;

    let rows = crate::db::query(&format!(
        "SELECT {INSPECTION_SELECT}
         WHERE i.project_id = $1
           AND ($2::citext IS NULL OR i.weld_map_drawing_no = $2::citext)
           AND ($3::citext IS NULL OR i.joint_no = $3::citext)
           AND ($4::text IS NULL OR i.method = $4)
           AND ($5::text IS NULL OR COALESCE(r.result, 'Pending') = $5)
         ORDER BY i.id DESC LIMIT $6 OFFSET $7"
    ))
    .bind(project.id)
    .bind(&drawing)
    .bind(&joint)
    .bind(&method)
    .bind(&result)
    .bind(size as i64)
    .bind(query.offset())
    .fetch_all(pool)
    .await?;

    let mut items = Vec::with_capacity(rows.len());
    for row in rows {
        items.push(to_inspection_dto(&map_inspection(row))?);
    }
    Ok(QcPaged::new(items, total, page, size))
}

/// Open one inspection attempt (`quality.edit`, 201 on commit). With
/// `reexamRepairId` the request becomes a repair's required re-examination:
/// the repair is locked, its joint and required method are matched, the
/// re-exam date may not precede the repair, and one repair can only ever have
/// one re-exam request (0017's unique index is the backstop).
pub async fn create_request(
    pool: &PgPool,
    project: &ProjectRef,
    request: &CreateInspectionRequest,
    user: &CurrentUser,
    map: &PermissionMap,
) -> ApiResult<InspectionDto> {
    gate_edit(user, map, project)?;
    let drawing = request.weld_map_drawing_no.trim().to_string();
    let joint = request.joint_no.trim().to_string();
    let input = InspectionRequestInput {
        weld_map_drawing_no: Some(drawing.clone()),
        joint_no: Some(joint.clone()),
        method: Some(method_label(request.method).to_string()),
        request_date: Some(request.request_date),
        request_no: request.request_no.clone(),
        inspector: request.inspector.clone(),
        coverage_percent: request.coverage_percent.map(decimal_of),
        notes: request.notes.clone(),
    };
    let errors = InspectionLifecycleRules::validate_request(Some(&input));
    if !errors.is_empty() {
        return Err(ApiError::validation(errors));
    }

    let mut tx = pool.begin().await?;
    let row = match request.reexam_repair_id {
        None => {
            require_joint(&mut *tx, project.id, &drawing, &joint).await?;
            insert_request(
                &mut *tx, project.id, &drawing, &joint, request, user.id, None,
            )
            .await?
        }
        Some(repair_id) => {
            if repair_id < 1 {
                return Err(ApiError::invalid(
                    "reexamRepairId",
                    "Re-exam repair is invalid.",
                ));
            }
            // The repair is the authority: the re-exam must name ITS joint,
            // ITS required method, and arrive not before its date.
            let repair = lock_repair(&mut *tx, project.id, repair_id).await?;
            if let Some(message) = InspectionLifecycleRules::can_record_reexam(
                request.request_date,
                repair.repair_date,
            )
            .into_iter()
            .next()
            {
                return Err(ApiError::rejected_by_rule(message));
            }
            if !repair
                .required_reexam_method
                .eq_ignore_ascii_case(method_label(request.method))
            {
                return Err(ApiError::rejected_by_rule(format!(
                    "The repair requires re-examination by {}.",
                    repair.required_reexam_method
                )));
            }
            if !repair.weld_map_drawing_no.eq_ignore_ascii_case(&drawing)
                || !repair.joint_no.eq_ignore_ascii_case(&joint)
            {
                return Err(ApiError::rejected_by_rule(
                    "The re-exam must name the same joint as the repair.",
                ));
            }
            if repair.reexam_inspection_id.is_some() {
                return Err(ApiError::rejected_by_rule(
                    "This repair already has a re-exam request.",
                ));
            }
            require_joint(
                &mut *tx,
                project.id,
                &repair.weld_map_drawing_no,
                &repair.joint_no,
            )
            .await?;
            insert_request(
                &mut *tx,
                project.id,
                &repair.weld_map_drawing_no,
                &repair.joint_no,
                request,
                user.id,
                Some(repair.id),
            )
            .await?
        }
    };
    let after = read_inspection(&mut *tx, project.id, row).await?;
    let (entity, action) = match request.reexam_repair_id {
        None => ("qc_inspection", "Created"),
        Some(_) => ("qc_inspection", "ReexamRequested"),
    };
    let operation_id = crate::materials::new_operation_id();
    audit(
        &mut tx,
        project.org_id,
        user.id,
        &operation_id,
        entity,
        action,
        None,
        inspection_document(&after),
    )
    .await?;
    tx.commit().await?;
    to_inspection_dto(&after)
}

pub(crate) async fn insert_request(
    tx: &mut PgConnection,
    project_id: i64,
    drawing_no: &str,
    joint_no: &str,
    request: &CreateInspectionRequest,
    actor_id: i64,
    repair_id: Option<i64>,
) -> ApiResult<i64> {
    let row = crate::db::query(
        "INSERT INTO qc_inspection (request_id, project_id, weld_map_drawing_no, joint_no,
                method, request_date, request_no, inspector, coverage_percent, repair_id, notes,
                created_by)
         VALUES ($1, $2, $3::citext, $4::citext, $5, $6, $7, $8, $9, $10, $11, $12)
         RETURNING id",
    )
    .bind(new_request_id())
    .bind(project_id)
    .bind(drawing_no)
    .bind(joint_no)
    .bind(method_label(request.method))
    .bind(request.request_date)
    .bind(clean(request.request_no.as_deref()))
    .bind(clean(request.inspector.as_deref()))
    .bind(request.coverage_percent.map(decimal_of))
    .bind(repair_id)
    .bind(clean(request.notes.as_deref()))
    .bind(actor_id)
    .fetch_one(&mut *tx)
    .await?;
    Ok(row.get("id"))
}

/// Append the outcome of an open attempt (`quality.edit`, 201 on commit).
/// Accept must carry its report number, standard and clause; every other
/// verdict leaves the evidence open. The report number is unique per project
/// — compared the way the 0020 index keys it, and enforced by the index for
/// the race the pre-check cannot cover. Linking is the ONLY mutation: a
/// NULL → fact-id transition inside this transaction, which the append-only
/// triggers accept and nothing else does.
pub async fn record_result(
    pool: &PgPool,
    project: &ProjectRef,
    request: &RecordInspectionResultRequest,
    user: &CurrentUser,
    map: &PermissionMap,
) -> ApiResult<InspectionDto> {
    gate_edit(user, map, project)?;
    let input = InspectionResultInput {
        inspection_id: Some(request.inspection_id),
        inspection_date: Some(request.inspection_date),
        report_no: request.report_no.clone(),
        acceptance_standard: request.acceptance_standard.clone(),
        acceptance_clause: request.acceptance_clause.clone(),
        result: Some(result_label(request.result).to_string()),
        inspector: request.inspector.clone(),
        notes: request.notes.clone(),
    };
    let errors = InspectionLifecycleRules::validate_result(Some(&input));
    if !errors.is_empty() {
        return Err(ApiError::validation(errors));
    }

    let mut tx = pool.begin().await?;
    let inspection = lock_inspection(&mut *tx, project.id, request.inspection_id).await?;
    if let Some(message) = InspectionLifecycleRules::can_record_result(
        &input,
        inspection.request_date,
        inspection.result_inspection_id.is_some(),
    )
    .into_iter()
    .next()
    {
        return Err(ApiError::rejected_by_rule(message));
    }

    // A re-exam closes a repair: the repair's own once-guard and chronology
    // apply again here, because the request was opened before the result
    // arrived and could name a repair that has since been closed elsewhere.
    if let Some(repair_id) = inspection.repair_id {
        let repair = lock_repair(&mut *tx, project.id, repair_id).await?;
        if repair.reexam_inspection_id.is_some() {
            return Err(ApiError::rejected_by_rule(
                "This repair already has a re-exam result.",
            ));
        }
        if let Some(message) =
            InspectionLifecycleRules::can_record_reexam(request.inspection_date, repair.repair_date)
                .into_iter()
                .next()
        {
            return Err(ApiError::rejected_by_rule(message));
        }
        if !repair
            .required_reexam_method
            .eq_ignore_ascii_case(&inspection.method)
        {
            return Err(ApiError::rejected_by_rule(format!(
                "The repair requires re-examination by {}.",
                repair.required_reexam_method
            )));
        }
    }

    let report_no = InspectionLifecycleRules::normalize_report_no(request.report_no.as_deref())
        .map(str::to_string);
    if let Some(report_no) = report_no.as_deref() {
        if let Some(owner) = find_report_owner(&mut *tx, project.id, report_no).await? {
            return Err(ApiError::unique_violation(
                Some("reportNo"),
                format!("Report number '{report_no}' already belongs to inspection {owner}."),
            ));
        }
    }

    let result_row = crate::db::query(
        "INSERT INTO qc_inspection_result (inspection_id, project_id, weld_map_drawing_no,
                joint_no, inspection_date, report_no, acceptance_standard, acceptance_clause,
                result, inspector, notes, reexamines_repair_id, created_by)
         VALUES ($1, $2, $3::citext, $4::citext, $5, $6, $7, $8, $9, $10, $11, $12, $13)
         RETURNING id",
    )
    .bind(inspection.id)
    .bind(project.id)
    .bind(&inspection.weld_map_drawing_no)
    .bind(&inspection.joint_no)
    .bind(request.inspection_date)
    .bind(&report_no)
    .bind(clean(request.acceptance_standard.as_deref()))
    .bind(clean(request.acceptance_clause.as_deref()))
    .bind(result_label(request.result))
    .bind(clean(request.inspector.as_deref()))
    .bind(clean(request.notes.as_deref()))
    .bind(inspection.repair_id)
    .bind(user.id)
    .fetch_one(&mut *tx)
    .await
    .map_err(|error| map_qc_write_error(error, report_no.as_deref()))?;
    let result_id: i64 = result_row.get("id");

    let linked = crate::db::query(
        "UPDATE qc_inspection SET result_inspection_id = $1
         WHERE id = $2 AND result_inspection_id IS NULL",
    )
    .bind(result_id)
    .bind(inspection.id)
    .execute(&mut *tx)
    .await?;
    if linked.rows_affected() != 1 {
        return Err(ApiError::new_internal(
            "The inspection result link could not be recorded.",
        ));
    }
    if let Some(repair_id) = inspection.repair_id {
        let linked = crate::db::query(
            "UPDATE qc_repair SET reexam_inspection_id = $1
             WHERE id = $2 AND reexam_inspection_id IS NULL",
        )
        .bind(inspection.id)
        .bind(repair_id)
        .execute(&mut *tx)
        .await?;
        if linked.rows_affected() != 1 {
            return Err(ApiError::new_internal(
                "The repair re-exam link could not be recorded.",
            ));
        }
    }

    let after = read_inspection(&mut *tx, project.id, inspection.id).await?;
    let operation_id = crate::materials::new_operation_id();
    audit(
        &mut tx,
        project.org_id,
        user.id,
        &operation_id,
        "qc_inspection_result",
        "Created",
        None,
        inspection_document(&after),
    )
    .await?;
    tx.commit().await?;
    to_inspection_dto(&after)
}

/// Record one NDT report for a joint in one call. The open attempt for that
/// method is reused when it exists; otherwise a request is opened first. A
/// report number already stored for the same joint/method is replayed so a
/// retried save cannot create a second result; the same number on another
/// joint/method is the normal 422 unique violation. Defects are appended to
/// the result and deduplicated by their full shape, which makes the retry
/// after a partial failure safe.
pub async fn record_report(
    pool: &PgPool,
    project: &ProjectRef,
    request: &RecordInspectionReportRequest,
    user: &CurrentUser,
    map: &PermissionMap,
) -> ApiResult<InspectionDto> {
    gate_edit(user, map, project)?;
    let drawing = request.weld_map_drawing_no.trim().to_string();
    let joint = request.joint_no.trim().to_string();
    if drawing.is_empty() {
        return Err(ApiError::invalid(
            "weldMapDrawingNo",
            "Drawing is required.",
        ));
    }
    if joint.is_empty() {
        return Err(ApiError::invalid("jointNo", "Joint is required."));
    }
    if !matches!(
        request.method,
        InspectionMethod::UT
            | InspectionMethod::PAUT
            | InspectionMethod::RT
            | InspectionMethod::MT
            | InspectionMethod::PT
            | InspectionMethod::MTAG
    ) {
        return Err(ApiError::invalid(
            "method",
            "NDT reports use UT, PAUT, RT, MT, PT or MTAG.",
        ));
    }
    let input = InspectionResultInput {
        inspection_id: None,
        inspection_date: Some(request.inspection_date),
        report_no: request.report_no.clone(),
        acceptance_standard: request.acceptance_standard.clone(),
        acceptance_clause: request.acceptance_clause.clone(),
        result: Some(result_label(request.result).to_string()),
        inspector: request.inspector.clone(),
        notes: request.notes.clone(),
    };
    let errors = InspectionLifecycleRules::validate_result(Some(&input));
    if !errors.is_empty() {
        return Err(ApiError::validation(errors));
    }
    for defect in &request.defects {
        let errors = InspectionLifecycleRules::validate_defect(Some(&InspectionDefectInput {
            inspection_id: None,
            defect_type: Some(defect.defect_type.clone()),
            location: Some(defect.location.clone()),
            size: defect.size.map(decimal_of),
            length: defect.length.map(decimal_of),
            unit: defect.unit.clone(),
            notes: defect.notes.clone(),
        }));
        if !errors.is_empty() {
            return Err(ApiError::validation(errors));
        }
    }

    if let Some(report_no) =
        InspectionLifecycleRules::normalize_report_no(request.report_no.as_deref())
    {
        if let Some(existing) = read_inspection_by_report(pool, project.id, report_no).await? {
            if !existing.weld_map_drawing_no.eq_ignore_ascii_case(&drawing)
                || !existing.joint_no.eq_ignore_ascii_case(&joint)
                || !existing
                    .method
                    .eq_ignore_ascii_case(method_label(request.method))
            {
                return Err(ApiError::unique_violation(
                    Some("reportNo"),
                    format!(
                        "Report number '{report_no}' already belongs to inspection {}.",
                        existing.id
                    ),
                ));
            }
            append_report_defects(
                pool,
                project,
                existing.id,
                existing.result_inspection_id,
                &request.defects,
                user,
                map,
            )
            .await?;
            return to_inspection_dto(&existing);
        }
    }

    let pending: Option<i64> = crate::db::query_scalar(
        "SELECT id FROM qc_inspection
         WHERE project_id = $1 AND weld_map_drawing_no = $2::citext
           AND joint_no = $3::citext AND method = $4
           AND result_inspection_id IS NULL
         ORDER BY id DESC LIMIT 1",
    )
    .bind(project.id)
    .bind(&drawing)
    .bind(&joint)
    .bind(method_label(request.method))
    .fetch_optional(pool)
    .await?;
    let inspection_id = match pending {
        Some(id) => id,
        None => {
            let create = CreateInspectionRequest {
                weld_map_drawing_no: drawing,
                joint_no: joint,
                method: request.method,
                request_date: request.request_date.unwrap_or(request.inspection_date),
                request_no: request.request_no.clone(),
                inspector: request.inspector.clone(),
                coverage_percent: request.coverage_percent,
                reexam_repair_id: None,
                notes: None,
            };
            create_request(pool, project, &create, user, map).await?.id
        }
    };

    let result = record_result(
        pool,
        project,
        &RecordInspectionResultRequest {
            inspection_id,
            inspection_date: request.inspection_date,
            report_no: request.report_no.clone(),
            acceptance_standard: request.acceptance_standard.clone(),
            acceptance_clause: request.acceptance_clause.clone(),
            result: request.result,
            inspector: request.inspector.clone(),
            notes: request.notes.clone(),
        },
        user,
        map,
    )
    .await?;
    append_report_defects(
        pool,
        project,
        result.id,
        result.result_inspection_id,
        &request.defects,
        user,
        map,
    )
    .await?;
    Ok(result)
}

async fn read_inspection_by_report(
    pool: &PgPool,
    project_id: i64,
    report_no: &str,
) -> ApiResult<Option<InspectionRow>> {
    let id: Option<i64> = crate::db::query_scalar(
        "SELECT i.id
         FROM qc_inspection_result r
         JOIN qc_inspection i ON i.id = r.inspection_id
         WHERE r.project_id = $1
           AND r.report_no IS NOT NULL AND btrim(r.report_no) <> ''
           AND lower(btrim(r.report_no)) = lower(btrim($2::text))
         ORDER BY r.id LIMIT 1",
    )
    .bind(project_id)
    .bind(report_no)
    .fetch_optional(pool)
    .await?;
    let Some(id) = id else {
        return Ok(None);
    };
    let mut conn = pool.acquire().await?;
    read_inspection(&mut conn, project_id, id).await.map(Some)
}

async fn append_report_defects(
    pool: &PgPool,
    project: &ProjectRef,
    inspection_id: i64,
    result_id: Option<i64>,
    defects: &[NewInspectionDefect],
    user: &CurrentUser,
    map: &PermissionMap,
) -> ApiResult<()> {
    if defects.is_empty() {
        return Ok(());
    }
    let Some(result_id) = result_id else {
        return Err(ApiError::rejected_by_rule(
            "The report has no result to attach defects to.",
        ));
    };
    for defect in defects {
        let exists: i64 = crate::db::query_scalar(
            "SELECT count(*) FROM qc_inspection_defect
             WHERE inspection_id = $1 AND defect_type = $2 AND location = $3
               AND size IS NOT DISTINCT FROM $4
               AND length IS NOT DISTINCT FROM $5
               AND unit IS NOT DISTINCT FROM $6
               AND notes IS NOT DISTINCT FROM $7",
        )
        .bind(result_id)
        .bind(defect.defect_type.trim())
        .bind(defect.location.trim())
        .bind(defect.size.map(decimal_of))
        .bind(defect.length.map(decimal_of))
        .bind(clean(defect.unit.as_deref()))
        .bind(clean(defect.notes.as_deref()))
        .fetch_one(pool)
        .await?;
        if exists > 0 {
            continue;
        }
        add_defect(
            pool,
            project,
            &AddDefectRequest {
                inspection_id,
                defect_type: defect.defect_type.clone(),
                location: defect.location.clone(),
                size: defect.size,
                length: defect.length,
                unit: defect.unit.clone(),
                notes: defect.notes.clone(),
            },
            user,
            map,
        )
        .await?;
    }
    Ok(())
}

/// Defects of one attempt — empty for a request without a result yet
/// (`quality.view`).
pub async fn list_defects(
    pool: &PgPool,
    project: &ProjectRef,
    inspection_id: i64,
    user: &CurrentUser,
    map: &PermissionMap,
) -> ApiResult<Vec<DefectDto>> {
    gate_view(user, map, project)?;
    let mut conn = pool.acquire().await?;
    let inspection = read_inspection(&mut conn, project.id, inspection_id).await?;
    let rows = crate::db::query(
        "SELECT d.id, d.inspection_id, d.defect_type, d.location, d.size, d.length,
                d.unit, d.notes, d.created_at, d.created_by, u.display_name AS created_by_name
         FROM qc_inspection_defect d
         LEFT JOIN app_user u ON u.id = d.created_by
         WHERE d.project_id = $1 AND d.inspection_id = $2
         ORDER BY d.id",
    )
    .bind(project.id)
    // Defects hang off the RESULT fact, not the request: a pending attempt
    // has none, and the count a client computes here matches the summary.
    .bind(inspection.result_inspection_id.unwrap_or(0))
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| to_defect_dto(&map_defect(row)))
        .collect())
}

/// Append one defect to a result-bearing attempt (`quality.edit`, 201 on
/// commit). Several defects per result are normal; the natural key they ride
/// on is inherited from the result row, which the 0015 guard re-checks.
pub async fn add_defect(
    pool: &PgPool,
    project: &ProjectRef,
    request: &AddDefectRequest,
    user: &CurrentUser,
    map: &PermissionMap,
) -> ApiResult<DefectDto> {
    gate_edit(user, map, project)?;
    let errors = InspectionLifecycleRules::validate_defect(Some(&InspectionDefectInput {
        inspection_id: Some(request.inspection_id),
        defect_type: Some(request.defect_type.clone()),
        location: Some(request.location.clone()),
        size: request.size.map(decimal_of),
        length: request.length.map(decimal_of),
        unit: request.unit.clone(),
        notes: request.notes.clone(),
    }));
    if !errors.is_empty() {
        return Err(ApiError::validation(errors));
    }

    let mut tx = pool.begin().await?;
    let inspection = lock_inspection(&mut *tx, project.id, request.inspection_id).await?;
    let Some(result_id) = inspection.result_inspection_id else {
        return Err(ApiError::rejected_by_rule(
            "A defect can only be added to a result-bearing inspection.",
        ));
    };
    let inserted = crate::db::query(
        "INSERT INTO qc_inspection_defect (inspection_id, project_id, defect_type, location,
                size, length, unit, notes, created_by)
         SELECT $2, r.project_id, $3, $4, $5, $6, $7, $8, $9
         FROM qc_inspection_result r WHERE r.id = $2
         RETURNING id",
    )
    .bind(project.id)
    .bind(result_id)
    .bind(request.defect_type.trim())
    .bind(request.location.trim())
    .bind(request.size.map(decimal_of))
    .bind(request.length.map(decimal_of))
    .bind(clean(request.unit.as_deref()))
    .bind(clean(request.notes.as_deref()))
    .bind(user.id)
    .fetch_one(&mut *tx)
    .await?;
    let id: i64 = inserted.get("id");

    let after = crate::db::query(
        "SELECT d.id, d.inspection_id, d.defect_type, d.location, d.size, d.length,
                d.unit, d.notes, d.created_at, d.created_by, u.display_name AS created_by_name
         FROM qc_inspection_defect d
         LEFT JOIN app_user u ON u.id = d.created_by
         WHERE d.id = $1",
    )
    .bind(id)
    .fetch_one(&mut *tx)
    .await?;
    let defect = map_defect(after);
    let operation_id = crate::materials::new_operation_id();
    audit(
        &mut tx,
        project.org_id,
        user.id,
        &operation_id,
        "qc_inspection_defect",
        "Created",
        None,
        serde_json::json!({
            "id": defect.id,
            "inspection_id": defect.inspection_id,
            "project_id": project.id,
            "defect_type": defect.defect_type,
            "location": defect.location,
            "size": defect.size.map(|value| value.to_string()),
            "length": defect.length.map(|value| value.to_string()),
            "unit": defect.unit,
            "notes": defect.notes,
            "created_by": defect.created_by,
            "created_at": iso_utc(defect.created_at),
        }),
    )
    .await?;
    tx.commit().await?;
    Ok(to_defect_dto(&defect))
}

/// Open a repair/rework action from unresolved evidence (`quality.edit`, 201
/// on commit). The source must be a Reject/Repair/Rework result, the repair
/// date may not precede the inspection, and the qualification gate is a WRITE
/// gate: a repair is a real welding action, so work without a complete
/// eligible certificate/WPS at the repair date is refused — missing data is
/// `NotJudged`, never quietly allowed. The weld-map requirements at the
/// repair date are frozen into the stored notes as a machine-read JSON line
/// so later weld-map revisions cannot change what the gate judged.
pub async fn create_repair(
    pool: &PgPool,
    project: &ProjectRef,
    request: &CreateRepairRequest,
    user: &CurrentUser,
    map: &PermissionMap,
) -> ApiResult<RepairDto> {
    gate_edit(user, map, project)?;
    let errors = InspectionLifecycleRules::validate_repair(Some(&QcRepairInput {
        inspection_id: Some(request.inspection_id),
        repair_date: Some(request.repair_date),
        welder_id: request.welder_id,
        wps_revision_id: request.wps_revision_id,
        certificate_id: request.certificate_id,
        required_reexam_method: Some(method_label(request.required_reexam_method).to_string()),
        notes: request.notes.clone(),
    }));
    if !errors.is_empty() {
        return Err(ApiError::validation(errors));
    }

    let mut tx = pool.begin().await?;
    let inspection = lock_inspection(&mut *tx, project.id, request.inspection_id).await?;
    let Some(result_id) = inspection.result_inspection_id else {
        return Err(ApiError::rejected_by_rule(
            "A repair can only be created from a recorded inspection result.",
        ));
    };
    let Some(inspected) = inspection.inspection_date else {
        return Err(ApiError::rejected_by_rule(
            "The source inspection has no result date.",
        ));
    };
    if let Some(message) = InspectionLifecycleRules::can_create_repair(
        &QcRepairInput {
            inspection_id: Some(request.inspection_id),
            repair_date: Some(request.repair_date),
            welder_id: request.welder_id,
            wps_revision_id: request.wps_revision_id,
            certificate_id: request.certificate_id,
            required_reexam_method: Some(method_label(request.required_reexam_method).to_string()),
            notes: request.notes.clone(),
        },
        &inspection.result,
        inspected,
    )
    .into_iter()
    .next()
    {
        return Err(ApiError::rejected_by_rule(message));
    }

    // Welder and certificate registers are organisation-owned, not
    // project-owned: a valid id from another company is still invalid here.
    if let Some(welder_id) = request.welder_id {
        let belongs: bool = crate::db::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM welder WHERE id = $1 AND org_id = $2 AND deleted_at IS NULL)",
        )
        .bind(welder_id)
        .bind(project.org_id)
        .fetch_one(&mut *tx)
        .await?;
        if !belongs {
            return Err(ApiError::invalid(
                "welderId",
                "Welder was not found in this project's organisation.",
            ));
        }
        if let Some(certificate_id) = request.certificate_id {
            let belongs: Option<i64> = crate::db::query_scalar(
                "SELECT welder_id FROM certificate
                 WHERE id = $1 AND org_id = $2 AND deleted_at IS NULL",
            )
            .bind(certificate_id)
            .bind(project.org_id)
            .fetch_optional(&mut *tx)
            .await?;
            if belongs != Some(welder_id) {
                return Err(ApiError::invalid(
                    "certificateId",
                    "Certificate was not found for this welder in this project's organisation.",
                ));
            }
        }
    } else if request.certificate_id.is_some() {
        return Err(ApiError::invalid(
            "certificateId",
            "Select a welder before selecting a certificate.",
        ));
    }
    if let Some(wps_revision_id) = request.wps_revision_id {
        let exists: bool = crate::db::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM wps_revision
             WHERE id = $1 AND project_id = $2 AND deleted_at IS NULL)",
        )
        .bind(wps_revision_id)
        .bind(project.id)
        .fetch_one(&mut *tx)
        .await?;
        if !exists {
            return Err(ApiError::invalid(
                "wpsRevisionId",
                "WPS revision was not found in this project.",
            ));
        }
    }

    // The qualification write gate. The job as the caller states it is
    // completed from the weld-map requirements for the joint, then judged
    // against the certificate/WPS the references name.
    let requirements = joint_requirements(
        &mut *tx,
        project.id,
        &inspection.weld_map_drawing_no,
        &inspection.joint_no,
    )
    .await?;
    let job = QualificationJobInput {
        action_date: Some(request.repair_date),
        process: clean(request.process.as_deref()).or(requirements.process.clone()),
        position: clean(request.position.as_deref()).or(requirements.position.clone()),
        base_material: clean(request.base_material.as_deref())
            .or(requirements.base_material.clone()),
        thickness: request.thickness.map(decimal_of).or(requirements.thickness),
        outside_diameter: request
            .outside_diameter
            .map(decimal_of)
            .or(requirements.outside_diameter),
        backing: clean(request.backing.as_deref()).or(requirements.backing.clone()),
    };
    let qualification = qualification_for_references(
        &mut *tx,
        project.id,
        request.welder_id.unwrap_or_default(),
        request.wps_revision_id.unwrap_or_default(),
        request.certificate_id.unwrap_or_default(),
    )
    .await?;
    let gate = QualificationRangeRules::judgement(Some(&job), qualification.as_ref());
    if gate.decision != QualificationDecision::Eligible {
        return Err(ApiError::rejected_by_rule(format!(
            "Qualification {}: {}",
            decision_label(gate.decision),
            gate.reasons.join(" ")
        )));
    }

    // Freeze the requirements the gate judged against. The caller's own notes
    // stay first, verbatim after trim; the JSON line rides after a newline.
    let snapshot = requirement_snapshot(
        job.process.as_deref(),
        job.position.as_deref(),
        job.base_material.as_deref(),
        job.thickness,
        job.outside_diameter,
        job.backing.as_deref(),
    );
    let stored_notes = format!(
        "{}\n{snapshot}",
        request.notes.as_deref().map(str::trim).unwrap_or_default()
    );

    let inserted = crate::db::query(
        "INSERT INTO qc_repair (inspection_id, project_id, weld_map_drawing_no, joint_no,
                repair_date, welder_id, wps_revision_id, certificate_id,
                required_reexam_method, notes, created_by)
         VALUES ($1, $2, $3::citext, $4::citext, $5, $6, $7, $8, $9, $10, $11)
         RETURNING id",
    )
    .bind(result_id)
    .bind(project.id)
    .bind(&inspection.weld_map_drawing_no)
    .bind(&inspection.joint_no)
    .bind(request.repair_date)
    .bind(request.welder_id)
    .bind(request.wps_revision_id)
    .bind(request.certificate_id)
    .bind(method_label(request.required_reexam_method))
    .bind(stored_notes)
    .bind(user.id)
    .fetch_one(&mut *tx)
    .await
    .map_err(|error| map_qc_write_error(error, None))?;
    let id: i64 = inserted.get("id");

    let after = read_repair(&mut *tx, project.id, id).await?;
    let operation_id = crate::materials::new_operation_id();
    audit(
        &mut tx,
        project.org_id,
        user.id,
        &operation_id,
        "qc_repair",
        "Created",
        None,
        repair_document(&after),
    )
    .await?;
    tx.commit().await?;
    to_repair_dto(&after)
}

/// Append a hold on a joint or spool (`quality.edit`, 201 on commit). The
/// database CHECKs enforce the target shape; the service also proves a Joint
/// hold names a joint the weld map actually carries.
pub async fn set_hold(
    pool: &PgPool,
    project: &ProjectRef,
    request: &SetHoldRequest,
    user: &CurrentUser,
    map: &PermissionMap,
) -> ApiResult<HoldDto> {
    gate_edit(user, map, project)?;
    let drawing = clean(request.weld_map_drawing_no.as_deref());
    let joint = clean(request.joint_no.as_deref());
    let errors = InspectionLifecycleRules::validate_hold(
        Some(&QcHoldInput {
            target_type: Some(request.target_type.clone()),
            spool_code: request.spool_code.clone(),
            weld_map_drawing_no: drawing.clone(),
            joint_no: joint.clone(),
            hold_id: None,
            reason: Some(request.reason.clone()),
        }),
        false,
    );
    if !errors.is_empty() {
        return Err(ApiError::validation(errors));
    }

    let mut tx = pool.begin().await?;
    if request.target_type == QcHoldTargets::JOINT {
        require_joint(
            &mut *tx,
            project.id,
            drawing.as_deref().unwrap_or_default(),
            joint.as_deref().unwrap_or_default(),
        )
        .await?;
    }
    let inserted = crate::db::query(
        "INSERT INTO qc_hold_event (project_id, target_type, spool_code, weld_map_drawing_no,
                joint_no, hold_id, action, reason, actor_id)
         VALUES ($1, $2, $3::citext, $4::citext, $5::citext, NULL, 'Set', $6, $7)
         RETURNING id",
    )
    .bind(project.id)
    .bind(&request.target_type)
    .bind(clean(request.spool_code.as_deref()))
    .bind(&drawing)
    .bind(&joint)
    .bind(request.reason.trim())
    .bind(user.id)
    .fetch_one(&mut *tx)
    .await?;
    let id: i64 = inserted.get("id");
    let after = read_hold(&mut *tx, project.id, id).await?;
    let operation_id = crate::materials::new_operation_id();
    audit(
        &mut tx,
        project.org_id,
        user.id,
        &operation_id,
        "qc_hold_event",
        "HoldSet",
        None,
        hold_document(&after),
    )
    .await?;
    tx.commit().await?;
    Ok(to_hold_dto(&after))
}

/// Release an open hold (`quality.approve`, 201 on commit). Maker-checker:
/// the person who set a hold cannot release it, and only the hold's own Set
/// event can be closed — once, guarded by the unique release index and the
/// 0011 trigger both.
pub async fn release_hold(
    pool: &PgPool,
    project: &ProjectRef,
    request: &ReleaseHoldRequest,
    user: &CurrentUser,
    map: &PermissionMap,
) -> ApiResult<HoldDto> {
    gate_approve(user, map, project)?;
    let errors = InspectionLifecycleRules::validate_hold(
        Some(&QcHoldInput {
            target_type: None,
            spool_code: None,
            weld_map_drawing_no: None,
            joint_no: None,
            hold_id: Some(request.hold_id),
            reason: request.reason.clone(),
        }),
        true,
    );
    if !errors.is_empty() {
        return Err(ApiError::validation(errors));
    }

    let mut tx = pool.begin().await?;
    let held = lock_hold(&mut *tx, project.id, request.hold_id).await?;
    if held.action != "Set" {
        return Err(ApiError::rejected_by_rule(
            "Only a Set hold can be released.",
        ));
    }
    if held.actor_id == Some(user.id) {
        return Err(ApiError::rejected_by_rule(
            "The person who set a hold cannot release it.",
        ));
    }
    let reason =
        clean(request.reason.as_deref()).unwrap_or_else(|| format!("Released hold {}.", held.id));
    let inserted = crate::db::query(
        "INSERT INTO qc_hold_event (project_id, target_type, spool_code, weld_map_drawing_no,
                joint_no, hold_id, action, reason, actor_id)
         VALUES ($1, $2, NULL, NULL, NULL, $3, 'Release', $4, $5)
         RETURNING id",
    )
    .bind(project.id)
    .bind(&held.target_type)
    .bind(held.id)
    .bind(reason)
    .bind(user.id)
    .fetch_one(&mut *tx)
    .await
    .map_err(|error| {
        // A double release is a broken rule about an append-only history,
        // not a duplicate key a caller can retry differently: 422
        // rejected_by_rule, exactly the conversion .NET applies.
        if let crate::db::Error::Database(ref database_error) = error {
            if database_error.is_unique_violation()
                && database_error.constraint() == Some("idx_qc_hold_one_release")
            {
                return ApiError::rejected_by_rule("This hold has already been released.");
            }
        }
        ApiError::from(error)
    })?;
    let id: i64 = inserted.get("id");
    let after = read_hold(&mut *tx, project.id, id).await?;
    let operation_id = crate::materials::new_operation_id();
    audit(
        &mut tx,
        project.org_id,
        user.id,
        &operation_id,
        "qc_hold_event",
        "HoldReleased",
        Some(hold_document(&held)),
        hold_document(&after),
    )
    .await?;
    tx.commit().await?;
    Ok(to_hold_dto(&after))
}

/// Hold/release events, newest first (`quality.view`).
pub async fn list_holds(
    pool: &PgPool,
    project: &ProjectRef,
    query: &HoldListQuery,
    user: &CurrentUser,
    map: &PermissionMap,
) -> ApiResult<QcPaged<HoldDto>> {
    gate_view(user, map, project)?;
    let (page, size) = page_window(query.page, query.page_size);
    let drawing = clean(query.drawing_no.as_deref());
    let joint = clean(query.joint_no.as_deref());
    let spool = clean(query.spool_code.as_deref());

    let total: i64 = crate::db::query_scalar(
        "SELECT count(*) FROM qc_hold_event h
         WHERE h.project_id = $1
           AND ($2::citext IS NULL OR h.weld_map_drawing_no = $2::citext)
           AND ($3::citext IS NULL OR h.joint_no = $3::citext)
           AND ($4::citext IS NULL OR h.spool_code = $4::citext)",
    )
    .bind(project.id)
    .bind(&drawing)
    .bind(&joint)
    .bind(&spool)
    .fetch_one(pool)
    .await?;

    let rows = crate::db::query(&format!(
        "SELECT {HOLD_SELECT}
         WHERE h.project_id = $1
           AND ($2::citext IS NULL OR h.weld_map_drawing_no = $2::citext)
           AND ($3::citext IS NULL OR h.joint_no = $3::citext)
           AND ($4::citext IS NULL OR h.spool_code = $4::citext)
         ORDER BY h.id DESC LIMIT $5 OFFSET $6"
    ))
    .bind(project.id)
    .bind(&drawing)
    .bind(&joint)
    .bind(&spool)
    .bind(size as i64)
    .bind(query.offset())
    .fetch_all(pool)
    .await?;
    let items = rows
        .into_iter()
        .map(|row| to_hold_dto(&map_hold(row)))
        .collect();
    Ok(QcPaged::new(items, total, page, size))
}

/// The derived QC summary of one joint (`quality.view`): required-method
/// completion, unresolved reject/repair, and the hold count across the joint
/// and its spool. Derived EVERY time from the facts — nothing here stores a
/// status.
pub async fn joint_summary(
    pool: &PgPool,
    project: &ProjectRef,
    drawing_no: &str,
    joint_no: &str,
    user: &CurrentUser,
    map: &PermissionMap,
) -> ApiResult<JointQcSummaryDto> {
    gate_view(user, map, project)?;
    let drawing = drawing_no.trim();
    let joint = joint_no.trim();
    let mut tx = pool.begin().await?;
    require_joint(&mut *tx, project.id, drawing, joint).await?;
    let evidence = joint_evidence(&mut *tx, project.id, drawing, joint).await?;
    tx.rollback().await.ok();
    let summary = InspectionLifecycleRules::summarize(Some(&evidence));
    summary_dto(drawing, joint, summary)
}

/// Read-only qualification assessment at an action date (`quality.view`).
/// Missing data answers `NotJudged` — never `Eligible`; the gate's whole
/// contract with engineering is that it cannot be talked into approving.
pub async fn check_qualification(
    pool: &PgPool,
    project: &ProjectRef,
    repair_id: i64,
    request: &CheckQualificationRequest,
    user: &CurrentUser,
    map: &PermissionMap,
) -> ApiResult<QualificationDto> {
    gate_view(user, map, project)?;
    let mut errors = BTreeMap::new();
    if repair_id < 1 {
        errors.insert("repairId".to_string(), "Repair is invalid.".to_string());
    }
    if request.action_date < NaiveDate::from_ymd_opt(2000, 1, 1).expect("calendar minimum")
        || request.action_date > NaiveDate::from_ymd_opt(2100, 12, 31).expect("calendar maximum")
    {
        errors.insert(
            "actionDate".to_string(),
            "Action date is outside the supported range.".to_string(),
        );
    }
    if let Some(value) = clean(request.process.as_deref())
        .filter(|value| value.chars().count() > InspectionLifecycleRules::MAX_CODE_LENGTH)
    {
        errors.insert(
            "process".to_string(),
            format!(
                "Process must be at most {} characters.",
                InspectionLifecycleRules::MAX_CODE_LENGTH
            ),
        );
        let _ = value;
    }
    if let Some(value) = clean(request.position.as_deref())
        .filter(|value| value.chars().count() > InspectionLifecycleRules::MAX_CODE_LENGTH)
    {
        errors.insert(
            "position".to_string(),
            format!(
                "Position must be at most {} characters.",
                InspectionLifecycleRules::MAX_CODE_LENGTH
            ),
        );
        let _ = value;
    }
    if let Some(value) = clean(request.backing.as_deref())
        .filter(|value| value.chars().count() > InspectionLifecycleRules::MAX_CODE_LENGTH)
    {
        errors.insert(
            "backing".to_string(),
            format!(
                "Backing must be at most {} characters.",
                InspectionLifecycleRules::MAX_CODE_LENGTH
            ),
        );
        let _ = value;
    }
    if let Some(value) = clean(request.base_material.as_deref())
        .filter(|value| value.chars().count() > InspectionLifecycleRules::MAX_NAME_LENGTH)
    {
        errors.insert(
            "baseMaterial".to_string(),
            format!(
                "Base material must be at most {} characters.",
                InspectionLifecycleRules::MAX_NAME_LENGTH
            ),
        );
        let _ = value;
    }
    for (value, field, label) in [
        (request.thickness, "thickness", "Thickness"),
        (
            request.outside_diameter,
            "outsideDiameter",
            "Outside diameter",
        ),
    ] {
        if let Some(value) = value {
            if !(Decimal::ZERO..=InspectionLifecycleRules::MAX_MEASUREMENT)
                .contains(&decimal_of(value))
            {
                errors.insert(
                    field.to_string(),
                    format!("{label} must be a non-negative supported number."),
                );
            }
        }
    }
    if !errors.is_empty() {
        return Err(ApiError::validation(errors));
    }

    let mut conn = pool.acquire().await?;
    let repair = repair_qualification(&mut conn, project.id, repair_id)
        .await?
        .ok_or_else(|| ApiError::not_found("The repair was not found in this project."))?;

    let mut job = QualificationJobInput {
        action_date: Some(request.action_date),
        process: clean(request.process.as_deref()),
        position: clean(request.position.as_deref()),
        base_material: clean(request.base_material.as_deref()),
        thickness: request.thickness.map(decimal_of),
        outside_diameter: request.outside_diameter.map(decimal_of),
        backing: clean(request.backing.as_deref()),
    };
    if request.use_joint_requirements {
        let required = joint_requirements(
            &mut conn,
            project.id,
            &repair.weld_map_drawing_no,
            &repair.joint_no,
        )
        .await?;
        // The caller's values win; the repair's frozen requirements fill the
        // blanks; the qualification completes only what BOTH left open. The
        // result must still MATCH the qualification — completion never hides
        // a mismatch.
        let stored = repair.job_requirements();
        job = QualificationRangeRules::complete(
            &QualificationJobInput {
                action_date: job.action_date,
                process: job.process.or(stored.process),
                position: job.position.or(stored.position),
                base_material: job.base_material.or(stored.base_material),
                thickness: job.thickness.or(stored.thickness),
                outside_diameter: job.outside_diameter.or(stored.outside_diameter),
                backing: job.backing.or(stored.backing),
            },
            &QualificationRangeInput {
                process: required.process.clone(),
                position: required.position.clone(),
                base_material: required.base_material.clone(),
                thickness_range: required.thickness.map(|value| value.to_string()),
                outside_diameter_range: required.outside_diameter.map(|value| value.to_string()),
                backing: required.backing.clone(),
                issued_date: None,
                valid_until: None,
                wps_status: None,
            },
        );
    }
    let gate = QualificationRangeRules::judgement(Some(&job), Some(&repair.to_range()));
    Ok(QualificationDto {
        repair_id: repair.repair_id,
        action_date: request.action_date,
        decision: decision_label(gate.decision).to_string(),
        rule_version: QualificationRangeRules::RULE_VERSION.to_string(),
        welder_id: repair.welder_id,
        wps_revision_id: repair.wps_revision_id,
        certificate_id: repair.certificate_id,
        certificate_issued_date: repair.cert_issued,
        certificate_valid_until: repair.cert_valid_until,
        wps_status: repair.wps_status,
        reasons: gate.reasons,
    })
}

/// Prepare a joint/spool QC job for another approver (`quality.edit`, 201 on
/// commit). No snapshot is written here — the snapshot is frozen at the
/// DECISION, after the live evidence is re-checked under lock, so what was
/// approved is what was true when it was approved.
pub async fn prepare_job(
    pool: &PgPool,
    project: &ProjectRef,
    request: &CreateJobApprovalRequest,
    user: &CurrentUser,
    map: &PermissionMap,
) -> ApiResult<JobApprovalDto> {
    gate_edit(user, map, project)?;
    let input = JobApprovalInput {
        target_type: Some(request.target_type.clone()),
        spool_code: request.spool_code.clone(),
        weld_map_drawing_no: request.weld_map_drawing_no.clone(),
        joint_no: request.joint_no.clone(),
        note: request.note.clone(),
        prepared_by: Some(user.id),
        approved_by: None,
    };
    let errors = JobApprovalRules::validate(Some(&input));
    if !errors.is_empty() {
        return Err(ApiError::validation(errors));
    }
    let drawing = clean(request.weld_map_drawing_no.as_deref());
    let joint = clean(request.joint_no.as_deref());
    let spool = clean(request.spool_code.as_deref());

    let mut tx = pool.begin().await?;
    let targets = approval_targets(
        &mut *tx,
        project.id,
        &request.target_type,
        spool.as_deref(),
        drawing.as_deref(),
        joint.as_deref(),
    )
    .await?;
    if targets.is_empty() {
        return Err(ApiError::not_found(
            "The target contains no weld-map joints.",
        ));
    }
    if !lock_joints_for_approval(&mut *tx, project.id, &targets).await? {
        return Err(ApiError::rejected_by_rule(
            "The QC job target changed before preparation.",
        ));
    }
    let inserted = crate::db::query(
        "INSERT INTO qc_job_approval (job_no, project_id, target_type, spool_code,
                weld_map_drawing_no, joint_no, note, prepared_by)
         VALUES ($1, $2, $3, $4::citext, $5::citext, $6::citext, $7, $8)
         RETURNING id",
    )
    .bind(new_job_no())
    .bind(project.id)
    .bind(&request.target_type)
    .bind(&spool)
    .bind(&drawing)
    .bind(&joint)
    .bind(clean(request.note.as_deref()))
    .bind(user.id)
    .fetch_one(&mut *tx)
    .await
    .map_err(|error| {
        if let crate::db::Error::Database(ref database_error) = error {
            if database_error.is_unique_violation() {
                return ApiError::unique_violation(
                    Some("jobNo"),
                    "A QC job with the same number already exists.",
                );
            }
        }
        ApiError::from(error)
    })?;
    let id: i64 = inserted.get("id");
    let after = read_job(&mut *tx, project.id, id).await?;
    let operation_id = crate::materials::new_operation_id();
    audit(
        &mut tx,
        project.org_id,
        user.id,
        &operation_id,
        "qc_job_approval",
        "Prepared",
        None,
        job_document(&after),
    )
    .await?;
    tx.commit().await?;
    Ok(to_job_dto(&after))
}

/// Read a prepared/approved QC job with its snapshot (`quality.view`). A
/// prepared job reads an empty snapshot — freezing happens at the decision.
pub async fn get_job(
    pool: &PgPool,
    project: &ProjectRef,
    id: i64,
    user: &CurrentUser,
    map: &PermissionMap,
) -> ApiResult<JobApprovalDto> {
    gate_view(user, map, project)?;
    let mut conn = pool.acquire().await?;
    let job = read_job(&mut conn, project.id, id).await?;
    Ok(to_job_dto(&job))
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

pub async fn decide_job(
    pool: &PgPool,
    project: &ProjectRef,
    id: i64,
    request: &ApproveJobRequest,
    user: &CurrentUser,
    map: &PermissionMap,
) -> ApiResult<JobApprovalDto> {
    gate_approve(user, map, project)?;
    let Some(note) = clean(Some(request.note.as_str())) else {
        return Err(ApiError::invalid("note", "A decision note is required."));
    };

    let mut tx = pool.begin().await?;
    let job = crate::db::query(&format!(
        "SELECT {JOB_SELECT} WHERE j.project_id = $1 AND j.id = $2 FOR UPDATE OF j"
    ))
    .bind(project.id)
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?
    .map(map_job)
    .ok_or_else(|| ApiError::not_found("The QC job approval was not found."))?;
    if job.status != "Prepared" {
        return Err(ApiError::rejected_by_rule(
            "This QC job has already been decided.",
        ));
    }
    if job.prepared_by == user.id {
        return Err(ApiError::rejected_by_rule(
            "The person who prepared the QC job cannot decide it.",
        ));
    }

    let targets = approval_targets(
        &mut *tx,
        project.id,
        &job.target_type,
        job.spool_code.as_deref(),
        job.weld_map_drawing_no.as_deref(),
        job.joint_no.as_deref(),
    )
    .await?;
    if !lock_joints_for_approval(&mut *tx, project.id, &targets).await? {
        return Err(ApiError::rejected_by_rule(
            "The QC job target contains no weld-map joints or changed before approval.",
        ));
    }

    // The live evidence, re-read under the locks: one report per joint the
    // target covers, each with its derived summary and qualification labels.
    // One read for every joint the target covers. The per-joint loop that used
    // to be here paid 2N queries for an N-joint spool inside the decision
    // transaction; the target list is already known and travels as two arrays.
    let evidence = evidence_rows_for_targets(&mut *tx, project.id, &targets).await?;

    // Per-joint picture the .NET decision builds, in evidence order: the
    // joint summary is shared by every row of the joint, and the methods
    // list carries one line PER ROW (a joint with two RT attempts shows two
    // lines). A target joint without evidence is absent — it simply cannot
    // be approved, and the gate below says so.
    let mut decisions: Vec<QcDecisionRow> = Vec::new();
    for (row, summary, _) in &evidence {
        let key = (row.weld_map_drawing_no.clone(), row.joint_no.clone());
        let line = (
            row.method.clone(),
            summary.complete,
            row.result == InspectionResults::PENDING,
        );
        if let Some(existing) = decisions
            .iter_mut()
            .find(|(entry, _, _, _, _, _)| *entry == key)
        {
            existing.5.push(line);
        } else {
            let spool = targets
                .iter()
                .find(|(drawing, joint, _)| {
                    drawing.eq_ignore_ascii_case(&key.0) && joint.eq_ignore_ascii_case(&key.1)
                })
                .and_then(|(_, _, spool)| spool.clone());
            decisions.push((
                key,
                spool,
                summary.complete,
                summary.has_unresolved_reject_or_repair,
                summary.open_hold_count,
                vec![line],
            ));
        }
    }

    let mut target_inputs = Vec::new();
    for ((drawing, joint), spool, complete, has_unresolved, open_hold_count, methods) in &decisions
    {
        let methods: Vec<wms_core::quality::QcMethodSummary> = methods
            .iter()
            .map(
                |(method, complete, pending)| wms_core::quality::QcMethodSummary {
                    method: method.clone(),
                    required: true,
                    complete: *complete,
                    pending: *pending,
                },
            )
            .collect();
        target_inputs.push(wms_core::quality::JobApprovalTargetInput {
            weld_map_drawing_no: drawing.clone(),
            joint_no: joint.clone(),
            spool_code: spool.clone(),
            summary: wms_core::quality::JointQcSummary {
                complete: *complete,
                has_unresolved_reject_or_repair: *has_unresolved,
                has_hold: *open_hold_count > 0,
                open_hold_count: *open_hold_count,
                methods,
            },
        });
    }

    let decision_input = JobApprovalInput {
        target_type: Some(job.target_type.clone()),
        spool_code: job.spool_code.clone(),
        weld_map_drawing_no: job.weld_map_drawing_no.clone(),
        joint_no: job.joint_no.clone(),
        note: job.note.clone(),
        prepared_by: Some(job.prepared_by),
        approved_by: Some(user.id),
    };
    let validation_errors: Vec<String> = JobApprovalRules::validate(Some(&decision_input))
        .into_values()
        .collect();
    let decision =
        JobApprovalRules::decide(&decision_input, &target_inputs, Some(&validation_errors));
    if !decision.can_approve {
        return Err(ApiError::rejected_by_rule(decision.blockers.join(" ")));
    }
    if decision.snapshot.is_empty() || evidence.is_empty() {
        return Err(ApiError::rejected_by_rule(
            "The target has no QC evidence to approve.",
        ));
    }

    // Freeze the snapshot: joints with embedded evidence, camelCase keys,
    // nulls omitted — the shape `snapshot_of_job` reads back and the shape
    // the reports render from, forever, exactly as it stood here.
    let mut snapshot_value = Vec::with_capacity(decisions.len());
    for ((drawing, joint), spool, complete, has_unresolved, open_hold_count, methods) in &decisions
    {
        let evidence_json: Vec<serde_json::Value> = evidence
            .iter()
            .filter(|(row, _, _)| {
                row.weld_map_drawing_no.eq_ignore_ascii_case(drawing)
                    && row.joint_no.eq_ignore_ascii_case(joint)
            })
            .map(|(row, _, decision)| evidence_json(row, decision))
            .collect();
        let mut object = serde_json::Map::new();
        object.insert(
            "weldMapDrawingNo".into(),
            serde_json::Value::String(drawing.clone()),
        );
        object.insert("jointNo".into(), serde_json::Value::String(joint.clone()));
        if let Some(spool) = spool {
            object.insert("spoolCode".into(), serde_json::Value::String(spool.clone()));
        }
        object.insert("complete".into(), serde_json::Value::Bool(*complete));
        object.insert(
            "hasUnresolvedRejectOrRepair".into(),
            serde_json::Value::Bool(*has_unresolved),
        );
        object.insert(
            "openHoldCount".into(),
            serde_json::Value::Number((*open_hold_count).into()),
        );
        object.insert(
            "methods".into(),
            serde_json::Value::Array(
                methods
                    .iter()
                    .map(|(method, complete, pending)| {
                        serde_json::json!({
                            "method": method,
                            "required": true,
                            "complete": complete,
                            "pending": pending,
                        })
                    })
                    .collect(),
            ),
        );
        object.insert("evidence".into(), serde_json::Value::Array(evidence_json));
        snapshot_value.push(serde_json::Value::Object(object));
    }

    let affected = crate::db::query(
        "UPDATE qc_job_approval SET status = 'Approved', decision_note = $1,
                approved_by = $2, approved_at = now(), rule_version = $3,
                snapshot_json = $4::jsonb
         WHERE project_id = $5 AND id = $6 AND status = 'Prepared'",
    )
    .bind(&note)
    .bind(user.id)
    .bind(JobApprovalRules::RULE_VERSION)
    .bind(serde_json::Value::Array(snapshot_value))
    .bind(project.id)
    .bind(id)
    .execute(&mut *tx)
    .await?;
    if affected.rows_affected() != 1 {
        return Err(ApiError::rejected_by_rule(
            "This QC job has already been decided.",
        ));
    }
    let after = read_job(&mut *tx, project.id, id).await?;
    let operation_id = crate::materials::new_operation_id();
    audit(
        &mut tx,
        project.org_id,
        user.id,
        &operation_id,
        "qc_job_approval",
        "Approved",
        Some(job_document(&job)),
        job_document(&after),
    )
    .await?;
    tx.commit().await?;
    Ok(to_job_dto(&after))
}

/// One frozen evidence row, in the camelCase snapshot shape with nulls
/// omitted — the same field set `JsonIgnoreCondition.WhenWritingNull` wrote
/// on the .NET side, so the two servers' snapshots decode identically.
fn evidence_json(row: &EvidenceRow, decision: &str) -> serde_json::Value {
    let mut object = serde_json::Map::new();
    let mut insert = |key: &str, value: serde_json::Value| {
        if !value.is_null() {
            object.insert(key.to_string(), value);
        }
    };
    insert(
        "requestId",
        serde_json::Value::String(row.request_id.clone()),
    );
    // The snapshot reader groups evidence by joint. Without these two keys the
    // frozen rows are filtered out on read and a valid job appears to have no
    // evidence at all.
    insert(
        "weldMapDrawingNo",
        serde_json::Value::String(row.weld_map_drawing_no.clone()),
    );
    insert("jointNo", serde_json::Value::String(row.joint_no.clone()));
    insert("method", serde_json::Value::String(row.method.clone()));
    insert(
        "requestDate",
        serde_json::Value::String(row.request_date.to_string()),
    );
    insert("result", serde_json::Value::String(row.result.clone()));
    insert(
        "requestNo",
        row.request_no
            .clone()
            .map(serde_json::Value::String)
            .unwrap_or(serde_json::Value::Null),
    );
    insert(
        "coveragePercent",
        row.coverage_percent
            .map(json_number)
            .unwrap_or(serde_json::Value::Null),
    );
    insert(
        "inspectionDate",
        row.inspection_date
            .map(|value| serde_json::Value::String(value.to_string()))
            .unwrap_or(serde_json::Value::Null),
    );
    insert(
        "reportNo",
        row.report_no
            .clone()
            .map(serde_json::Value::String)
            .unwrap_or(serde_json::Value::Null),
    );
    insert(
        "acceptanceStandard",
        row.acceptance_standard
            .clone()
            .map(serde_json::Value::String)
            .unwrap_or(serde_json::Value::Null),
    );
    insert(
        "acceptanceClause",
        row.acceptance_clause
            .clone()
            .map(serde_json::Value::String)
            .unwrap_or(serde_json::Value::Null),
    );
    insert(
        "inspector",
        row.inspector
            .clone()
            .map(serde_json::Value::String)
            .unwrap_or(serde_json::Value::Null),
    );
    insert(
        "defectCount",
        serde_json::Value::Number(row.defect_count.into()),
    );
    insert(
        "totalDefectLength",
        row.total_defect_length
            .map(json_number)
            .unwrap_or(serde_json::Value::Null),
    );
    insert(
        "defectUnit",
        row.defect_unit
            .clone()
            .map(serde_json::Value::String)
            .unwrap_or(serde_json::Value::Null),
    );
    insert(
        "qualificationDecision",
        serde_json::Value::String(decision.to_string()),
    );
    insert(
        "qualificationRuleVersion",
        serde_json::Value::String(QualificationRangeRules::RULE_VERSION.to_string()),
    );
    insert(
        "repairId",
        row.repair_id
            .map(serde_json::Value::from)
            .unwrap_or(serde_json::Value::Null),
    );
    insert(
        "welderId",
        row.welder_id
            .map(serde_json::Value::from)
            .unwrap_or(serde_json::Value::Null),
    );
    insert(
        "welderName",
        row.welder_name
            .clone()
            .map(serde_json::Value::String)
            .unwrap_or(serde_json::Value::Null),
    );
    insert(
        "wpsRevisionId",
        row.wps_revision_id
            .map(serde_json::Value::from)
            .unwrap_or(serde_json::Value::Null),
    );
    insert(
        "wpsNo",
        row.wps_no
            .clone()
            .map(serde_json::Value::String)
            .unwrap_or(serde_json::Value::Null),
    );
    insert(
        "certificateId",
        row.certificate_id
            .map(serde_json::Value::from)
            .unwrap_or(serde_json::Value::Null),
    );
    serde_json::Value::Object(object)
}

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
    let grid =
        wms_file::read_sheet_or_default(source.content, wms_core::imports::qc_import::SHEET, true)
            .map_err(|error| ApiError::invalid("file", error.to_string()))?
            .unwrap_or_else(|| wms_file::Grid {
                sheet_name: wms_core::imports::qc_import::SHEET.to_string(),
                rows: Vec::new(),
            });
    let defects = wms_file::read_sheet_or_default(
        source.content,
        wms_core::imports::qc_import::DEFECT_SHEET,
        false,
    )
    .map_err(|error| ApiError::invalid("file", error.to_string()))?;
    crate::qc_import_service::import_workbook(
        pool,
        project,
        source.file_name,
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
    let grid = wms_core::imports::Grid {
        sheet_name: wms_core::imports::qc_import::SHEET.to_string(),
        rows,
    };
    let content = if template {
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
        .map_err(|error| ApiError::new_internal(error.to_string()))?
    } else {
        wms_file::write_grid(&grid.sheet_name, &grid)
            .map_err(|error| ApiError::new_internal(error.to_string()))?
    };
    let file_name = if template {
        "qc-inspections-template.xlsx".to_string()
    } else {
        format!("qc-inspections-{}.xlsx", project.code)
    };
    Ok(QcFileExport::register(content, file_name))
}

/// The separate Vietnamese QC register report as xlsx/pdf/docx
/// (`quality.view`), every filtered row, logged to `export_log` when the
/// capability is enabled. The format argument is validated exactly like .NET
/// before anything else, so a caller on the wrong format learns that first.
#[allow(clippy::too_many_arguments)]
pub async fn export_report(
    pool: &PgPool,
    project: &ProjectRef,
    format: Option<&str>,
    from: Option<NaiveDate>,
    to: Option<NaiveDate>,
    drawing_no: Option<&str>,
    joint_no: Option<&str>,
    method: Option<&str>,
    result: Option<&str>,
    user: &CurrentUser,
    map: &PermissionMap,
) -> ApiResult<QcFileExport> {
    gate_view(user, map, project)?;
    let format = file_format_error(format)?;
    if let (Some(from), Some(to)) = (from, to) {
        if from > to {
            return Err(ApiError::invalid(
                "toDate",
                "toDate cannot precede fromDate.",
            ));
        }
    }
    let method = clean(method);
    if let Some(method) = &method {
        if method_of_db(method).is_none() {
            return Err(ApiError::invalid(
                "method",
                "Method must be FitUp, VT, RT, UT, MT, PT, PMI, PWHT, PAUT or MTAG.",
            ));
        }
    }
    let result = clean(result);
    if let Some(result) = &result {
        if result_of_db(result).is_none() {
            return Err(ApiError::invalid(
                "result",
                "Result must be Pending, Accept, Reject, Repair or Rework.",
            ));
        }
    }
    let mut connection = pool.acquire().await?;
    let evidence = evidence_rows(
        &mut connection,
        project.id,
        from,
        to,
        drawing_no,
        joint_no,
        method.as_deref(),
        result.as_deref(),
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
    crate::reports::render(format, &stem, model)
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
    let mut export = crate::reports::render(format, &stem, model)?;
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

pub(crate) fn decimal_to_f64(value: rust_decimal::Decimal) -> f64 {
    value.to_f64().unwrap_or_default()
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
        documents.org_id,
        documents.project_id,
        Some(operation_id),
        entity,
        documents.entity_id.as_deref(),
        action,
        None,
        None,
        documents.diff,
        Some(actor_id),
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
    if state.config.enable_export_logging {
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
        project.id,
        &export.revision,
        &export.discipline,
        &export.file_name,
        export.row_count,
        export.template.as_deref(),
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
        query.format.as_deref(),
        query.from_date,
        query.to_date,
        query.drawing_no.as_deref(),
        query.joint_no.as_deref(),
        query.method.as_deref(),
        query.result.as_deref(),
        &user,
        &map,
    )
    .await?;
    if state.config.enable_export_logging {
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
