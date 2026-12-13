//! The bill of material: reads for every signed-in member, and — behind the
//! `WMS_ENABLE_WRITES` flag — the write pilot.
//!
//! <para>The write half is the port of `MaterialService` +
//! `MaterialRepository`: the same gates in the same order, the same rules, the
//! same envelopes. Every write is a transaction that stores the business row
//! AND its audit entry together (api-contract §1.9), carries the version the
//! client saw (a stale one ⇒ 409 with the server's current row), and turns a
//! duplicate heat number into 422 `unique_violation` — never a bare 409, which
//! is about versions and would open the wrong dialog on the client.</para>
//!
//! <para>What is deliberately NOT here yet: the Excel import/export, and the
//! allocations (`/api/v1/materials/{id}/allocations`). The import is an
//! all-or-nothing upsert with presence-based updates and its own refusal
//! envelope — it moves over in its own step, once the single-row write has
//! proven the plumbing.</para>

use std::collections::BTreeMap;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::db::{PgPool, Row};
use crate::error::{ApiError, ApiResult};
use crate::permission_gate::PermissionMap;
use crate::permissions;
use wms_contract::ConflictBody;

use rust_decimal::Decimal;

#[cfg(test)]
mod tests;
/// The one heat, shaped as the contract's `MaterialDto` (api-contract §3.5).
mod write;

#[cfg(test)]
use write::*;
pub use write::{create, field_set_for, soft_delete, update};

/// The list and the single-row read share this mapping — a shape each has
/// separately is a shape that can drift.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MaterialDto {
    pub id: i64,
    #[serde(rename = "heatNo")]
    pub heat_no: String,
    #[serde(rename = "mtcNo")]
    pub mtc_no: Option<String>,
    pub description: Option<String>,
    pub grade: Option<String>,
    pub spec: Option<String>,
    pub size: Option<String>,
    pub qty: Option<Value>,
    pub unit: Option<String>,
    #[serde(rename = "receivedDate")]
    pub received_date: Option<chrono::NaiveDate>,
    pub location: Option<String>,
    pub extra: Option<Value>,
    pub version: i32,
}

/// The row as the database holds it. `updated_at`/`updated_by` ride along for
/// the body of a 409: the conflict names WHO changed the row and WHEN, which
/// is what lets the client offer "keep mine" without a second round trip.
#[derive(Debug, Clone)]
pub struct MaterialRow {
    pub id: i64,
    pub project_id: i64,
    pub heat_no: String,
    pub mtc_no: Option<String>,
    pub description: Option<String>,
    pub grade: Option<String>,
    pub spec: Option<String>,
    pub size: Option<String>,
    pub qty: Option<Decimal>,
    pub unit: Option<String>,
    pub received_date: Option<chrono::NaiveDate>,
    pub location: Option<String>,
    pub extra_json: Option<Value>,
    pub updated_at: chrono::DateTime<chrono::Utc>,
    pub updated_by: Option<i64>,
    pub version: i32,
}

const SELECT_COLUMNS: &str = "m.id, m.project_id, m.heat_no, m.mtc_no, m.description, m.grade, \
     m.spec, m.size, m.qty, m.unit, m.received_date, m.location, m.extra_json, \
     m.updated_at, m.updated_by, m.version";

/// The row mapper for the SELECT above; the list endpoint maps its rows
/// through the same function so a read shape cannot grow a second copy.
pub(crate) fn map_row(row: crate::db::PgRow) -> MaterialRow {
    MaterialRow {
        id: row.get("id"),
        project_id: row.get("project_id"),
        heat_no: row.get("heat_no"),
        mtc_no: row.get("mtc_no"),
        description: row.get("description"),
        grade: row.get("grade"),
        spec: row.get("spec"),
        size: row.get("size"),
        qty: row.get("qty"),
        unit: row.get("unit"),
        received_date: row.get("received_date"),
        location: row.get("location"),
        extra_json: row.get("extra_json"),
        updated_at: row.get("updated_at"),
        updated_by: row.get("updated_by"),
        version: row.get("version"),
    }
}

/// One live row, or none. A soft-deleted row is none: every screen and every
/// write gate treats it as gone.
pub async fn find_row(pool: &PgPool, id: i64) -> ApiResult<Option<MaterialRow>> {
    Ok(crate::db::query(&format!(
        "SELECT {SELECT_COLUMNS}
         FROM material_item m
         WHERE m.id = $1 AND m.deleted_at IS NULL"
    ))
    .bind(id)
    .fetch_optional(pool)
    .await?
    .map(map_row))
}

