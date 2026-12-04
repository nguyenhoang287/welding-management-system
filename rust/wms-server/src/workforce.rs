//! Welder workforce history — the .NET `WorkforceEndpoints` parity port.
//!
//! <para>Employment, availability and training belong to one organisation, not
//! to a project. The path welder is therefore the tenant fence: every operation
//! resolves it with `id + org_id + deleted_at IS NULL` before it reads child
//! rows or applies a permission. A foreign welder and a missing welder both
//! answer 404, so an id cannot disclose another organisation's roster.</para>
//!
//! <para>Like the .NET reference, these company-level routes require only a signed-in
//! caller plus the org fence on the welder in the path. They intentionally do not
//! invent a project-scoped permission for a company-wide row.</para>
//!
//! <para>Readiness uses the canonical .NET workforce rule: Ready, Ready with
//! warning or Not ready. Missing qualification is a refusal; damaged readable
//! evidence is a warning. The separate QC qualification gate is the surface that
//! answers NotJudged. Business dates remain `NaiveDate` and audit instants remain
//! UTC. Every write stores its row and audit fact in one transaction; replay
//! protection is supplied by the shared idempotency middleware once mounted.</para>

use std::collections::{BTreeMap, BTreeSet};

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use wms_contract::workforce::DeleteWorkforceRequest;

use crate::auth::CurrentUser;
use crate::db::{PgPool, PgRow, Postgres, Row, Transaction};
use crate::error::{ApiError, ApiResult};
use crate::http_errors::{ApiJson, ApiQuery, NumericId, NumericIdPair};
use crate::materials::{MutationBody, new_operation_id};
use crate::routes::require_user;

const EMPLOYMENT_COLUMNS: &str = "id, org_id, welder_id, start_date, end_date, status, \
     employment_type, role, role_title, grade, notes, created_at, created_by, updated_at, \
     updated_by, version";
const AVAILABILITY_COLUMNS: &str = "id, org_id, welder_id, start_date, end_date, kind, status, \
     reason, notes, created_at, created_by, updated_at, updated_by, version";
const TRAINING_COLUMNS: &str = "id, org_id, welder_id, training_type, provider, completed_date, \
     valid_until, certificate_ref, notes, created_at, created_by, updated_at, updated_by, version";

// ------------------------------------------------------------------- contracts

