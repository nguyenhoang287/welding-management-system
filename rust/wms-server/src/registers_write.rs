//! The write half of the four model-B registers — welder, certificate,
//! drawing, project — behind the `WMS_ENABLE_WRITES` flag.
//!
//! <para>This is the port of `WeldersEndpoints` + `CertificatesEndpoints` +
//! `DrawingsEndpoints` + `ProjectsEndpoints` together with their services
//! (`PeopleService`, `DrawingService`, `ProjectsService`). Every write keeps
//! the .NET shape: the org fence runs BEFORE the permission gate, the row and
//! its audit entry commit in ONE transaction, a stale version is the 409 the
//! `ConflictFactory` builds, and a duplicate natural key is 422
//! `unique_violation` — never a bare 409, which is about versions.</para>
//!
//! <para>Deliberate parity notes:</para>
//!
//! <list type="bullet">
//! <item>Welders and certificates are COMPANY-level (api-contract §2.3): no
//! project in the path, and the service gate is the company verb
//! `ManagePeople` — Admin only, `AccessRules.Can`. The ROWS are still
//! org-scoped: a welder of another organisation is a 404, not a 403, because a
//! 403 would confirm the row exists.</item>
//! <item>A certificate is created UNDER its welder
//! (`POST /api/v1/welders/{id}/certificates`) — the only POST the .NET
//! certificates group mounts; the desktop outbox queues exactly that path.</item>
//! <item>Project writes record NO audit row: `ProjectRepository.Insert/Update`
//! call no `AuditTrail` on the .NET side, and the audit read endpoint serves
//! this same table — an extra Rust-only entry would be a difference a shadow
//! comparison would flag.</item>
//! <item>The drawing's extra values are checked against the project's
//! `Drawing` field set through the shared rule in `wms_core::registers`.</item>
//! </list>

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::db::{Error as DbError, PgPool, Postgres, Row, Transaction};
use crate::error::{ApiError, ApiResult};
use crate::permissions;
use wms_contract::{ConflictBody, ProjectSummary, UserRef};

use crate::auth::CurrentUser;
use crate::materials::{find_project_by_code, find_project_by_id};

pub use crate::materials::new_operation_id;

mod certificate;
mod drawing;
mod project;
mod welder;
mod wps;

pub use certificate::{create_certificate, delete_certificate, update_certificate};
pub use drawing::{create_drawing, delete_drawing, find_drawing, to_drawing_dto, update_drawing};
pub use project::{create_project, update_project};
pub use welder::{create_welder, delete_welder, find_welder, update_welder};
pub use wps::{
    approve_revision, create_revision, create_wps, delete_revision, delete_wps, obsolete_revision,
    resolve_review, update_revision, update_wps,
};

#[cfg(test)]
pub(crate) use certificate::{
    certificate_unique_error, date_is_default, resolve_expiry_date, resolve_valid_until,
};
#[cfg(test)]
pub(crate) use drawing::drawing_unique_error;
#[cfg(test)]
pub(crate) use project::{project_unique_error, to_summary};
#[cfg(test)]
pub(crate) use welder::{welder_unique_error, welder_validation};

// ----------------------------------------------------------------- helpers

/// The company gate of every welder/certificate write — `AccessGate.Ensure`
/// with the verb the .NET service applies. A project role can never widen a
/// company fence, so the check is the account's own role and nothing else.
pub fn ensure_manage_people(user: &CurrentUser) -> ApiResult<()> {
    if user.is_admin() {
        return Ok(());
    }
    Err(ApiError::forbidden(format!(
        "Your role ({}) may not perform 'ManagePeople'. Ask an administrator if you need this.",
        user.role
    )))
}

/// The company gate for exports that carry identity/contact data. The .NET
/// service checks `ExportSensitive`; templates contain no rows and remain
/// available to every signed-in user.
pub fn ensure_export_sensitive(user: &CurrentUser) -> ApiResult<()> {
    if user.is_admin() {
        return Ok(());
    }
    Err(ApiError::forbidden(format!(
        "Your role ({}) may not perform 'ExportSensitive'. Ask an administrator if you need this.",
        user.role
    )))
}

/// The admin gate of the project create — `ProjectsService.RequireAdmin`
/// keeps its own message, distinct from the company verbs.
fn ensure_project_admin(user: &CurrentUser) -> ApiResult<()> {
    if user.is_admin() {
        return Ok(());
    }
    Err(ApiError::forbidden(format!(
        "Your role ({}) may not manage projects. Ask an administrator.",
        user.role
    )))
}

