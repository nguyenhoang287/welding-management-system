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

mod availability;
mod employment;
mod repo;
mod rules;
#[cfg(test)]
mod tests;
mod training;

pub use availability::*;
pub use employment::*;
use repo::*;
pub use repo::{
    AvailabilityQuery, AvailabilityRow, EmploymentRow, ReadinessQuery, TrainingRow, WelderRow,
    find_welder,
};
pub use rules::AvailabilityBlockRuleInput;
use rules::*;
pub use training::*;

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