/// A NUMERIC is a JSON number on the wire, the way .NET's decimal serializes.
pub fn decimal_to_json(qty: Decimal) -> Value {
    Value::Number(
        serde_json::Number::from_str(&qty.to_string())
            .expect("a PostgreSQL NUMERIC is a valid JSON number"),
    )
}

pub fn to_dto(row: &MaterialRow) -> MaterialDto {
    MaterialDto {
        id: row.id,
        heat_no: row.heat_no.clone(),
        mtc_no: row.mtc_no.clone(),
        description: row.description.clone(),
        grade: row.grade.clone(),
        spec: row.spec.clone(),
        size: row.size.clone(),
        qty: row.qty.map(decimal_to_json),
        unit: row.unit.clone(),
        received_date: row.received_date,
        location: row.location.clone(),
        extra: row.extra_json.clone(),
        version: row.version,
    }
}

// ----------------------------------------------------------------- requests

/// The body of "add a heat to this project's BOM" (api-contract §3.5).
/// `heatNo` may arrive absent or null despite the C# positional record's required
/// annotation; the domain rule then returns the same field refusal as an empty heat.
#[derive(Debug, Clone, Deserialize)]
pub struct CreateMaterialRequest {
    #[serde(rename = "heatNo", alias = "HeatNo", default)]
    pub heat_no: Option<String>,
    #[serde(rename = "mtcNo", alias = "MtcNo", default)]
    pub mtc_no: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub grade: Option<String>,
    #[serde(default)]
    pub spec: Option<String>,
    #[serde(default)]
    pub size: Option<String>,
    #[serde(default, with = "rust_decimal::serde::arbitrary_precision_option")]
    pub qty: Option<Decimal>,
    #[serde(default)]
    pub unit: Option<String>,
    #[serde(rename = "receivedDate", default)]
    pub received_date: Option<chrono::NaiveDate>,
    #[serde(default)]
    pub location: Option<String>,
    /// The custom values of one row. Typed as a MAP, not a bare `Value`, so a
    /// non-object arrives as a malformed request — the same refusal .NET's
    /// dictionary binding gives.
    #[serde(default)]
    pub extra: Option<serde_json::Map<String, Value>>,
}

/// The body of "change a heat". Absent fields stay as they are; a stale
/// `version` ⇒ 409.
#[derive(Debug, Clone, Deserialize)]
pub struct UpdateMaterialRequest {
    pub version: i32,
    #[serde(rename = "heatNo", default)]
    pub heat_no: Option<String>,
    #[serde(rename = "mtcNo", default)]
    pub mtc_no: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub grade: Option<String>,
    #[serde(default)]
    pub spec: Option<String>,
    #[serde(default)]
    pub size: Option<String>,
    #[serde(default, deserialize_with = "decimal_patch")]
    pub qty: Option<Option<Decimal>>,
    #[serde(default)]
    pub unit: Option<String>,
    #[serde(
        rename = "receivedDate",
        default,
        deserialize_with = "wms_contract::registers::deserialize_present"
    )]
    pub received_date: Option<Option<chrono::NaiveDate>>,
    #[serde(default)]
    pub location: Option<String>,
    #[serde(default)]
    pub extra: Option<serde_json::Map<String, Value>>,
}

fn decimal_patch<'de, D>(deserializer: D) -> Result<Option<Option<Decimal>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    rust_decimal::serde::arbitrary_precision_option::deserialize(deserializer).map(Some)
}

/// The body of "remove a heat": the version the caller was looking at, and
/// nothing else.
#[derive(Debug, Clone, Deserialize)]
pub struct DeleteMaterialRequest {
    pub version: i32,
}

/// The write envelope every endpoint answers with — the port of
/// `MutationResult<T>` as it actually leaves the .NET serializer: the nullable
/// members are `null` on the wire, not absent, because the shadow comparison
/// treats presence and null as different shapes.
#[derive(Debug, Serialize)]
pub struct MutationBody<T: Serialize> {
    pub outcome: &'static str,
    #[serde(rename = "operationId")]
    pub operation_id: String,
    pub data: T,
    #[serde(rename = "fieldErrors")]
    pub field_errors: serde_json::Map<String, Value>,
    pub warnings: Vec<String>,
    #[serde(rename = "recoveryAction")]
    pub recovery_action: Option<String>,
    #[serde(rename = "userMessage")]
    pub user_message: Option<String>,
}