/// Membership first, then the permission key — the fence
/// `DrawingService.RequireProjectFor` applies for the id-addressed routes and
/// the `EnsurePermission` overload takes for the rest.
async fn ensure_register_permission(
    pool: &PgPool,
    user: &CurrentUser,
    project_code: &str,
    permission: &str,
) -> ApiResult<()> {
    let map = crate::materials::load_permission_map(pool, user, project_code).await?;
    crate::permission_gate::ensure(user, &map, project_code, permission)
}

/// A present request value replaces the stored one (trimmed, empty → null); an
/// absent one leaves the stored value alone. Same contract as the materials
/// pilot's `merged`.
fn merged(request: Option<&str>, current: Option<&str>) -> Option<String> {
    match request {
        None => current.map(str::to_string),
        Some(value) => match value.trim() {
            "" => None,
            trimmed => Some(trimmed.to_string()),
        },
    }
}

fn clean(value: &Option<String>) -> Option<&str> {
    value
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

/// The stored form of a row's extra values: `null` when there is nothing, the
/// object verbatim when there is — the shape .NET stores for an empty object.
fn extra_value(extra: Option<&serde_json::Map<String, Value>>) -> Option<Value> {
    let extra = extra?;
    if extra.is_empty() {
        return None;
    }
    Some(Value::Object(extra.clone()))
}

/// One audit entry, written on the SAME transaction as the change — the port
/// of `AuditTrail.Record(conn, tx, …)`. A refusal rolls the transaction back,
/// so the trail never carries a write that did not happen.
pub(crate) async fn record_audit(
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

/// A row document from PostgreSQL is an audit snapshot, not a wire DTO; its
/// NUMERIC values can exceed JSON's exact-integer range and are kept verbatim.
pub(crate) fn audit_document_from_row(row: &crate::db::PgRow, column: &str) -> ApiResult<Value> {
    let text: String = row.get(column);
    serde_json::from_str(&text).map_err(|_| {
        ApiError::new_internal("The written row could not be read for its audit entry.")
    })
}

/// The name of whoever last changed a row — "changed by somebody else"
/// without a name is a message nobody can act on. The lookup is org-agnostic
/// by the same reading `ConflictFactory.WhoChanged` gives it.
async fn changed_by_ref(pool: &PgPool, user_id: Option<i64>) -> ApiResult<Option<UserRef>> {
    let Some(user_id) = user_id else {
        return Ok(None);
    };
    Ok(
        crate::db::query("SELECT id, display_name FROM app_user WHERE id = $1")
            .bind(user_id)
            .fetch_optional(pool)
            .await?
            .map(|row| UserRef {
                user_id: row.get("id"),
                display_name: row.get("display_name"),
            }),
    )
}

/// A unique-key collision is 422 with the field the client knows, not a 500.
/// Each table's map mirrors the .NET `FieldOfConstraint`, including the legacy
/// index names migration 0021 replaced.
fn unique_violation(field: &str, message: String) -> ApiError {
    ApiError::unique_violation(Some(field), message)
}

fn constraint_of(error: &DbError) -> Option<&str> {
    if let DbError::Database(database_error) = error
        && database_error.is_unique_violation()
    {
        return Some(database_error.constraint().unwrap_or("unnamed constraint"));
    }
    None
}

// ================================================================== WELDERS

#[derive(Debug, Clone)]
pub struct WelderRow {
    pub id: i64,
    pub org_id: i64,
    pub name: String,
    pub dob: Option<chrono::NaiveDate>,
    pub id_number: Option<String>,
    pub phone: Option<String>,
    pub photo_rel: Option<String>,
    pub notes: Option<String>,
    pub status: String,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub created_by: Option<i64>,
    pub updated_at: chrono::DateTime<chrono::Utc>,
    pub updated_by: Option<i64>,
    pub version: i32,
}

const WELDER_COLUMNS: &str = "id, org_id, name, dob, id_number, phone, photo_rel, notes, status, \
     created_at, created_by, updated_at, updated_by, version";

/// The one welder, shaped as the contract's `WelderDto` (api-contract §3.1).
/// Timestamps go through the .NET UTC formatter the read routes use, so a row
/// written and then listed answers with the same wire shape.
#[derive(Debug, Serialize)]
pub struct WelderDto {
    pub id: i64,
    pub name: String,
    pub dob: Option<chrono::NaiveDate>,
    #[serde(rename = "idNumber")]
    pub id_number: Option<String>,
    pub phone: Option<String>,
    #[serde(rename = "photoRel")]
    pub photo_rel: Option<String>,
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

/// The body of "add a welder to the roster" (api-contract §3.1). The name is
/// the only required field; every field is `Option` because the .NET minimal
/// API binds a missing JSON member of the record as null and the domain rule,
/// not the deserializer, refuses an empty name.
#[derive(Debug, Clone, Deserialize)]
pub struct CreateWelderRequest {
    #[serde(default, alias = "Name")]
    pub name: Option<String>,
    #[serde(default)]
    pub dob: Option<chrono::NaiveDate>,
    #[serde(rename = "idNumber", alias = "IdNumber", default)]
    pub id_number: Option<String>,
    #[serde(default)]
    pub phone: Option<String>,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
}

/// The body of "change a welder". Absent fields stay as they are; a stale
/// `version` is the 409.
#[derive(Debug, Clone, Deserialize)]
pub struct UpdateWelderRequest {
    pub version: i32,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub dob: Option<chrono::NaiveDate>,
    #[serde(rename = "idNumber", default)]
    pub id_number: Option<String>,
    #[serde(default)]
    pub phone: Option<String>,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
}

/// The body of a register DELETE: the version the caller was looking at.
#[derive(Debug, Clone, Deserialize)]
pub struct DeleteRegisterRowRequest {
    pub version: i32,
}

// ============================================================= CERTIFICATES

#[derive(Debug, Clone)]
pub struct CertificateRow {
    pub id: i64,
    pub org_id: i64,
    pub welder_id: i64,
    pub discipline: String,
    pub process: String,
    pub position: String,
    pub code: String,
    pub base_metal: Option<String>,
    pub od_range: Option<String>,
    pub thickness_range: Option<String>,
    pub backing: Option<String>,
    pub consumable_range: Option<String>,
    pub date_of_test: chrono::NaiveDate,
    pub valid_until: chrono::NaiveDate,
    pub expiry_date: Option<chrono::NaiveDate>,
    pub issuer_cert_no: Option<String>,
    pub wqt_ref: Option<String>,
    pub issued_in_project: Option<String>,
    pub origin: String,
    pub qualified_position: Option<String>,
    pub note: Option<String>,
    pub superseded_by: Option<i64>,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub created_by: Option<i64>,
    pub updated_at: chrono::DateTime<chrono::Utc>,
    pub updated_by: Option<i64>,
    pub version: i32,
}

const CERT_COLUMNS: &str = "id, org_id, welder_id, discipline, process, \"position\", code, \
     base_metal, od_range, thickness_range, backing, consumable_range, date_of_test, \
     valid_until, expiry_date, issuer_cert_no, wqt_ref, issued_in_project, origin, \
     qualified_position, note, superseded_by, created_at, created_by, updated_at, \
     updated_by, version";

/// One qualification. `status` is COMPUTED from the dates — never stored,
/// because a stored status is a status that can go stale. The precedence is
/// the same SQL CASE the list endpoint runs: Superseded > Expired > Expiring
/// Soon > Active. A company-level certificate has no demob state; that state
/// belongs to a project's register entry.
#[derive(Debug, Serialize)]
pub struct CertificateDto {
    pub id: i64,
    #[serde(rename = "welderId")]
    pub welder_id: i64,
    pub discipline: String,
    pub process: String,
    pub position: String,
    pub code: String,
    #[serde(rename = "baseMetal")]
    pub base_metal: Option<String>,
    #[serde(rename = "odRange")]
    pub od_range: Option<String>,
    #[serde(rename = "thicknessRange")]
    pub thickness_range: Option<String>,
    pub backing: Option<String>,
    #[serde(rename = "consumableRange")]
    pub consumable_range: Option<String>,
    #[serde(rename = "dateOfTest")]
    pub date_of_test: chrono::NaiveDate,
    #[serde(rename = "validUntil")]
    pub valid_until: chrono::NaiveDate,
    #[serde(rename = "expiryDate")]
    pub expiry_date: Option<chrono::NaiveDate>,
    #[serde(rename = "issuerCertNo")]
    pub issuer_cert_no: Option<String>,
    #[serde(rename = "wqtRef")]
    pub wqt_ref: Option<String>,
    #[serde(rename = "issuedInProject")]
    pub issued_in_project: Option<String>,
    pub origin: String,
    #[serde(rename = "qualifiedPosition")]
    pub qualified_position: Option<String>,
    pub note: Option<String>,
    #[serde(rename = "supersededBy")]
    pub superseded_by: Option<i64>,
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

/// The body of "add a qualification to a welder" (api-contract §3.1).
#[derive(Debug, Clone, Deserialize)]
pub struct CreateCertificateRequest {
    #[serde(default)]
    pub discipline: Option<String>,
    #[serde(default)]
    pub process: Option<String>,
    #[serde(default)]
    pub position: Option<String>,
    #[serde(default)]
    pub code: Option<String>,
    #[serde(rename = "dateOfTest", default)]
    pub date_of_test: Option<chrono::NaiveDate>,
    #[serde(rename = "validUntil", default)]
    pub valid_until: Option<chrono::NaiveDate>,
    #[serde(rename = "baseMetal", default)]
    pub base_metal: Option<String>,
    #[serde(rename = "odRange", default)]
    pub od_range: Option<String>,
    #[serde(rename = "thicknessRange", default)]
    pub thickness_range: Option<String>,
    #[serde(default)]
    pub backing: Option<String>,
    #[serde(rename = "consumableRange", default)]
    pub consumable_range: Option<String>,
    #[serde(rename = "expiryDate", default)]
    pub expiry_date: Option<chrono::NaiveDate>,
    #[serde(rename = "issuerCertNo", default)]
    pub issuer_cert_no: Option<String>,
    #[serde(rename = "wqtRef", default)]
    pub wqt_ref: Option<String>,
    #[serde(rename = "issuedInProject", default)]
    pub issued_in_project: Option<String>,
    #[serde(default)]
    pub origin: Option<String>,
    #[serde(rename = "qualifiedPosition", default)]
    pub qualified_position: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
}

/// The body of "change a qualification". Absent fields stay as they are.
#[derive(Debug, Clone, Deserialize)]
pub struct UpdateCertificateRequest {
    pub version: i32,
    #[serde(default)]
    pub discipline: Option<String>,
    #[serde(default)]
    pub process: Option<String>,
    #[serde(default)]
    pub position: Option<String>,
    #[serde(default)]
    pub code: Option<String>,
    #[serde(rename = "dateOfTest", default)]
    pub date_of_test: Option<chrono::NaiveDate>,
    #[serde(rename = "validUntil", default)]
    pub valid_until: Option<chrono::NaiveDate>,
    #[serde(rename = "baseMetal", default)]
    pub base_metal: Option<String>,
    #[serde(rename = "odRange", default)]
    pub od_range: Option<String>,
    #[serde(rename = "thicknessRange", default)]
    pub thickness_range: Option<String>,
    #[serde(default)]
    pub backing: Option<String>,
    #[serde(rename = "consumableRange", default)]
    pub consumable_range: Option<String>,
    #[serde(rename = "expiryDate", default)]
    pub expiry_date: Option<chrono::NaiveDate>,
    #[serde(rename = "issuerCertNo", default)]
    pub issuer_cert_no: Option<String>,
    #[serde(rename = "wqtRef", default)]
    pub wqt_ref: Option<String>,
    #[serde(rename = "issuedInProject", default)]
    pub issued_in_project: Option<String>,
    #[serde(default)]
    pub origin: Option<String>,
    #[serde(rename = "qualifiedPosition", default)]
    pub qualified_position: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
}

/// When the certificate expires, and whether the value the client sent is the
/// one the policy allows — the port of `PeopleService.ResolveValidUntil`. Two
/// rules, and they are NOT the same rule: Valid Until is the policy date for
/// a qualification EARNED here (date of test + 180, exactly), while the
/// printed expiry date is the issuing body's own suggestion.
#[allow(clippy::type_complexity)]
// ================================================================ DRAWINGS
#[derive(Debug, Clone)]
pub struct DrawingRow {
    pub id: i64,
    pub project_id: i64,
    pub number: String,
    pub revision: String,
    pub title: Option<String>,
    pub discipline: Option<String>,
    pub status: String,
    pub issue_date: Option<chrono::NaiveDate>,
    pub received_date: Option<chrono::NaiveDate>,
    pub supersedes_id: Option<i64>,
    pub file_rel: Option<String>,
    pub file_blob_sha256: Option<String>,
    pub file_bytes: Option<i32>,
    pub notes: Option<String>,
    pub extra_json: Option<Value>,
    pub updated_at: chrono::DateTime<chrono::Utc>,
    pub updated_by: Option<i64>,
    pub version: i32,
}

const DRAWING_COLUMNS: &str = "id, project_id, number, revision, title, discipline, status, \
     issue_date, received_date, supersedes_id, file_rel, file_blob_sha256, file_bytes, notes, \
     extra_json, updated_at, updated_by, version";

/// One drawing, as the contract's `DrawingDto` (api-contract §3.4). The extra
/// values are the project's custom columns — present only when the row holds
/// some.
#[derive(Debug, Serialize)]
pub struct DrawingDto {
    pub id: i64,
    pub number: String,
    pub revision: String,
    pub title: Option<String>,
    pub discipline: Option<String>,
    pub status: String,
    #[serde(rename = "issueDate")]
    pub issue_date: Option<chrono::NaiveDate>,
    #[serde(rename = "receivedDate")]
    pub received_date: Option<chrono::NaiveDate>,
    #[serde(rename = "supersedesId")]
    pub supersedes_id: Option<i64>,
    #[serde(rename = "fileRel")]
    pub file_rel: Option<String>,
    #[serde(rename = "fileBlobSha256")]
    pub file_blob_sha256: Option<String>,
    #[serde(rename = "fileBytes")]
    pub file_bytes: Option<i32>,
    pub notes: Option<String>,
    pub extra: Option<Value>,
    pub version: i32,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CreateDrawingRequest {
    #[serde(default)]
    pub number: Option<String>,
    #[serde(default)]
    pub revision: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub discipline: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(rename = "issueDate", default)]
    pub issue_date: Option<chrono::NaiveDate>,
    #[serde(rename = "receivedDate", default)]
    pub received_date: Option<chrono::NaiveDate>,
    #[serde(rename = "supersedesId", default)]
    pub supersedes_id: Option<i64>,
    #[serde(rename = "fileRel", default)]
    pub file_rel: Option<String>,
    #[serde(rename = "fileBlobSha256", default)]
    pub file_blob_sha256: Option<String>,
    #[serde(rename = "fileBytes", default)]
    pub file_bytes: Option<i32>,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default)]
    pub extra: Option<serde_json::Map<String, Value>>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct UpdateDrawingRequest {
    pub version: i32,
    #[serde(default)]
    pub number: Option<String>,
    #[serde(default)]
    pub revision: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub discipline: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(rename = "issueDate", default)]
    pub issue_date: Option<chrono::NaiveDate>,
    #[serde(rename = "receivedDate", default)]
    pub received_date: Option<chrono::NaiveDate>,
    #[serde(rename = "supersedesId", default)]
    pub supersedes_id: Option<i64>,
    #[serde(rename = "fileRel", default)]
    pub file_rel: Option<String>,
    #[serde(rename = "fileBlobSha256", default)]
    pub file_blob_sha256: Option<String>,
    #[serde(rename = "fileBytes", default)]
    pub file_bytes: Option<i32>,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default)]
    pub extra: Option<serde_json::Map<String, Value>>,
}

