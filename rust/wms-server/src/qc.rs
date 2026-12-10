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
use axum::response::IntoResponse;

mod amendment;
mod approval;
mod approval_evidence;
mod defect;
mod evidence;
mod export;
mod extractors;
mod handlers;
mod hold;
mod inspection;
mod orphan;
mod repair;
mod rows;
#[cfg(test)]
mod tests;

pub(crate) use approval::read_job;
pub use approval::{decide_job, get_job, prepare_job};
pub(crate) use approval_evidence::{EvidenceQuery, evidence_json, evidence_rows, snapshot_of_job};
use approval_evidence::{evidence_rows_for_targets, to_job_dto};
pub use defect::{add_defect, list_defects};
pub(crate) use evidence::joint_evidence_batch;
use evidence::*;
use export::*;
pub use export::{
    HoldListQuery, QcListQuery, QcReportQuery, export_job_report, export_register, export_report,
    import_inspections,
};
use extractors::*;
pub use extractors::{QcCode, QcJobTail, QcJointTail, QcRawId};
pub use handlers::*;
pub(crate) use hold::joint_open_holds;
pub use hold::{joint_summary, list_holds, release_hold, set_hold};
pub(crate) use inspection::insert_request;
pub use inspection::{create_request, list_inspections, record_report, record_result};
pub use orphan::{OrphanListQuery, list_orphan_joints};
pub use repair::{check_qualification, create_repair};
use rows::*;
pub use rows::{DefectRow, EvidenceRow, HoldRow, InspectionRow, JobRow, RepairRow};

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