impl<T: Serialize> MutationBody<T> {
    pub fn committed(operation_id: String, data: T) -> Self {
        Self {
            outcome: "Committed",
            operation_id,
            data,
            field_errors: serde_json::Map::new(),
            warnings: Vec::new(),
            recovery_action: None,
            user_message: None,
        }
    }
}

/// The operation id a successful write carries: the same shape
/// `Guid.NewGuid().ToString("N")` produces — 32 lowercase hex digits, no dashes.
pub fn new_operation_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

// --------------------------------------------------------------- the gates

/// The project the URL names — org-scoped, like `ProjectsService.RequireProject`.
/// A deleted or never-created code is the same thing to the caller: no such place.
#[derive(Debug, Clone)]
pub struct ProjectRef {
    pub id: i64,
    pub code: String,
    pub name: String,
    pub client: String,
    pub location: Option<String>,
    pub org_id: i64,
    /// The per-project column shape (`project.field_sets`), read beside the
    /// row so the extra values of one request are checked against the set that
    /// governs them without a second lookup that could disagree.
    pub field_sets: Option<Value>,
    /// The Weld Map column block the import matches workbook headers against.
    pub weld_map: Option<Value>,
    /// The project's IANA timezone; display and "today" defaults follow it.
    pub timezone: chrono_tz::Tz,
}

pub async fn find_project_by_code(pool: &PgPool, code: &str, org_id: i64) -> ApiResult<ProjectRef> {
    let trimmed = code.trim();
    crate::db::query(
        "SELECT id, org_id, code, name, client, location, field_sets, weld_map, timezone
         FROM project
         WHERE code = $1 AND org_id = $2 AND deleted_at IS NULL",
    )
    .bind(trimmed)
    .bind(org_id)
    .fetch_optional(pool)
    .await?
    .map(project_ref)
    .ok_or_else(|| ApiError::not_found(format!("No such project '{trimmed}'.")))
}

/// The project a row belongs to, org-scoped — `RequireProjectFor` in the
/// service. `material_item` carries no org of its own, so this lookup IS the
/// tenant boundary for `/api/v1/materials/{id}`.
pub async fn find_project_by_id(
    pool: &PgPool,
    project_id: i64,
    org_id: i64,
) -> ApiResult<ProjectRef> {
    crate::db::query(
        "SELECT id, org_id, code, name, client, location, field_sets, weld_map, timezone
         FROM project
         WHERE id = $1 AND org_id = $2 AND deleted_at IS NULL",
    )
    .bind(project_id)
    .bind(org_id)
    .fetch_optional(pool)
    .await?
    .map(project_ref)
    .ok_or_else(|| ApiError::not_found("The material's project no longer exists."))
}

fn project_ref(row: crate::db::PgRow) -> ProjectRef {
    ProjectRef {
        id: row.get("id"),
        org_id: row.get("org_id"),
        code: row.get("code"),
        name: row.get("name"),
        client: row.get("client"),
        location: row.get("location"),
        field_sets: row.get("field_sets"),
        weld_map: row.get("weld_map"),
        timezone: row
            .get::<String, _>("timezone")
            .parse()
            .unwrap_or_else(|_| {
                tracing::warn!("project has an unknown IANA timezone; falling back to UTC");
                chrono_tz::UTC
            }),
    }
}

/// The finer fence, applied with the map an id-addressed endpoint has to load
/// itself: the middleware only preloads it when the PATH names a project, and
/// `/api/v1/materials/{id}` names a row instead.
pub async fn load_permission_map(
    pool: &PgPool,
    user: &crate::auth::CurrentUser,
    project_code: &str,
) -> ApiResult<PermissionMap> {
    if user.is_admin() {
        return Ok(PermissionMap::default());
    }
    Ok(PermissionMap(
        crate::permission_gate::load(pool, user.id, user.org_id, project_code).await?,
    ))
}

/// Membership first, then the permission key — the one fence
/// `MaterialService.RequireProjectFor` applies.
pub async fn ensure_write_permission(
    pool: &PgPool,
    user: &crate::auth::CurrentUser,
    project_code: &str,
) -> ApiResult<()> {
    let map = load_permission_map(pool, user, project_code).await?;
    crate::permission_gate::ensure(user, &map, project_code, permissions::MATERIAL_EDIT)
}

pub async fn ensure_view_permission(
    pool: &PgPool,
    user: &crate::auth::CurrentUser,
    project_code: &str,
) -> ApiResult<()> {
    let map = load_permission_map(pool, user, project_code).await?;
    crate::permission_gate::ensure(user, &map, project_code, permissions::MATERIAL_VIEW)
}