// ================================================================ PROJECTS

/// The full project row the write path needs: the summary fields plus the
/// bookkeeping a 409 body names. `ProjectRef` (the read pilot's shape) does
/// not carry them, so this is the write's own row.
#[derive(Debug, Clone)]
pub struct ProjectRow {
    pub id: i64,
    pub org_id: i64,
    pub code: String,
    pub name: String,
    pub client: String,
    pub location: String,
    pub site: String,
    pub timezone: String,
    pub id_prefix: String,
    pub id_width: i32,
    pub cert_no_prefix: String,
    pub cert_no_width: i32,
    pub updated_at: chrono::DateTime<chrono::Utc>,
    pub updated_by: Option<i64>,
    pub version: i32,
}

const PROJECT_COLUMNS: &str = "id, org_id, code, name, client, location, site, timezone, \
     id_prefix, id_width, cert_no_prefix, cert_no_width, updated_at, updated_by, version";

#[derive(Debug, Clone, Deserialize)]
pub struct CreateProjectRequest {
    #[serde(default)]
    pub code: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub client: Option<String>,
    #[serde(default)]
    pub location: Option<String>,
    #[serde(default)]
    pub site: Option<String>,
    #[serde(rename = "idPrefix", default)]
    pub id_prefix: Option<String>,
    #[serde(rename = "idWidth", default)]
    pub id_width: Option<i32>,
    #[serde(rename = "certNoPrefix", default)]
    pub cert_no_prefix: Option<String>,
    #[serde(rename = "certNoWidth", default)]
    pub cert_no_width: Option<i32>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct UpdateProjectRequest {
    pub version: i32,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub client: Option<String>,
    #[serde(default)]
    pub location: Option<String>,
    #[serde(default)]
    pub site: Option<String>,
    #[serde(rename = "idPrefix", default)]
    pub id_prefix: Option<String>,
    #[serde(rename = "idWidth", default)]
    pub id_width: Option<i32>,
    #[serde(rename = "certNoPrefix", default)]
    pub cert_no_prefix: Option<String>,
    #[serde(rename = "certNoWidth", default)]
    pub cert_no_width: Option<i32>,
}

// The two project lookups the id-addressed routes need are the write pilot's:
// `find_project_by_code` (org-scoped 404) and `find_project_by_id` (the row's
// own project, org-scoped) — imported from `crate::materials` above, one copy
// of the fence, never two.

#[cfg(test)]
mod tests {
    use super::*;
    use crate::materials::MutationBody;
    use serde_json::json;