#[derive(Debug, Clone, Serialize)]
pub struct EmploymentDto {
    pub id: i64,
    #[serde(rename = "welderId")]
    pub welder_id: i64,
    #[serde(rename = "startDate")]
    pub start_date: NaiveDate,
    #[serde(rename = "endDate")]
    pub end_date: Option<NaiveDate>,
    pub status: String,
    #[serde(rename = "employmentType")]
    pub employment_type: String,
    pub role: Option<String>,
    #[serde(rename = "roleTitle")]
    pub role_title: Option<String>,
    pub grade: Option<String>,
    pub notes: Option<String>,
    #[serde(rename = "coversToday")]
    pub covers_today: bool,
    #[serde(rename = "createdAt")]
    pub created_at: Value,
    #[serde(rename = "createdBy")]
    pub created_by: Option<i64>,
    #[serde(rename = "updatedAt")]
    pub updated_at: Value,
    #[serde(rename = "updatedBy")]
    pub updated_by: Option<i64>,
    pub version: i32,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CreateEmploymentRequest {
    #[serde(rename = "welderId", alias = "WelderId", default)]
    pub welder_id: i64,
    #[serde(rename = "startDate", alias = "StartDate", default)]
    pub start_date: Option<NaiveDate>,
    #[serde(rename = "endDate", alias = "EndDate", default)]
    pub end_date: Option<NaiveDate>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(rename = "employmentType", alias = "EmploymentType", default)]
    pub employment_type: Option<String>,
    #[serde(default)]
    pub role: Option<String>,
    #[serde(rename = "roleTitle", alias = "RoleTitle", default)]
    pub role_title: Option<String>,
    #[serde(default)]
    pub grade: Option<String>,
    #[serde(default)]
    pub notes: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct UpdateEmploymentRequest {
    pub version: i32,
    #[serde(rename = "startDate", default)]
    pub start_date: Option<NaiveDate>,
    #[serde(rename = "endDate", default)]
    pub end_date: Option<NaiveDate>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(rename = "employmentType", default)]
    pub employment_type: Option<String>,
    #[serde(default)]
    pub role: Option<String>,
    #[serde(rename = "roleTitle", default)]
    pub role_title: Option<String>,
    #[serde(default)]
    pub grade: Option<String>,
    #[serde(default)]
    pub notes: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AvailabilityDto {
    pub id: i64,
    #[serde(rename = "welderId")]
    pub welder_id: i64,
    #[serde(rename = "startDate")]
    pub start_date: NaiveDate,
    #[serde(rename = "endDate")]
    pub end_date: Option<NaiveDate>,
    pub kind: String,
    pub status: Option<String>,
    pub reason: String,
    pub notes: Option<String>,
    #[serde(rename = "todayStatus")]
    pub today_status: String,
    #[serde(rename = "createdAt")]
    pub created_at: Value,
    #[serde(rename = "createdBy")]
    pub created_by: Option<i64>,
    #[serde(rename = "updatedAt")]
    pub updated_at: Value,
    #[serde(rename = "updatedBy")]
    pub updated_by: Option<i64>,
    pub version: i32,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CreateAvailabilityRequest {
    #[serde(rename = "welderId", alias = "WelderId", default)]
    pub welder_id: i64,
    #[serde(rename = "startDate", alias = "StartDate", default)]
    pub start_date: Option<NaiveDate>,
    #[serde(rename = "endDate", alias = "EndDate", default)]
    pub end_date: Option<NaiveDate>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub notes: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct UpdateAvailabilityRequest {
    pub version: i32,
    #[serde(rename = "startDate", default)]
    pub start_date: Option<NaiveDate>,
    #[serde(rename = "endDate", default)]
    pub end_date: Option<NaiveDate>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub notes: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AvailabilityResultDto {
    #[serde(rename = "welderId")]
    pub welder_id: i64,
    pub on: NaiveDate,
    pub status: String,
    pub reasons: Vec<String>,
    pub blocks: Vec<AvailabilityDto>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TrainingDto {
    pub id: i64,
    #[serde(rename = "welderId")]
    pub welder_id: i64,
    #[serde(rename = "trainingType")]
    pub training_type: String,
    pub provider: Option<String>,
    #[serde(rename = "completedDate")]
    pub completed_date: NaiveDate,
    #[serde(rename = "validUntil")]
    pub valid_until: Option<NaiveDate>,
    #[serde(rename = "certificateRef")]
    pub certificate_ref: Option<String>,
    pub notes: Option<String>,
    pub status: String,
    #[serde(rename = "createdAt")]
    pub created_at: Value,
    #[serde(rename = "createdBy")]
    pub created_by: Option<i64>,
    #[serde(rename = "updatedAt")]
    pub updated_at: Value,
    #[serde(rename = "updatedBy")]
    pub updated_by: Option<i64>,
    pub version: i32,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CreateTrainingRequest {
    #[serde(rename = "welderId", alias = "WelderId", default)]
    pub welder_id: i64,
    #[serde(rename = "trainingType", alias = "TrainingType", default)]
    pub training_type: Option<String>,
    #[serde(rename = "completedDate", alias = "CompletedDate", default)]
    pub completed_date: Option<NaiveDate>,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(rename = "validUntil", alias = "ValidUntil", default)]
    pub valid_until: Option<NaiveDate>,
    #[serde(rename = "certificateRef", alias = "CertificateRef", default)]
    pub certificate_ref: Option<String>,
    #[serde(default)]
    pub notes: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct UpdateTrainingRequest {
    pub version: i32,
    #[serde(rename = "trainingType", default)]
    pub training_type: Option<String>,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(rename = "completedDate", default)]
    pub completed_date: Option<NaiveDate>,
    #[serde(rename = "validUntil", default)]
    pub valid_until: Option<NaiveDate>,
    #[serde(rename = "certificateRef", default)]
    pub certificate_ref: Option<String>,
    #[serde(default)]
    pub notes: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ReadinessDto {
    #[serde(rename = "welderId")]
    pub welder_id: i64,
    pub name: String,
    pub on: NaiveDate,
    /// `Ready`, `Ready with warning` or `Not ready`.
    pub status: String,
    pub reasons: Vec<String>,
    pub warnings: Vec<String>,
}

// -------------------------------------------------------------- pure-rule port
//
// These private adapters preserve the canonical .NET workforce rules until their
// public signatures are added to wms-contract/wms-core. They accept typed dates
// and produce typed results; SQL only fetches evidence. Once the shared module is
// extended, these bodies become one-line calls and the parity tests stay unchanged.

#[derive(Debug, Clone)]
struct EmploymentPeriod {
    id: Option<i64>,
    welder_id: Option<i64>,
    start: Option<NaiveDate>,
    end: Option<NaiveDate>,
    status: Option<String>,
    employment_type: Option<String>,
    role: Option<String>,
    grade: Option<String>,
    notes: Option<String>,
}

impl EmploymentPeriod {
    fn from_row(row: &EmploymentRow) -> Self {
        Self {
            id: Some(row.id),
            welder_id: Some(row.welder_id),
            start: Some(row.start_date),
            end: row.end_date,
            status: Some(row.status.clone()),
            employment_type: Some(row.employment_type.clone()),
            role: row.role.clone(),
            grade: row.grade.clone(),
            notes: row.notes.clone(),
        }
    }

    fn readable(&self) -> bool {
        self.start.is_some()
            && self
                .end
                .is_none_or(|end| self.start.is_some_and(|start| end >= start))
    }

    fn covers(&self, day: NaiveDate) -> bool {
        self.start.is_some_and(|start| start <= day) && self.end.is_none_or(|end| day <= end)
    }
}

#[derive(Debug, Clone)]
pub struct AvailabilityBlockRuleInput {
    pub start: Option<NaiveDate>,
    pub end: Option<NaiveDate>,
    pub status: Option<String>,
    pub kind: String,
    pub reason: String,
}

impl AvailabilityBlockRuleInput {
    fn readable(&self) -> bool {
        self.start.is_some()
            && self
                .end
                .is_none_or(|end| self.start.is_some_and(|start| end >= start))
    }
}

fn overlaps(
    left_start: Option<NaiveDate>,
    left_end: Option<NaiveDate>,
    right_start: Option<NaiveDate>,
    right_end: Option<NaiveDate>,
) -> bool {
    let (Some(left_start), Some(right_start)) = (left_start, right_start) else {
        return false;
    };
    left_start <= right_end.unwrap_or(NaiveDate::MAX)
        && right_start <= left_end.unwrap_or(NaiveDate::MAX)
}

fn text_check(
    errors: &mut Vec<String>,
    value: Option<&str>,
    label: &str,
    max_chars: usize,
    required: bool,
) {
    let Some(value) = value else {
        if required {
            errors.push(format!("{label} is required."));
        }
        return;
    };
    let trimmed = value.trim();
    if required && trimmed.is_empty() {
        errors.push(format!("{label} is required."));
        return;
    }
    if trimmed.chars().count() > max_chars {
        errors.push(format!(
            "{label} must be {} characters or fewer.",
            if max_chars == 2000 {
                "2,000".to_string()
            } else {
                max_chars.to_string()
            }
        ));
    }
}

fn validate_employment(period: &EmploymentPeriod) -> Vec<String> {
    let mut errors = Vec::new();
    if period.welder_id.is_some_and(|id| id <= 0) {
        errors.push("Welder must be a positive integer.".into());
    }
    let Some(start) = period.start else {
        errors.push("Start date is required.".into());
        return errors;
    };
    if period.end.is_some_and(|end| end < start) {
        errors.push("End date must be on or after start date.".into());
    }
    if period
        .status
        .as_deref()
        .is_some_and(|status| !matches!(status, "Active" | "Ended"))
    {
        errors.push("Employment status must be Active or Ended.".into());
    }
    if period
        .employment_type
        .as_deref()
        .is_some_and(|kind| !matches!(kind, "Employee" | "Subcontractor" | "Unspecified"))
    {
        errors.push("Employment type must be Employee, Subcontractor or Unspecified.".into());
    }
    text_check(&mut errors, period.role.as_deref(), "Role", 120, false);
    text_check(&mut errors, period.grade.as_deref(), "Grade", 80, false);
    text_check(&mut errors, period.notes.as_deref(), "Notes", 2000, false);
    errors
}

fn validate_employment_timeline(periods: &[EmploymentPeriod]) -> Vec<String> {
    let mut errors = Vec::new();
    for (index, period) in periods.iter().enumerate() {
        errors.extend(
            validate_employment(period)
                .into_iter()
                .map(|error| format!("Employment {}: {error}", index + 1)),
        );
    }
    let mut indexed: Vec<_> = periods.iter().enumerate().collect();
    indexed.sort_by_key(|(_, period)| (period.start, period.id.unwrap_or(0)));
    for left in 0..indexed.len() {
        for right in (left + 1)..indexed.len() {
            let (left_index, left_period) = indexed[left];
            let (right_index, right_period) = indexed[right];
            if overlaps(
                left_period.start,
                left_period.end,
                right_period.start,
                right_period.end,
            ) {
                errors.push(format!(
                    "Employment periods {} and {} overlap.",
                    left_index + 1,
                    right_index + 1
                ));
            }
        }
    }
    if periods.iter().filter(|period| period.end.is_none()).count() > 1 {
        errors.push("Only one employment period may be open-ended.".into());
    }
    errors
        .into_iter()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

fn validate_availability(block: &AvailabilityBlockRuleInput) -> Vec<String> {
    let mut errors = Vec::new();
    let Some(start) = block.start else {
        errors.push("Start date must be a valid date in YYYY-MM-DD format.".into());
        return errors;
    };
    if block.end.is_some_and(|end| end < start) {
        errors.push("End date must be on or after start date.".into());
    }
    if block
        .status
        .as_deref()
        .is_some_and(|status| !matches!(status, "On Leave" | "Unavailable"))
    {
        errors.push("Availability status must be On Leave or Unavailable.".into());
    }
    if !matches!(block.kind.as_str(), "Unavailable" | "Warning") {
        errors.push("Availability kind must be Unavailable or Warning.".into());
    }
    text_check(&mut errors, Some(&block.reason), "Reason", 500, true);
    errors
}

fn resolve_availability(
    blocks: &[AvailabilityBlockRuleInput],
    on: NaiveDate,
) -> (String, Vec<String>) {
    let touching: Vec<_> = blocks
        .iter()
        .filter(|block| overlaps(block.start, block.end, Some(on), Some(on)))
        .collect();
    let unavailable: Vec<_> = touching
        .iter()
        .copied()
        .filter(|block| {
            block.kind == "Unavailable"
                || matches!(block.status.as_deref(), Some("On Leave" | "Unavailable"))
        })
        .collect();
    let has_unavailable = !unavailable.is_empty();
    let has_touching = !touching.is_empty();
    let relevant = if has_unavailable {
        unavailable
    } else {
        touching
            .into_iter()
            .filter(|block| block.kind == "Warning")
            .collect::<Vec<_>>()
    };
    let status = if has_unavailable {
        "Unavailable"
    } else if has_touching {
        "Warning"
    } else {
        "Available"
    };
    let reasons = relevant
        .iter()
        .map(|block| block.reason.trim())
        .filter(|reason| !reason.is_empty())
        .map(str::to_string)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    (status.to_string(), reasons)
}

fn validate_training(
    welder_id: i64,
    training_type: Option<&str>,
    provider: Option<&str>,
    completed: Option<NaiveDate>,
    valid_until: Option<NaiveDate>,
    certificate_ref: Option<&str>,
    notes: Option<&str>,
) -> Vec<String> {
    let mut errors = Vec::new();
    if welder_id <= 0 {
        errors.push("Welder id is required.".into());
    }
    text_check(&mut errors, training_type, "Training type", 200, true);
    text_check(&mut errors, provider, "Provider", 200, false);
    text_check(
        &mut errors,
        certificate_ref,
        "Certificate reference",
        200,
        false,
    );
    text_check(&mut errors, notes, "Notes", 2000, false);
    let Some(completed) = completed else {
        errors.push("Completed date must be a valid date in YYYY-MM-DD format.".into());
        return errors;
    };
    if valid_until.is_some_and(|until| until < completed) {
        errors.push("Valid until must be on or after completed date.".into());
    }
    errors
}

fn training_status(valid_until: Option<NaiveDate>, today: NaiveDate) -> String {
    let Some(until) = valid_until else {
        return "No Expiry".into();
    };
    let days = (until - today).num_days();
    if days < 0 {
        "Expired"
    } else if days <= 30 {
        "Expiring Soon"
    } else {
        "Current"
    }
    .into()
}

fn assess_readiness(
    on: NaiveDate,
    welder_status: &str,
    periods: &[EmploymentPeriod],
    blocks: &[AvailabilityBlockRuleInput],
    certificates: &[String],
    require_qualification: bool,
) -> (String, Vec<String>, Vec<String>) {
    let mut reasons = Vec::new();
    let mut warnings = Vec::new();
    match welder_status {
        "Blacklist" => reasons.push("The welder is blacklisted.".into()),
        "Inactive" => reasons.push("The welder profile is inactive.".into()),
        _ => {}
    }

    // .NET treats an empty repository result as "the employment dimension was
    // not supplied", not as proof that the welder has no employment. A period
    // list that exists but has readable rows covering no day is a real refusal.
    if !periods.is_empty() {
        let unreadable = periods.iter().filter(|period| !period.readable()).count();
        if unreadable > 0 {
            warnings.push(unreadable_note(unreadable, "employment period"));
        }
        let usable: Vec<_> = periods.iter().filter(|period| period.readable()).collect();
        if !usable.is_empty() && !usable.iter().any(|period| period.covers(on)) {
            reasons.push("No employment period covers the requested date.".into());
        }
    }

    let unreadable_blocks = blocks.iter().filter(|block| !block.readable()).count();
    if unreadable_blocks > 0 {
        warnings.push(unreadable_note(unreadable_blocks, "availability block"));
    }
    let usable_blocks: Vec<_> = blocks
        .iter()
        .filter(|block| block.readable())
        .cloned()
        .collect();
    let (availability, availability_reasons) = resolve_availability(&usable_blocks, on);
    if availability == "Unavailable" {
        reasons.extend(
            availability_reasons
                .into_iter()
                .map(|reason| format!("Unavailable: {reason}")),
        );
    } else if availability == "Warning" {
        warnings.extend(
            availability_reasons
                .into_iter()
                .map(|reason| format!("Availability warning: {reason}")),
        );
    }

    if require_qualification {
        let usable: Vec<_> = certificates
            .iter()
            .filter(|status| matches!(status.as_str(), "Active" | "Expiring Soon"))
            .collect();
        if usable.is_empty() {
            reasons.push("No active qualification is available.".into());
        }
        if usable
            .iter()
            .any(|status| status.as_str() == "Expiring Soon")
        {
            warnings.push("A qualification is expiring soon.".into());
        }
        if certificates.iter().any(|status| status == "Invalid data") {
            warnings.push("A certificate has invalid data and needs review.".into());
        }
    }

    let reasons = deduplicate(reasons);
    let warnings = deduplicate(warnings);
    // ReadinessRules.Assess has exactly three operational labels. Missing
    // qualification is a factual refusal; damaged readable evidence is a warning.
    // QC qualification is the separate NotJudged gate and must not leak here.
    let status = if !reasons.is_empty() {
        "Not ready"
    } else if !warnings.is_empty() {
        "Ready with warning"
    } else {
        "Ready"
    };
    (status.into(), reasons, warnings)
}

fn unreadable_note(count: usize, noun: &str) -> String {
    format!(
        "{count} {noun}{} an unreadable date and {} left out of this check. Fix the date in the welder profile.",
        if count == 1 { " has" } else { "s have" },
        if count == 1 { "was" } else { "were" }
    )
}

fn deduplicate(values: Vec<String>) -> Vec<String> {
    values
        .into_iter()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

// -------------------------------------------------------------------- SQL rows

#[derive(Debug, Clone)]
pub struct EmploymentRow {
    pub id: i64,
    pub org_id: i64,
    pub welder_id: i64,
    pub start_date: NaiveDate,
    pub end_date: Option<NaiveDate>,
    pub status: String,
    pub employment_type: String,
    pub role: Option<String>,
    pub role_title: Option<String>,
    pub grade: Option<String>,
    pub notes: Option<String>,
    pub created_at: DateTime<Utc>,
    pub created_by: Option<i64>,
    pub updated_at: DateTime<Utc>,
    pub updated_by: Option<i64>,
    pub version: i32,
}

#[derive(Debug, Clone)]
pub struct AvailabilityRow {
    pub id: i64,
    pub org_id: i64,
    pub welder_id: i64,
    pub start_date: NaiveDate,
    pub end_date: Option<NaiveDate>,
    pub kind: String,
    pub status: Option<String>,
    pub reason: String,
    pub notes: Option<String>,
    pub created_at: DateTime<Utc>,
    pub created_by: Option<i64>,
    pub updated_at: DateTime<Utc>,
    pub updated_by: Option<i64>,
    pub version: i32,
}

#[derive(Debug, Clone)]
pub struct TrainingRow {
    pub id: i64,
    pub org_id: i64,
    pub welder_id: i64,
    pub training_type: String,
    pub provider: Option<String>,
    pub completed_date: NaiveDate,
    pub valid_until: Option<NaiveDate>,
    pub certificate_ref: Option<String>,
    pub notes: Option<String>,
    pub created_at: DateTime<Utc>,
    pub created_by: Option<i64>,
    pub updated_at: DateTime<Utc>,
    pub updated_by: Option<i64>,
    pub version: i32,
}

#[derive(Debug, Clone)]
pub struct WelderRow {
    pub id: i64,
    pub name: String,
    pub status: String,
}

fn map_employment(row: PgRow) -> EmploymentRow {
    EmploymentRow {
        id: row.get("id"),
        org_id: row.get("org_id"),
        welder_id: row.get("welder_id"),
        start_date: row.get("start_date"),
        end_date: row.get("end_date"),
        status: row.get("status"),
        employment_type: row.get("employment_type"),
        role: row.get("role"),
        role_title: row.get("role_title"),
        grade: row.get("grade"),
        notes: row.get("notes"),
        created_at: row.get("created_at"),
        created_by: row.get("created_by"),
        updated_at: row.get("updated_at"),
        updated_by: row.get("updated_by"),
        version: row.get("version"),
    }
}

fn map_availability(row: PgRow) -> AvailabilityRow {
    AvailabilityRow {
        id: row.get("id"),
        org_id: row.get("org_id"),
        welder_id: row.get("welder_id"),
        start_date: row.get("start_date"),
        end_date: row.get("end_date"),
        kind: row.get("kind"),
        status: row.get("status"),
        reason: row.get("reason"),
        notes: row.get("notes"),
        created_at: row.get("created_at"),
        created_by: row.get("created_by"),
        updated_at: row.get("updated_at"),
        updated_by: row.get("updated_by"),
        version: row.get("version"),
    }
}

fn map_training(row: PgRow) -> TrainingRow {
    TrainingRow {
        id: row.get("id"),
        org_id: row.get("org_id"),
        welder_id: row.get("welder_id"),
        training_type: row.get("training_type"),
        provider: row.get("provider"),
        completed_date: row.get("completed_date"),
        valid_until: row.get("valid_until"),
        certificate_ref: row.get("certificate_ref"),
        notes: row.get("notes"),
        created_at: row.get("created_at"),
        created_by: row.get("created_by"),
        updated_at: row.get("updated_at"),
        updated_by: row.get("updated_by"),
        version: row.get("version"),
    }
}

fn map_welder(row: PgRow) -> WelderRow {
    WelderRow {
        id: row.get("id"),
        name: row.get("name"),
        status: row.get("status"),
    }
}

pub async fn find_welder(pool: &PgPool, id: i64, org_id: i64) -> ApiResult<Option<WelderRow>> {
    Ok(crate::db::query(
        "SELECT id, name, status FROM welder
         WHERE id = $1 AND org_id = $2 AND deleted_at IS NULL",
    )
    .bind(id)
    .bind(org_id)
    .fetch_optional(pool)
    .await?
    .map(map_welder))
}

async fn list_employment(
    pool: &PgPool,
    welder_id: i64,
    org_id: i64,
) -> ApiResult<Vec<EmploymentRow>> {
    Ok(crate::db::query(&format!(
        "SELECT {EMPLOYMENT_COLUMNS} FROM welder_employment
         WHERE welder_id = $1 AND org_id = $2 AND deleted_at IS NULL
         ORDER BY start_date, id"
    ))
    .bind(welder_id)
    .bind(org_id)
    .fetch_all(pool)
    .await?
    .into_iter()
    .map(map_employment)
    .collect())
}

async fn find_employment(pool: &PgPool, id: i64, org_id: i64) -> ApiResult<Option<EmploymentRow>> {
    Ok(crate::db::query(&format!(
        "SELECT {EMPLOYMENT_COLUMNS} FROM welder_employment
         WHERE id = $1 AND org_id = $2 AND deleted_at IS NULL"
    ))
    .bind(id)
    .bind(org_id)
    .fetch_optional(pool)
    .await?
    .map(map_employment))
}

async fn list_availability(
    pool: &PgPool,
    welder_id: i64,
    org_id: i64,
) -> ApiResult<Vec<AvailabilityRow>> {
    Ok(crate::db::query(&format!(
        "SELECT {AVAILABILITY_COLUMNS} FROM availability_block
         WHERE welder_id = $1 AND org_id = $2 AND deleted_at IS NULL
         ORDER BY start_date, id"
    ))
    .bind(welder_id)
    .bind(org_id)
    .fetch_all(pool)
    .await?
    .into_iter()
    .map(map_availability)
    .collect())
}

async fn find_availability(
    pool: &PgPool,
    id: i64,
    org_id: i64,
) -> ApiResult<Option<AvailabilityRow>> {
    Ok(crate::db::query(&format!(
        "SELECT {AVAILABILITY_COLUMNS} FROM availability_block
         WHERE id = $1 AND org_id = $2 AND deleted_at IS NULL"
    ))
    .bind(id)
    .bind(org_id)
    .fetch_optional(pool)
    .await?
    .map(map_availability))
}

async fn list_training(pool: &PgPool, welder_id: i64, org_id: i64) -> ApiResult<Vec<TrainingRow>> {
    Ok(crate::db::query(&format!(
        "SELECT {TRAINING_COLUMNS} FROM training_record
         WHERE welder_id = $1 AND org_id = $2 AND deleted_at IS NULL
         ORDER BY completed_date DESC, id DESC"
    ))
    .bind(welder_id)
    .bind(org_id)
    .fetch_all(pool)
    .await?
    .into_iter()
    .map(map_training)
    .collect())
}

async fn find_training(pool: &PgPool, id: i64, org_id: i64) -> ApiResult<Option<TrainingRow>> {
    Ok(crate::db::query(&format!(
        "SELECT {TRAINING_COLUMNS} FROM training_record
         WHERE id = $1 AND org_id = $2 AND deleted_at IS NULL"
    ))
    .bind(id)
    .bind(org_id)
    .fetch_optional(pool)
    .await?
    .map(map_training))
}

fn block_from_row(row: &AvailabilityRow) -> AvailabilityBlockRuleInput {
    AvailabilityBlockRuleInput {
        start: Some(row.start_date),
        end: row.end_date,
        status: row.status.clone(),
        kind: row.kind.clone(),
        reason: row.reason.clone(),
    }
}

fn employment_dto(row: &EmploymentRow, today: NaiveDate) -> EmploymentDto {
    EmploymentDto {
        id: row.id,
        welder_id: row.welder_id,
        start_date: row.start_date,
        end_date: row.end_date,
        status: row.status.clone(),
        employment_type: row.employment_type.clone(),
        role: row.role.clone(),
        role_title: row.role_title.clone(),
        grade: row.grade.clone(),
        notes: row.notes.clone(),
        covers_today: row.start_date <= today && row.end_date.is_none_or(|end| today <= end),
        created_at: crate::routes::dotnet_utc_json(row.created_at),
        created_by: row.created_by,
        updated_at: crate::routes::dotnet_utc_json(row.updated_at),
        updated_by: row.updated_by,
        version: row.version,
    }
}

fn availability_dto(row: &AvailabilityRow, today_status: &str) -> AvailabilityDto {
    AvailabilityDto {
        id: row.id,
        welder_id: row.welder_id,
        start_date: row.start_date,
        end_date: row.end_date,
        kind: row.kind.clone(),
        status: row.status.clone(),
        reason: row.reason.clone(),
        notes: row.notes.clone(),
        today_status: today_status.to_string(),
        created_at: crate::routes::dotnet_utc_json(row.created_at),
        created_by: row.created_by,
        updated_at: crate::routes::dotnet_utc_json(row.updated_at),
        updated_by: row.updated_by,
        version: row.version,
    }
}

fn training_dto(row: &TrainingRow, today: NaiveDate) -> TrainingDto {
    TrainingDto {
        id: row.id,
        welder_id: row.welder_id,
        training_type: row.training_type.clone(),
        provider: row.provider.clone(),
        completed_date: row.completed_date,
        valid_until: row.valid_until,
        certificate_ref: row.certificate_ref.clone(),
        notes: row.notes.clone(),
        status: training_status(row.valid_until, today),
        created_at: crate::routes::dotnet_utc_json(row.created_at),
        created_by: row.created_by,
        updated_at: crate::routes::dotnet_utc_json(row.updated_at),
        updated_by: row.updated_by,
        version: row.version,
    }
}

fn clean(value: Option<&str>) -> Option<String> {
    wms_core::workforce::clean(value)
}

fn merged(request: Option<&str>, current: Option<&str>) -> Option<String> {
    match request {
        None => current.map(str::to_string),
        Some(value) => clean(Some(value)),
    }
}

// --------------------------------------------------------------- fences/audit

async fn require_welder(pool: &PgPool, id: i64, user: &CurrentUser) -> ApiResult<WelderRow> {
    find_welder(pool, id, user.org_id)
        .await?
        .ok_or_else(|| ApiError::not_found("No such welder."))
}

async fn require_child_welder(
    pool: &PgPool,
    path_welder_id: i64,
    child_welder_id: i64,
    user: &CurrentUser,
) -> ApiResult<WelderRow> {
    let welder = require_welder(pool, path_welder_id, user).await?;
    if child_welder_id != path_welder_id {
        // WorkforceEndpoints validates body-vs-path before it touches any child
        // row: two ways of naming the welder are two ways to disagree, and the
        // caller can fix a field. It is 400 validation_failed, never a 404 that
        // would suggest the welder does not exist.
        return Err(ApiError::invalid(
            "welderId",
            "The welder in the body must be the welder in the path.",
        ));
    }
    Ok(welder)
}

fn audit_document(row: &PgRow, column: &str) -> ApiResult<Value> {
    let text: String = row.get(column);
    serde_json::from_str(&text).map_err(|_| {
        ApiError::new_internal("The workforce row could not be read for its audit entry.")
    })
}

async fn record_audit(
    tx: &mut Transaction<'_, Postgres>,
    org_id: i64,
    entity: &str,
    action: &str,
    before: Option<&Value>,
    after: Option<&Value>,
    actor_id: i64,
) -> ApiResult<()> {
    let documents =
        crate::audit::for_row(entity, action, before, after, Some(actor_id), Some(org_id))?;
    crate::audit::record(
        tx,
        crate::audit::AuditRecord {
            org_id: documents.org_id,
            project_id: documents.project_id,
            operation_id: None,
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

fn unique_constraint(error: &crate::db::Error) -> Option<&str> {
    if let crate::db::Error::Database(database_error) = error
        && database_error.is_unique_violation()
    {
        return Some(database_error.constraint().unwrap_or("unnamed constraint"));
    }
    None
}

fn availability_unique_error(error: &crate::db::Error) -> Option<ApiError> {
    unique_constraint(error).map(|_| {
        ApiError::unique_violation(
            Some("welderId"),
            "This welder already has an identical block for the same dates.",
        )
    })
}

fn training_unique_error(error: &crate::db::Error) -> Option<ApiError> {
    unique_constraint(error).map(|_| {
        ApiError::unique_violation(
            Some("trainingType"),
            "This welder already has a record of that training completed on the same date.",
        )
    })
}

async fn changed_by(
    pool: &PgPool,
    user_id: Option<i64>,
) -> ApiResult<Option<wms_contract::UserRef>> {
    let Some(user_id) = user_id else {
        return Ok(None);
    };
    Ok(
        crate::db::query("SELECT id, display_name FROM app_user WHERE id = $1")
            .bind(user_id)
            .fetch_optional(pool)
            .await?
            .map(|row| wms_contract::UserRef {
                user_id: row.get("id"),
                display_name: row.get("display_name"),
            }),
    )
}

// The import/report service signatures mirror the .NET service calls;
// grouping them into a context struct would not change behavior.
struct ConflictInfo<'a> {
    resource: &'a str,
    label: &'a str,
    id: i64,
    expected_version: i32,
    current_version: i32,
    updated_at: DateTime<Utc>,
    updated_by: Option<i64>,
    current: Value,
}

async fn conflict(pool: &PgPool, info: ConflictInfo<'_>) -> ApiResult<ApiError> {
    let ConflictInfo {
        resource,
        label,
        id,
        expected_version,
        current_version,
        updated_at,
        updated_by,
        current,
    } = info;
    let changed_by = changed_by(pool, updated_by).await?;
    let who = changed_by
        .as_ref()
        .map(|user| user.display_name.as_str())
        .unwrap_or("somebody else");
    Ok(ApiError::conflict(
        format!("This {label} was changed by {who} while you were editing it."),
        wms_contract::ConflictBody {
            resource: resource.into(),
            id,
            expected_version,
            current_version,
            changed_by,
            changed_at: Some(updated_at),
            changed_fields: Vec::new(),
            current: Some(current),
        },
    ))
}

// -------------------------------------------------------------------- handlers

pub async fn list_employment_handler(
    State(state): State<crate::AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    NumericId(welder_id): NumericId,
) -> ApiResult<Json<Vec<EmploymentDto>>> {
    let user = require_user(user.map(axum::Extension))?;
    require_welder(&state.pool, welder_id, &user).await?;
    let today = wms_core::registers::today_local();
    let rows = list_employment(&state.pool, welder_id, user.org_id).await?;
    Ok(Json(
        rows.iter().map(|row| employment_dto(row, today)).collect(),
    ))
}

pub async fn create_employment_handler(
    State(state): State<crate::AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    NumericId(welder_id): NumericId,
    ApiJson(request): ApiJson<CreateEmploymentRequest>,
) -> ApiResult<(StatusCode, Json<MutationBody<EmploymentDto>>)> {
    let user = require_user(user.map(axum::Extension))?;
    require_child_welder(&state.pool, welder_id, request.welder_id, &user).await?;
    let period = EmploymentPeriod {
        id: None,
        welder_id: Some(request.welder_id),
        start: request.start_date,
        end: request.end_date,
        status: request.status.clone(),
        employment_type: request.employment_type.clone(),
        role: request.role.clone(),
        grade: request.grade.clone(),
        notes: request.notes.clone(),
    };
    let errors = validate_employment(&period);
    if !errors.is_empty() {
        return Err(ApiError::validation(employment_field_errors(errors)));
    }
    let mut timeline: Vec<_> = list_employment(&state.pool, welder_id, user.org_id)
        .await?
        .iter()
        .map(EmploymentPeriod::from_row)
        .collect();
    timeline.push(period);
    reject_employment_timeline(&timeline)?;

    let mut tx = state.pool.begin().await?;
    let row = crate::db::query(
        "INSERT INTO welder_employment
            (org_id, welder_id, start_date, end_date, status, employment_type,
             role, role_title, grade, notes, created_by, updated_by)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $11)
         RETURNING id, to_jsonb(welder_employment)::text AS doc",
    )
    .bind(user.org_id)
    .bind(welder_id)
    .bind(request.start_date)
    .bind(request.end_date)
    .bind(request.status.as_deref().unwrap_or("Active"))
    .bind(request.employment_type.as_deref().unwrap_or("Unspecified"))
    .bind(clean(request.role.as_deref()))
    .bind(clean(request.role_title.as_deref()))
    .bind(clean(request.grade.as_deref()))
    .bind(clean(request.notes.as_deref()))
    .bind(user.id)
    .fetch_one(&mut *tx)
    .await?;
    let id: i64 = row.get("id");
    let doc = audit_document(&row, "doc")?;
    record_audit(
        &mut tx,
        user.org_id,
        "welder_employment",
        "create",
        None,
        Some(&doc),
        user.id,
    )
    .await?;
    tx.commit().await?;
    let created = find_employment(&state.pool, id, user.org_id)
        .await?
        .ok_or_else(|| {
            ApiError::new_internal("The employment period vanished right after it was written.")
        })?;
    Ok((
        StatusCode::CREATED,
        Json(MutationBody::committed(
            new_operation_id(),
            employment_dto(&created, wms_core::registers::today_local()),
        )),
    ))
}

pub async fn update_employment_handler(
    State(state): State<crate::AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    NumericIdPair(welder_id, period_id): NumericIdPair,
    ApiJson(request): ApiJson<UpdateEmploymentRequest>,
) -> ApiResult<Json<MutationBody<EmploymentDto>>> {
    let user = require_user(user.map(axum::Extension))?;
    require_welder(&state.pool, welder_id, &user).await?;
    let current = find_employment(&state.pool, period_id, user.org_id)
        .await?
        .filter(|row| row.welder_id == welder_id)
        .ok_or_else(|| ApiError::not_found("No such employment period."))?;
    let start = request.start_date.unwrap_or(current.start_date);
    let end = request.end_date.or(current.end_date);
    let period = EmploymentPeriod {
        id: Some(current.id),
        welder_id: Some(current.welder_id),
        start: Some(start),
        end,
        status: request
            .status
            .clone()
            .or_else(|| Some(current.status.clone())),
        employment_type: request
            .employment_type
            .clone()
            .or_else(|| Some(current.employment_type.clone())),
        role: request.role.clone().or_else(|| current.role.clone()),
        grade: request.grade.clone().or_else(|| current.grade.clone()),
        notes: request.notes.clone().or_else(|| current.notes.clone()),
    };
    let errors = validate_employment(&period);
    if !errors.is_empty() {
        return Err(ApiError::validation(employment_field_errors(errors)));
    }
    let mut timeline: Vec<_> = list_employment(&state.pool, welder_id, user.org_id)
        .await?
        .iter()
        .filter(|row| row.id != current.id)
        .map(EmploymentPeriod::from_row)
        .collect();
    timeline.push(period);
    reject_employment_timeline(&timeline)?;

    let mut tx = state.pool.begin().await?;
    let row = crate::db::query(
        "WITH snapshot AS MATERIALIZED (
             SELECT to_jsonb(e)::text AS doc FROM welder_employment e
             WHERE e.id = $1 AND e.org_id = $2 AND e.welder_id = $3 AND e.deleted_at IS NULL
         )
         UPDATE welder_employment AS e
         SET start_date = $4, end_date = $5, status = $6, employment_type = $7,
             role = $8, role_title = $9, grade = $10, notes = $11,
             updated_at = now(), updated_by = $12, version = e.version + 1
         FROM snapshot
         WHERE e.id = $1 AND e.org_id = $2 AND e.welder_id = $3 AND e.deleted_at IS NULL
           AND e.version = $13
         RETURNING snapshot.doc AS before_doc, to_jsonb(e)::text AS after_doc",
    )
    .bind(period_id)
    .bind(user.org_id)
    .bind(welder_id)
    .bind(start)
    .bind(end)
    .bind(request.status.as_deref().unwrap_or(&current.status))
    .bind(
        request
            .employment_type
            .as_deref()
            .unwrap_or(&current.employment_type),
    )
    .bind(merged(request.role.as_deref(), current.role.as_deref()))
    .bind(merged(
        request.role_title.as_deref(),
        current.role_title.as_deref(),
    ))
    .bind(merged(request.grade.as_deref(), current.grade.as_deref()))
    .bind(merged(request.notes.as_deref(), current.notes.as_deref()))
    .bind(user.id)
    .bind(request.version)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(row) = row else {
        tx.rollback().await.ok();
        return Err(employment_conflict(&state, &current, request.version, welder_id).await?);
    };
    let before_doc = audit_document(&row, "before_doc")?;
    let after_doc = audit_document(&row, "after_doc")?;
    record_audit(
        &mut tx,
        user.org_id,
        "welder_employment",
        "update",
        Some(&before_doc),
        Some(&after_doc),
        user.id,
    )
    .await?;
    tx.commit().await?;
    let updated = find_employment(&state.pool, period_id, user.org_id)
        .await?
        .ok_or_else(|| {
            ApiError::new_internal("The employment period vanished right after it was updated.")
        })?;
    Ok(Json(MutationBody::committed(
        new_operation_id(),
        employment_dto(&updated, wms_core::registers::today_local()),
    )))
}

pub async fn delete_employment_handler(
    State(state): State<crate::AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    NumericIdPair(welder_id, period_id): NumericIdPair,
    ApiJson(request): ApiJson<DeleteWorkforceRequest>,
) -> ApiResult<StatusCode> {
    let user = require_user(user.map(axum::Extension))?;
    require_welder(&state.pool, welder_id, &user).await?;
    let current = find_employment(&state.pool, period_id, user.org_id)
        .await?
        .filter(|row| row.welder_id == welder_id)
        .ok_or_else(|| ApiError::not_found("No such employment period."))?;
    let mut tx = state.pool.begin().await?;
    let row = crate::db::query(
        "WITH snapshot AS MATERIALIZED (
             SELECT to_jsonb(e)::text AS doc FROM welder_employment e
             WHERE e.id = $1 AND e.org_id = $2 AND e.welder_id = $3 AND e.deleted_at IS NULL
         )
         UPDATE welder_employment AS e
         SET deleted_at = now(), deleted_by = $4, updated_at = now(), updated_by = $4,
             version = e.version + 1
         FROM snapshot
         WHERE e.id = $1 AND e.org_id = $2 AND e.welder_id = $3 AND e.deleted_at IS NULL
           AND e.version = $5
         RETURNING snapshot.doc AS before_doc, to_jsonb(e)::text AS after_doc",
    )
    .bind(period_id)
    .bind(user.org_id)
    .bind(welder_id)
    .bind(user.id)
    .bind(request.version)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(row) = row else {
        tx.rollback().await.ok();
        return Err(employment_conflict(&state, &current, request.version, welder_id).await?);
    };
    let before_doc = audit_document(&row, "before_doc")?;
    let after_doc = audit_document(&row, "after_doc")?;
    record_audit(
        &mut tx,
        user.org_id,
        "welder_employment",
        "delete",
        Some(&before_doc),
        Some(&after_doc),
        user.id,
    )
    .await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn get_availability_handler(
    State(state): State<crate::AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    NumericId(welder_id): NumericId,
    ApiQuery(query): ApiQuery<AvailabilityQuery>,
) -> ApiResult<Json<AvailabilityResultDto>> {
    let user = require_user(user.map(axum::Extension))?;
    require_welder(&state.pool, welder_id, &user).await?;
    let on = parse_day(query.on.as_deref())?;
    let rows = list_availability(&state.pool, welder_id, user.org_id).await?;
    let blocks: Vec<_> = rows.iter().map(block_from_row).collect();
    let (status, reasons) = resolve_availability(&blocks, on);
    Ok(Json(AvailabilityResultDto {
        welder_id,
        on,
        status: status.clone(),
        reasons,
        blocks: rows
            .iter()
            .map(|row| availability_dto(row, &status))
            .collect(),
    }))
}

pub async fn list_availability_blocks_handler(
    State(state): State<crate::AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    NumericId(welder_id): NumericId,
) -> ApiResult<Json<Vec<AvailabilityDto>>> {
    let user = require_user(user.map(axum::Extension))?;
    require_welder(&state.pool, welder_id, &user).await?;
    let rows = list_availability(&state.pool, welder_id, user.org_id).await?;
    let blocks: Vec<_> = rows.iter().map(block_from_row).collect();
    let (status, _) = resolve_availability(&blocks, wms_core::registers::today_local());
    Ok(Json(
        rows.iter()
            .map(|row| availability_dto(row, &status))
            .collect(),
    ))
}

pub async fn create_availability_handler(
    State(state): State<crate::AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    NumericId(welder_id): NumericId,
    ApiJson(request): ApiJson<CreateAvailabilityRequest>,
) -> ApiResult<(StatusCode, Json<MutationBody<AvailabilityDto>>)> {
    let user = require_user(user.map(axum::Extension))?;
    require_child_welder(&state.pool, welder_id, request.welder_id, &user).await?;
    let block = AvailabilityBlockRuleInput {
        start: request.start_date,
        end: request.end_date,
        status: request.status.clone(),
        kind: request.kind.clone().unwrap_or_else(|| "Unavailable".into()),
        reason: request.reason.clone().unwrap_or_default(),
    };
    let mut errors = validate_availability(&block);
    if request.welder_id <= 0 {
        errors.push("Welder must be a positive integer.".into());
    }
    if !errors.is_empty() {
        return Err(ApiError::validation(availability_field_errors(errors)));
    }
    reject_overlapping_availability(&state, welder_id, &user, &block, None).await?;

    let mut tx = state.pool.begin().await?;
    let row = crate::db::query(
        "INSERT INTO availability_block
            (org_id, welder_id, start_date, end_date, kind, status, reason, notes, created_by, updated_by)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $9)
         RETURNING id, to_jsonb(availability_block)::text AS doc",
    )
    .bind(user.org_id)
    .bind(welder_id)
    .bind(request.start_date)
    .bind(request.end_date)
    .bind(request.kind.as_deref().unwrap_or("Unavailable"))
    .bind(clean(request.status.as_deref()))
    .bind(request.reason.as_deref().unwrap_or_default().trim())
    .bind(clean(request.notes.as_deref()))
    .bind(user.id)
    .fetch_one(&mut *tx)
    .await
    .map_err(|error| availability_unique_error(&error).unwrap_or_else(|| ApiError::from(error)))?;
    let id: i64 = row.get("id");
    let doc = audit_document(&row, "doc")?;
    record_audit(
        &mut tx,
        user.org_id,
        "availability_block",
        "create",
        None,
        Some(&doc),
        user.id,
    )
    .await?;
    tx.commit().await?;
    let created = find_availability(&state.pool, id, user.org_id)
        .await?
        .ok_or_else(|| {
            ApiError::new_internal("The availability block vanished right after it was written.")
        })?;
    Ok((
        StatusCode::CREATED,
        Json(MutationBody::committed(
            new_operation_id(),
            availability_dto(&created, "Available"),
        )),
    ))
}

pub async fn update_availability_handler(
    State(state): State<crate::AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    NumericIdPair(welder_id, block_id): NumericIdPair,
    ApiJson(request): ApiJson<UpdateAvailabilityRequest>,
) -> ApiResult<Json<MutationBody<AvailabilityDto>>> {
    let user = require_user(user.map(axum::Extension))?;
    require_welder(&state.pool, welder_id, &user).await?;
    let current = find_availability(&state.pool, block_id, user.org_id)
        .await?
        .filter(|row| row.welder_id == welder_id)
        .ok_or_else(|| ApiError::not_found("No such availability block."))?;
    let block = AvailabilityBlockRuleInput {
        start: Some(request.start_date.unwrap_or(current.start_date)),
        end: request.end_date.or(current.end_date),
        status: request.status.clone().or_else(|| current.status.clone()),
        kind: request.kind.clone().unwrap_or_else(|| current.kind.clone()),
        reason: request
            .reason
            .clone()
            .unwrap_or_else(|| current.reason.clone()),
    };
    let errors = validate_availability(&block);
    if !errors.is_empty() {
        return Err(ApiError::validation(availability_field_errors(errors)));
    }
    reject_overlapping_availability(&state, welder_id, &user, &block, Some(current.id)).await?;

    let mut tx = state.pool.begin().await?;
    let row = crate::db::query(
        "WITH snapshot AS MATERIALIZED (
             SELECT to_jsonb(a)::text AS doc FROM availability_block a
             WHERE a.id = $1 AND a.org_id = $2 AND a.welder_id = $3 AND a.deleted_at IS NULL
         )
         UPDATE availability_block AS a
         SET start_date = $4, end_date = $5, kind = $6, status = $7, reason = $8, notes = $9,
             updated_at = now(), updated_by = $10, version = a.version + 1
         FROM snapshot
         WHERE a.id = $1 AND a.org_id = $2 AND a.welder_id = $3 AND a.deleted_at IS NULL
           AND a.version = $11
         RETURNING snapshot.doc AS before_doc, to_jsonb(a)::text AS after_doc",
    )
    .bind(block_id)
    .bind(user.org_id)
    .bind(welder_id)
    .bind(block.start)
    .bind(block.end)
    .bind(&block.kind)
    .bind(request.status.as_deref().or(current.status.as_deref()))
    .bind(&block.reason)
    .bind(merged(request.notes.as_deref(), current.notes.as_deref()))
    .bind(user.id)
    .bind(request.version)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|error| availability_unique_error(&error).unwrap_or_else(|| ApiError::from(error)))?;
    let Some(row) = row else {
        tx.rollback().await.ok();
        return Err(availability_conflict(&state, &current, request.version, welder_id).await?);
    };
    let before_doc = audit_document(&row, "before_doc")?;
    let after_doc = audit_document(&row, "after_doc")?;
    record_audit(
        &mut tx,
        user.org_id,
        "availability_block",
        "update",
        Some(&before_doc),
        Some(&after_doc),
        user.id,
    )
    .await?;
    tx.commit().await?;
    let updated = find_availability(&state.pool, block_id, user.org_id)
        .await?
        .ok_or_else(|| {
            ApiError::new_internal("The availability block vanished right after it was updated.")
        })?;
    Ok(Json(MutationBody::committed(
        new_operation_id(),
        availability_dto(&updated, "Available"),
    )))
}

pub async fn delete_availability_handler(
    State(state): State<crate::AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    NumericIdPair(welder_id, block_id): NumericIdPair,
    ApiJson(request): ApiJson<DeleteWorkforceRequest>,
) -> ApiResult<StatusCode> {
    let user = require_user(user.map(axum::Extension))?;
    require_welder(&state.pool, welder_id, &user).await?;
    let current = find_availability(&state.pool, block_id, user.org_id)
        .await?
        .filter(|row| row.welder_id == welder_id)
        .ok_or_else(|| ApiError::not_found("No such availability block."))?;
    let mut tx = state.pool.begin().await?;
    let row = crate::db::query(
        "WITH snapshot AS MATERIALIZED (
             SELECT to_jsonb(a)::text AS doc FROM availability_block a
             WHERE a.id = $1 AND a.org_id = $2 AND a.welder_id = $3 AND a.deleted_at IS NULL
         )
         UPDATE availability_block AS a
         SET deleted_at = now(), deleted_by = $4, updated_at = now(), updated_by = $4,
             version = a.version + 1
         FROM snapshot
         WHERE a.id = $1 AND a.org_id = $2 AND a.welder_id = $3 AND a.deleted_at IS NULL
           AND a.version = $5
         RETURNING snapshot.doc AS before_doc, to_jsonb(a)::text AS after_doc",
    )
    .bind(block_id)
    .bind(user.org_id)
    .bind(welder_id)
    .bind(user.id)
    .bind(request.version)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(row) = row else {
        tx.rollback().await.ok();
        return Err(availability_conflict(&state, &current, request.version, welder_id).await?);
    };
    let before_doc = audit_document(&row, "before_doc")?;
    let after_doc = audit_document(&row, "after_doc")?;
    record_audit(
        &mut tx,
        user.org_id,
        "availability_block",
        "delete",
        Some(&before_doc),
        Some(&after_doc),
        user.id,
    )
    .await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn list_training_handler(
    State(state): State<crate::AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    NumericId(welder_id): NumericId,
) -> ApiResult<Json<Vec<TrainingDto>>> {
    let user = require_user(user.map(axum::Extension))?;
    require_welder(&state.pool, welder_id, &user).await?;
    let rows = list_training(&state.pool, welder_id, user.org_id).await?;
    let today = wms_core::registers::today_local();
    Ok(Json(
        rows.iter().map(|row| training_dto(row, today)).collect(),
    ))
}

pub async fn create_training_handler(
    State(state): State<crate::AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    NumericId(welder_id): NumericId,
    ApiJson(request): ApiJson<CreateTrainingRequest>,
) -> ApiResult<(StatusCode, Json<MutationBody<TrainingDto>>)> {
    let user = require_user(user.map(axum::Extension))?;
    require_child_welder(&state.pool, welder_id, request.welder_id, &user).await?;
    let errors = validate_training(
        request.welder_id,
        request.training_type.as_deref(),
        request.provider.as_deref(),
        request.completed_date,
        request.valid_until,
        request.certificate_ref.as_deref(),
        request.notes.as_deref(),
    );
    if !errors.is_empty() {
        return Err(ApiError::validation(training_field_errors(errors)));
    }
    let training_type = request
        .training_type
        .as_deref()
        .unwrap_or_default()
        .trim()
        .to_string();
    let mut tx = state.pool.begin().await?;
    let row = crate::db::query(
        "INSERT INTO training_record
            (org_id, welder_id, training_type, provider, completed_date, valid_until,
             certificate_ref, notes, created_by, updated_by)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $9)
         RETURNING id, to_jsonb(training_record)::text AS doc",
    )
    .bind(user.org_id)
    .bind(welder_id)
    .bind(&training_type)
    .bind(clean(request.provider.as_deref()))
    .bind(request.completed_date)
    .bind(request.valid_until)
    .bind(clean(request.certificate_ref.as_deref()))
    .bind(clean(request.notes.as_deref()))
    .bind(user.id)
    .fetch_one(&mut *tx)
    .await
    .map_err(|error| training_unique_error(&error).unwrap_or_else(|| ApiError::from(error)))?;
    let id: i64 = row.get("id");
    let doc = audit_document(&row, "doc")?;
    record_audit(
        &mut tx,
        user.org_id,
        "training_record",
        "create",
        None,
        Some(&doc),
        user.id,
    )
    .await?;
    tx.commit().await?;
    let created = find_training(&state.pool, id, user.org_id)
        .await?
        .ok_or_else(|| {
            ApiError::new_internal("The training record vanished right after it was written.")
        })?;
    Ok((
        StatusCode::CREATED,
        Json(MutationBody::committed(
            new_operation_id(),
            training_dto(&created, wms_core::registers::today_local()),
        )),
    ))
}

pub async fn update_training_handler(
    State(state): State<crate::AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    NumericIdPair(welder_id, training_id): NumericIdPair,
    ApiJson(request): ApiJson<UpdateTrainingRequest>,
) -> ApiResult<Json<MutationBody<TrainingDto>>> {
    let user = require_user(user.map(axum::Extension))?;
    require_welder(&state.pool, welder_id, &user).await?;
    let current = find_training(&state.pool, training_id, user.org_id)
        .await?
        .filter(|row| row.welder_id == welder_id)
        .ok_or_else(|| ApiError::not_found("No such training record."))?;
    let training_type = request
        .training_type
        .clone()
        .unwrap_or_else(|| current.training_type.clone());
    let provider = request
        .provider
        .clone()
        .or_else(|| current.provider.clone());
    let completed = request.completed_date.unwrap_or(current.completed_date);
    let valid_until = request.valid_until.or(current.valid_until);
    let certificate_ref = request
        .certificate_ref
        .clone()
        .or_else(|| current.certificate_ref.clone());
    let notes = request.notes.clone().or_else(|| current.notes.clone());
    let errors = validate_training(
        current.welder_id,
        Some(&training_type),
        provider.as_deref(),
        Some(completed),
        valid_until,
        certificate_ref.as_deref(),
        notes.as_deref(),
    );
    if !errors.is_empty() {
        return Err(ApiError::validation(training_field_errors(errors)));
    }
    let mut tx = state.pool.begin().await?;
    let row = crate::db::query(
        "WITH snapshot AS MATERIALIZED (
             SELECT to_jsonb(t)::text AS doc FROM training_record t
             WHERE t.id = $1 AND t.org_id = $2 AND t.welder_id = $3 AND t.deleted_at IS NULL
         )
         UPDATE training_record AS t
         SET training_type = $4, provider = $5, completed_date = $6, valid_until = $7,
             certificate_ref = $8, notes = $9,
             updated_at = now(), updated_by = $10, version = t.version + 1
         FROM snapshot
         WHERE t.id = $1 AND t.org_id = $2 AND t.welder_id = $3 AND t.deleted_at IS NULL
           AND t.version = $11
         RETURNING snapshot.doc AS before_doc, to_jsonb(t)::text AS after_doc",
    )
    .bind(training_id)
    .bind(user.org_id)
    .bind(welder_id)
    .bind(training_type.trim())
    .bind(merged(
        request.provider.as_deref(),
        current.provider.as_deref(),
    ))
    .bind(completed)
    .bind(valid_until)
    .bind(merged(
        request.certificate_ref.as_deref(),
        current.certificate_ref.as_deref(),
    ))
    .bind(merged(request.notes.as_deref(), current.notes.as_deref()))
    .bind(user.id)
    .bind(request.version)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|error| training_unique_error(&error).unwrap_or_else(|| ApiError::from(error)))?;
    let Some(row) = row else {
        tx.rollback().await.ok();
        return Err(training_conflict(&state, &current, request.version, welder_id).await?);
    };
    let before_doc = audit_document(&row, "before_doc")?;
    let after_doc = audit_document(&row, "after_doc")?;
    record_audit(
        &mut tx,
        user.org_id,
        "training_record",
        "update",
        Some(&before_doc),
        Some(&after_doc),
        user.id,
    )
    .await?;
    tx.commit().await?;
    let updated = find_training(&state.pool, training_id, user.org_id)
        .await?
        .ok_or_else(|| {
            ApiError::new_internal("The training record vanished right after it was updated.")
        })?;
    Ok(Json(MutationBody::committed(
        new_operation_id(),
        training_dto(&updated, wms_core::registers::today_local()),
    )))
}

pub async fn delete_training_handler(
    State(state): State<crate::AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    NumericIdPair(welder_id, training_id): NumericIdPair,
    ApiJson(request): ApiJson<DeleteWorkforceRequest>,
) -> ApiResult<StatusCode> {
    let user = require_user(user.map(axum::Extension))?;
    require_welder(&state.pool, welder_id, &user).await?;
    let current = find_training(&state.pool, training_id, user.org_id)
        .await?
        .filter(|row| row.welder_id == welder_id)
        .ok_or_else(|| ApiError::not_found("No such training record."))?;
    let mut tx = state.pool.begin().await?;
    let row = crate::db::query(
        "WITH snapshot AS MATERIALIZED (
             SELECT to_jsonb(t)::text AS doc FROM training_record t
             WHERE t.id = $1 AND t.org_id = $2 AND t.welder_id = $3 AND t.deleted_at IS NULL
         )
         UPDATE training_record AS t
         SET deleted_at = now(), deleted_by = $4, updated_at = now(), updated_by = $4,
             version = t.version + 1
         FROM snapshot
         WHERE t.id = $1 AND t.org_id = $2 AND t.welder_id = $3 AND t.deleted_at IS NULL
           AND t.version = $5
         RETURNING snapshot.doc AS before_doc, to_jsonb(t)::text AS after_doc",
    )
    .bind(training_id)
    .bind(user.org_id)
    .bind(welder_id)
    .bind(user.id)
    .bind(request.version)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(row) = row else {
        tx.rollback().await.ok();
        return Err(training_conflict(&state, &current, request.version, welder_id).await?);
    };
    let before_doc = audit_document(&row, "before_doc")?;
    let after_doc = audit_document(&row, "after_doc")?;
    record_audit(
        &mut tx,
        user.org_id,
        "training_record",
        "delete",
        Some(&before_doc),
        Some(&after_doc),
        user.id,
    )
    .await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn get_readiness_handler(
    State(state): State<crate::AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    NumericId(welder_id): NumericId,
    ApiQuery(query): ApiQuery<ReadinessQuery>,
) -> ApiResult<Json<ReadinessDto>> {
    let user = require_user(user.map(axum::Extension))?;
    let welder = require_welder(&state.pool, welder_id, &user).await?;
    let on = parse_day(query.on.as_deref())?;
    let employment = list_employment(&state.pool, welder_id, user.org_id).await?;
    let availability = list_availability(&state.pool, welder_id, user.org_id).await?;
    let certificates = crate::db::query(
        "SELECT valid_until, superseded_by FROM certificate
         WHERE welder_id = $1 AND org_id = $2 AND deleted_at IS NULL
         ORDER BY valid_until, id",
    )
    .bind(welder_id)
    .bind(user.org_id)
    .fetch_all(&state.pool)
    .await?
    .into_iter()
    .map(|row| {
        let valid_until: NaiveDate = row.get("valid_until");
        let superseded_by: Option<i64> = row.get("superseded_by");
        // Reuse the shared historical standing rule; no second SQL CASE is allowed.
        wms_core::registers::cert_computed_status(valid_until, superseded_by, on).to_string()
    })
    .collect::<Vec<String>>();
    let periods: Vec<_> = employment.iter().map(EmploymentPeriod::from_row).collect();
    let blocks: Vec<_> = availability.iter().map(block_from_row).collect();
    let (status, reasons, warnings) = assess_readiness(
        on,
        &welder.status,
        &periods,
        &blocks,
        &certificates,
        query.require_qualification.unwrap_or(true),
    );
    Ok(Json(ReadinessDto {
        welder_id,
        name: welder.name,
        on,
        status,
        reasons,
        warnings,
    }))
}

// ------------------------------------------------------------------- helpers

#[derive(Debug, Deserialize)]
pub struct AvailabilityQuery {
    #[serde(default)]
    pub on: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct ReadinessQuery {
    #[serde(default)]
    pub on: Option<String>,
    #[serde(rename = "requireQualification", default)]
    pub require_qualification: Option<bool>,
}

fn parse_day(value: Option<&str>) -> ApiResult<NaiveDate> {
    match value.map(str::trim) {
        None | Some("") => Ok(wms_core::registers::today_local()),
        Some(value) => NaiveDate::parse_from_str(value, "%Y-%m-%d")
            .map_err(|_| ApiError::invalid("on", "on must be a valid date in YYYY-MM-DD format.")),
    }
}

fn employment_field_errors(errors: Vec<String>) -> BTreeMap<String, String> {
    let mut fields = BTreeMap::new();
    for error in errors {
        let key = if error.starts_with("Start date") {
            "startDate"
        } else if error.starts_with("End date") {
            "endDate"
        } else if error.starts_with("Employment status") {
            "status"
        } else if error.starts_with("Employment type") {
            "employmentType"
        } else if error.starts_with("Welder") {
            "welderId"
        } else if error.starts_with("Role") {
            "role"
        } else if error.starts_with("Grade") {
            "grade"
        } else if error.starts_with("Notes") {
            "notes"
        } else {
            "value"
        };
        fields.entry(key.to_string()).or_insert(error);
    }
    fields
}

fn availability_field_errors(errors: Vec<String>) -> BTreeMap<String, String> {
    let mut fields = BTreeMap::new();
    for error in errors {
        let key = if error.starts_with("Start date") {
            "startDate"
        } else if error.starts_with("End date") {
            "endDate"
        } else if error.starts_with("Availability status") {
            "status"
        } else if error.starts_with("Availability kind") {
            "kind"
        } else if error.starts_with("Reason") {
            "reason"
        } else if error.starts_with("Welder") {
            "welderId"
        } else {
            "value"
        };
        fields.entry(key.to_string()).or_insert(error);
    }
    fields
}

fn training_field_errors(errors: Vec<String>) -> BTreeMap<String, String> {
    let mut fields = BTreeMap::new();
    for error in errors {
        let key = if error.starts_with("Welder id") {
            "welderId"
        } else if error.starts_with("Training type") {
            "trainingType"
        } else if error.starts_with("Provider") {
            "provider"
        } else if error.starts_with("Completed date") {
            "completedDate"
        } else if error.starts_with("Valid until") {
            "validUntil"
        } else if error.starts_with("Certificate reference") {
            "certificateRef"
        } else if error.starts_with("Notes") {
            "notes"
        } else {
            "value"
        };
        fields.entry(key.to_string()).or_insert(error);
    }
    fields
}

fn reject_employment_timeline(periods: &[EmploymentPeriod]) -> ApiResult<()> {
    let errors = validate_employment_timeline(periods);
    if errors.is_empty() {
        Ok(())
    } else {
        Err(ApiError::rejected_by_rule(format!(
            "This employment period overlaps another one, or the history would have more than one open-ended period. {}",
            errors.join(" ")
        )))
    }
}

async fn reject_overlapping_availability(
    state: &crate::AppState,
    welder_id: i64,
    user: &CurrentUser,
    candidate: &AvailabilityBlockRuleInput,
    except_id: Option<i64>,
) -> ApiResult<()> {
    for row in list_availability(&state.pool, welder_id, user.org_id).await? {
        if except_id == Some(row.id) {
            continue;
        }
        let existing = block_from_row(&row);
        if overlaps(candidate.start, candidate.end, existing.start, existing.end) {
            return Err(ApiError::rejected_by_rule(format!(
                "This block overlaps an existing block for this welder ({} to {}).",
                row.start_date,
                row.end_date
                    .map(|date| date.to_string())
                    .unwrap_or_else(|| "open".into())
            )));
        }
    }
    Ok(())
}

async fn employment_conflict(
    state: &crate::AppState,
    current: &EmploymentRow,
    expected_version: i32,
    path_welder_id: i64,
) -> ApiResult<ApiError> {
    let fresh = find_employment(&state.pool, current.id, current.org_id)
        .await?
        .filter(|row| row.welder_id == path_welder_id)
        .unwrap_or_else(|| current.clone());
    conflict(
        &state.pool,
        ConflictInfo {
            resource: "welder_employment",
            label: "employment period",
            id: current.id,
            expected_version,
            current_version: fresh.version,
            updated_at: fresh.updated_at,
            updated_by: fresh.updated_by,
            current: serde_json::to_value(employment_dto(
                &fresh,
                wms_core::registers::today_local(),
            ))
            .expect("an employment DTO serializes"),
        },
    )
    .await
}

async fn availability_conflict(
    state: &crate::AppState,
    current: &AvailabilityRow,
    expected_version: i32,
    path_welder_id: i64,
) -> ApiResult<ApiError> {
    let fresh = find_availability(&state.pool, current.id, current.org_id)
        .await?
        .filter(|row| row.welder_id == path_welder_id)
        .unwrap_or_else(|| current.clone());
    conflict(
        &state.pool,
        ConflictInfo {
            resource: "availability_block",
            label: "availability block",
            id: current.id,
            expected_version,
            current_version: fresh.version,
            updated_at: fresh.updated_at,
            updated_by: fresh.updated_by,
            current: serde_json::to_value(availability_dto(&fresh, "Available"))
                .expect("an availability DTO serializes"),
        },
    )
    .await
}

async fn training_conflict(
    state: &crate::AppState,
    current: &TrainingRow,
    expected_version: i32,
    path_welder_id: i64,
) -> ApiResult<ApiError> {
    let fresh = find_training(&state.pool, current.id, current.org_id)
        .await?
        .filter(|row| row.welder_id == path_welder_id)
        .unwrap_or_else(|| current.clone());
    conflict(
        &state.pool,
        ConflictInfo {
            resource: "training_record",
            label: "training record",
            id: current.id,
            expected_version,
            current_version: fresh.version,
            updated_at: fresh.updated_at,
            updated_by: fresh.updated_by,
            current: serde_json::to_value(training_dto(&fresh, wms_core::registers::today_local()))
                .expect("a training DTO serializes"),
        },
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(month: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, month, day).unwrap()
    }

    #[test]
    fn workforce_dtos_keep_the_dotnet_wire_names() {
        let stamp = DateTime::from_timestamp(1_700_000_000, 0).unwrap();

        let employment = serde_json::to_value(employment_dto(
            &EmploymentRow {
                id: 1,
                org_id: 1,
                welder_id: 7,
                start_date: day(1, 1),
                end_date: None,
                status: "Active".into(),
                employment_type: "Employee".into(),
                role: None,
                role_title: None,
                grade: None,
                notes: None,
                created_at: stamp,
                created_by: None,
                updated_at: stamp,
                updated_by: Some(3),
                version: 1,
            },
            day(3, 1),
        ))
        .unwrap();
        assert_eq!(employment["welderId"], 7);
        assert_eq!(employment["startDate"], "2026-01-01");
        assert_eq!(employment["endDate"], Value::Null);
        assert_eq!(employment["employmentType"], "Employee");
        assert_eq!(employment["coversToday"], true);
        assert_eq!(employment["createdBy"], Value::Null);
        assert_eq!(employment["updatedBy"], 3);
        assert!(employment.get("start_date").is_none());

        let availability = serde_json::to_value(availability_dto(
            &AvailabilityRow {
                id: 2,
                org_id: 1,
                welder_id: 7,
                start_date: day(2, 1),
                end_date: Some(day(2, 28)),
                kind: "Warning".into(),
                status: None,
                reason: "A reason".into(),
                notes: None,
                created_at: stamp,
                created_by: None,
                updated_at: stamp,
                updated_by: None,
                version: 2,
            },
            "Available",
        ))
        .unwrap();
        assert_eq!(availability["welderId"], 7);
        assert_eq!(availability["endDate"], "2026-02-28");
        assert_eq!(availability["todayStatus"], "Available");
        assert_eq!(availability["status"], Value::Null);
        assert_eq!(availability["version"], 2);

        let training = serde_json::to_value(training_dto(
            &TrainingRow {
                id: 3,
                org_id: 1,
                welder_id: 7,
                training_type: "SMAW".into(),
                provider: None,
                completed_date: day(1, 10),
                valid_until: None,
                certificate_ref: None,
                notes: None,
                created_at: stamp,
                created_by: None,
                updated_at: stamp,
                updated_by: None,
                version: 1,
            },
            day(3, 1),
        ))
        .unwrap();
        assert_eq!(training["welderId"], 7);
        assert_eq!(training["trainingType"], "SMAW");
        assert_eq!(training["completedDate"], "2026-01-10");
        assert_eq!(training["validUntil"], Value::Null);
        assert!(training["status"].as_str().is_some());
        assert!(training.get("training_type").is_none());
    }

    fn period(start: NaiveDate, end: Option<NaiveDate>) -> EmploymentPeriod {
        EmploymentPeriod {
            id: None,
            welder_id: Some(1),
            start: Some(start),
            end,
            status: Some("Active".into()),
            employment_type: Some("Employee".into()),
            role: None,
            grade: None,
            notes: None,
        }
    }

    fn block(start: NaiveDate, end: Option<NaiveDate>, kind: &str) -> AvailabilityBlockRuleInput {
        AvailabilityBlockRuleInput {
            start: Some(start),
            end,
            status: None,
            kind: kind.into(),
            reason: "A reason".into(),
        }
    }

    #[test]
    fn inclusive_employment_timeline_allows_adjacent_but_not_overlapping_periods() {
        let mut adjacent = vec![period(day(1, 1), Some(day(1, 31))), period(day(2, 1), None)];
        assert!(validate_employment_timeline(&adjacent).is_empty());
        adjacent[1].start = Some(day(1, 31));
        assert!(
            validate_employment_timeline(&adjacent)
                .iter()
                .any(|error| error.contains("overlap"))
        );
    }

    #[test]
    fn only_one_employment_period_may_be_open_ended() {
        let periods = vec![period(day(1, 1), None), period(day(2, 1), None)];
        assert!(
            validate_employment_timeline(&periods)
                .iter()
                .any(|error| error.contains("Only one"))
        );
    }

    #[test]
    fn unavailable_beats_warning_and_reasons_are_distinct() {
        let blocks = vec![
            block(day(3, 1), Some(day(3, 31)), "Warning"),
            block(day(3, 10), Some(day(3, 20)), "Unavailable"),
            block(day(3, 11), Some(day(3, 12)), "Unavailable"),
        ];
        let (status, reasons) = resolve_availability(&blocks, day(3, 15));
        assert_eq!(status, "Unavailable");
        assert_eq!(reasons, vec!["A reason"]);
    }

    #[test]
    fn training_status_uses_inclusive_expiring_boundary() {
        assert_eq!(training_status(None, day(3, 1)), "No Expiry");
        assert_eq!(training_status(Some(day(2, 28)), day(3, 1)), "Expired");
        assert_eq!(
            training_status(Some(day(3, 31)), day(3, 1)),
            "Expiring Soon"
        );
        assert_eq!(training_status(Some(day(4, 1)), day(3, 1)), "Current");
    }

    #[test]
    fn readiness_refuses_missing_qualification_but_empty_employment_is_not_a_reason() {
        let (status, reasons, _) = assess_readiness(day(3, 1), "Active", &[], &[], &[], true);
        // .NET treats the empty employment result as a dimension that was not
        // supplied; the missing qualification is the factual refusal.
        assert_eq!(status, "Not ready");
        assert!(
            reasons
                .iter()
                .any(|reason| reason.contains("qualification"))
        );
        assert!(
            reasons
                .iter()
                .all(|reason| !reason.contains("No employment"))
        );

        let (status, reasons, warnings) = assess_readiness(
            day(3, 1),
            "Active",
            &[period(day(1, 1), None)],
            &[],
            &[],
            true,
        );
        assert_eq!(status, "Not ready");
        assert!(
            reasons
                .iter()
                .any(|reason| reason.contains("qualification"))
        );
        assert!(warnings.is_empty());
    }

    #[test]
    fn readiness_with_complete_positive_evidence_is_ready() {
        // A readable block outside the requested day keeps the availability
        // dimension free; the covering employment and active certificate are the
        // positive evidence .NET uses for Ready.
        let (status, reasons, warnings) = assess_readiness(
            day(3, 1),
            "Active",
            &[period(day(1, 1), None)],
            &[block(day(1, 1), Some(day(1, 31)), "Available")],
            &["Active".into()],
            true,
        );
        assert_eq!(status, "Ready");
        assert!(reasons.is_empty());
        assert!(warnings.is_empty());
    }

    #[test]
    fn invalid_query_day_is_refused_instead_of_guessed() {
        let error = parse_day(Some("not-a-day")).unwrap_err();
        assert_eq!(error.code, "validation_failed");
        assert!(error.field_errors.as_ref().unwrap().contains_key("on"));
    }
}