    #[test]
    fn the_mutation_envelope_reuses_the_write_pilots_wire_shape() {
        let mut body = MutationBody::committed(new_operation_id(), json!({ "id": 412 }));
        body.warnings
            .push("ID number: CCCD encodes birth year 2000 but DOB says 1995".into());
        let value = serde_json::to_value(&body).unwrap();
        assert_eq!(value["outcome"], "Committed");
        assert_eq!(value["warnings"].as_array().unwrap().len(), 1);
        assert_eq!(value["fieldErrors"], json!({}));
        assert_eq!(value["recoveryAction"], Value::Null);
    }

    #[test]
    fn the_operation_id_is_32_lowercase_hex_digits() {
        let id = new_operation_id();
        assert_eq!(id.len(), 32);
        assert!(!id.contains('-'));
    }

    #[test]
    fn a_present_value_replaces_and_an_absent_one_leaves_the_row_alone() {
        assert_eq!(merged(Some("  B "), Some("A")), Some("B".into()));
        assert_eq!(merged(None, Some("A")), Some("A".into()));
        assert_eq!(merged(Some(""), Some("A")), None);
        assert_eq!(merged(None, None), None);
    }

    #[test]
    fn clean_turns_empty_into_nothing() {
        assert_eq!(clean(&Some("  MTC ".into())), Some("MTC"));
        assert_eq!(clean(&Some("   ".into())), None);
        assert_eq!(clean(&None), None);
    }

    #[test]
    fn an_empty_extra_object_stores_null_like_the_reference() {
        assert_eq!(extra_value(None), None);
        assert_eq!(extra_value(Some(&serde_json::Map::new())), None);
        let extra: serde_json::Map<String, Value> =
            serde_json::from_str(r#"{"area":"A"}"#).unwrap();
        assert_eq!(extra_value(Some(&extra)), Some(json!({"area":"A"})));
    }

    #[test]
    fn a_welder_request_without_a_name_is_the_domain_refusal_not_a_binder_error() {
        let (errors, warnings) = welder_validation(Some("   "), None, None, Some("Active"));
        assert_eq!(errors["name"], "Name is required.");
        assert!(warnings.is_empty());
    }

    #[test]
    fn a_future_dob_and_an_unknown_status_are_field_refusals() {
        let tomorrow = wms_core::registers::today_local() + chrono::Duration::days(1);
        let (errors, _) = welder_validation(Some("A B"), Some(tomorrow), None, Some("Archive"));
        assert_eq!(errors["dob"], "The date of birth cannot be in the future.");
        assert!(errors["status"].starts_with("Status must be Active, Inactive or Blacklist"));
    }

    #[test]
    fn an_id_number_that_disagrees_with_the_dob_warns_and_never_blocks() {
        // 001 2 00 … — digit 4 is the 20xx century code and the year digits are
        // "00", so the number encodes birth year 2000; the DOB says 1995.
        let (errors, warnings) = welder_validation(
            Some("Van A"),
            Some(chrono::NaiveDate::from_ymd_opt(1995, 5, 5).unwrap()),
            Some("001200456789"),
            Some("Active"),
        );
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].starts_with("ID number: CCCD encodes birth year 2000"));
    }

    #[test]
    fn a_non_cccd_identity_is_not_warned_about() {
        let (_, warnings) =
            welder_validation(Some("Van A"), None, Some("0123456789"), Some("Active"));
        assert!(warnings.is_empty());
    }

    #[test]
    fn the_policy_default_fills_valid_until_for_a_qualification_earned_here() {
        let request = CreateCertificateRequest {
            discipline: Some("DW".into()),
            process: Some("GTAW".into()),
            position: Some("6G".into()),
            code: Some("ASME IX".into()),
            date_of_test: Some(chrono::NaiveDate::from_ymd_opt(2026, 1, 15).unwrap()),
            valid_until: None,
            base_metal: None,
            od_range: None,
            thickness_range: None,
            backing: None,
            consumable_range: None,
            expiry_date: None,
            issuer_cert_no: None,
            wqt_ref: None,
            issued_in_project: None,
            origin: None,
            qualified_position: None,
            note: None,
        };
        let date_of_test = request.date_of_test.unwrap();
        let (valid_until, warnings, errors) =
            resolve_valid_until(&request, date_of_test, wms_core::registers::ORIGIN_DEFAULT);
        assert!(errors.is_empty());
        assert_eq!(
            valid_until.expect("policy fills the date").to_string(),
            "2026-07-14"
        );
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("180 days"));
    }

    #[test]
    fn a_pre_qualified_certificate_must_carry_its_own_valid_until() {
        let request = CreateCertificateRequest {
            discipline: Some("DW".into()),
            process: Some("GTAW".into()),
            position: Some("6G".into()),
            code: Some("ASME IX".into()),
            date_of_test: Some(chrono::NaiveDate::from_ymd_opt(2026, 1, 15).unwrap()),
            valid_until: None,
            base_metal: None,
            od_range: None,
            thickness_range: None,
            backing: None,
            consumable_range: None,
            expiry_date: None,
            issuer_cert_no: None,
            wqt_ref: None,
            issued_in_project: None,
            origin: Some("Pre-Qualified".into()),
            qualified_position: None,
            note: None,
        };
        let (valid_until, _, errors) = resolve_valid_until(
            &request,
            request.date_of_test.unwrap(),
            wms_core::registers::ORIGIN_PRE_QUALIFIED,
        );
        assert!(valid_until.is_none());
        assert_eq!(
            errors["validUntil"],
            "Valid until must be a valid date in YYYY-MM-DD format."
        );
    }

    #[test]
    fn a_stated_valid_until_must_match_the_policy_exactly() {
        let mut request = CreateCertificateRequest {
            discipline: Some("DW".into()),
            process: Some("GTAW".into()),
            position: Some("6G".into()),
            code: Some("ASME IX".into()),
            date_of_test: Some(chrono::NaiveDate::from_ymd_opt(2026, 1, 15).unwrap()),
            valid_until: Some(chrono::NaiveDate::from_ymd_opt(2026, 7, 15).unwrap()),
            base_metal: None,
            od_range: None,
            thickness_range: None,
            backing: None,
            consumable_range: None,
            expiry_date: None,
            issuer_cert_no: None,
            wqt_ref: None,
            issued_in_project: None,
            origin: None,
            qualified_position: None,
            note: None,
        };
        let (_, _, errors) = resolve_valid_until(
            &request,
            request.date_of_test.unwrap(),
            wms_core::registers::ORIGIN_DEFAULT,
        );
        assert!(errors["validUntil"].contains("180 days after the date of test (2026-07-14)"));

        request.valid_until = Some(chrono::NaiveDate::from_ymd_opt(2025, 1, 15).unwrap());
        let (_, _, errors) = resolve_valid_until(
            &request,
            request.date_of_test.unwrap(),
            wms_core::registers::ORIGIN_DEFAULT,
        );
        assert_eq!(
            errors["validUntil"],
            "Valid until must be on or after the date of test."
        );
    }

    #[test]
    fn the_expiry_suggestion_comes_from_the_issuing_body_only_for_a_new_number() {
        let request = CreateCertificateRequest {
            discipline: Some("DW".into()),
            process: Some("GTAW".into()),
            position: Some("6G".into()),
            code: Some("ASME IX".into()),
            date_of_test: Some(chrono::NaiveDate::from_ymd_opt(2026, 2, 28).unwrap()),
            valid_until: None,
            base_metal: None,
            od_range: None,
            thickness_range: None,
            backing: None,
            consumable_range: None,
            expiry_date: None,
            issuer_cert_no: Some("INY-CER.26.1126".into()),
            wqt_ref: None,
            issued_in_project: None,
            origin: Some("Pre-Qualified".into()),
            qualified_position: None,
            note: None,
        };
        let mut warnings = Vec::new();
        let expiry = resolve_expiry_date(&request, request.date_of_test.unwrap(), &mut warnings);
        assert_eq!(
            expiry.map(|date| date.to_string()).as_deref(),
            Some("2029-02-28")
        );
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("Bureau Veritas"));

        // A stated expiry is a fact, never rewritten.
        let mut stated = request.clone();
        stated.expiry_date = Some(chrono::NaiveDate::from_ymd_opt(2030, 1, 1).unwrap());
        let mut warnings = Vec::new();
        assert_eq!(
            resolve_expiry_date(&stated, stated.date_of_test.unwrap(), &mut warnings)
                .map(|date| date.to_string()),
            Some("2030-01-01".into())
        );
        assert!(warnings.is_empty());

        // A number the rule does not know suggests nothing.
        let mut unknown = request.clone();
        unknown.issuer_cert_no = Some("OTHER-1".into());
        let mut warnings = Vec::new();
        assert!(
            resolve_expiry_date(&unknown, unknown.date_of_test.unwrap(), &mut warnings).is_none()
        );
        assert!(warnings.is_empty());
    }

    #[test]
    fn a_default_day_of_test_is_refused_like_the_reference_binds_it() {
        assert!(date_is_default(
            chrono::NaiveDate::from_ymd_opt(1, 1, 1).unwrap()
        ));
        assert!(!date_is_default(
            chrono::NaiveDate::from_ymd_opt(2026, 1, 15).unwrap()
        ));
    }

    #[test]
    fn a_duplicate_certificate_number_is_reported_on_the_number_field() {
        let error = certificate_unique_error("uq_certificate_org_issuer", Some("INY-1"));
        assert_eq!(error.status, axum::http::StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(error.code, "unique_violation");
        assert!(error.message.contains("INY-1"));
    }

    #[test]
    fn a_duplicate_drawing_number_is_reported_on_the_number_field() {
        let error = drawing_unique_error("idx_drawing_number_rev");
        assert_eq!(error.code, "unique_violation");
        assert!(error.field_errors.as_ref().unwrap().contains_key("number"));
    }

    #[test]
    fn a_duplicate_project_code_is_reported_on_the_code_field() {
        let error = project_unique_error("idx_project_code");
        assert_eq!(error.code, "unique_violation");
        assert!(error.field_errors.as_ref().unwrap().contains_key("code"));
    }

    #[test]
    fn a_duplicate_identity_number_is_reported_on_the_id_field() {
        let error = welder_unique_error("uq_welder_org_id_number");
        assert!(
            error
                .field_errors
                .as_ref()
                .unwrap()
                .contains_key("idNumber")
        );
        let legacy = welder_unique_error("idx_welder_idnumber");
        assert!(legacy.field_errors.is_some());
    }

    #[test]
    fn the_project_row_maps_the_summary_shape_the_client_reads() {
        let row = ProjectRow {
            timezone: "Asia/Ho_Chi_Minh".into(),
            id: 9,
            org_id: 1,
            code: "W2M".into(),
            name: "Name".into(),
            client: "Client".into(),
            location: "Loc".into(),
            site: "Site".into(),
            id_prefix: "W2M".into(),
            id_width: 5,
            cert_no_prefix: "C".into(),
            cert_no_width: 6,
            updated_at: chrono::DateTime::<chrono::Utc>::UNIX_EPOCH,
            updated_by: Some(3),
            version: 2,
        };
        let summary = to_summary(&row);
        assert_eq!(summary.id_width, 5);
        assert_eq!(summary.cert_no_width, 6);
        assert_eq!(summary.version, 2);
    }
}
