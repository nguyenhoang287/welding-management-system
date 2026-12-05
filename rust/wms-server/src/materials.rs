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

/// The one heat, shaped as the contract's `MaterialDto` (api-contract §3.5).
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
    #[serde(default, with = "rust_decimal::serde::arbitrary_precision_option")]
    pub qty: Option<Decimal>,
    #[serde(default)]
    pub unit: Option<String>,
    #[serde(rename = "receivedDate", default)]
    pub received_date: Option<chrono::NaiveDate>,
    #[serde(default)]
    pub location: Option<String>,
    #[serde(default)]
    pub extra: Option<serde_json::Map<String, Value>>,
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

// -------------------------------------------------------------- the writes

/// Add a heat. Returns the row as the database now holds it — schema defaults
/// included — never what the caller meant to write.
pub async fn create(
    pool: &PgPool,
    project: &ProjectRef,
    request: &CreateMaterialRequest,
    user: &crate::auth::CurrentUser,
) -> ApiResult<MaterialDto> {
    let mut errors = wms_core::materials::validate(wms_core::materials::MaterialFields {
        heat_no: request.heat_no.as_deref(),
        qty: qty_sign(request.qty),
        unit: request.unit.as_deref(),
        mtc_no: request.mtc_no.as_deref(),
        description: request.description.as_deref(),
        grade: request.grade.as_deref(),
        spec: request.spec.as_deref(),
        size: request.size.as_deref(),
        location: request.location.as_deref(),
    });
    merge_into(
        &mut errors,
        validate_extra(project.field_sets.as_ref(), request.extra.as_ref()),
    );
    if !errors.is_empty() {
        return Err(ApiError::validation(errors));
    }

    let extra_json = extra_value(request.extra.as_ref());
    let heat_no = request
        .heat_no
        .as_deref()
        .unwrap_or_default()
        .trim()
        .to_string();

    let mut tx = pool.begin().await?;
    let row = crate::db::query(
        "WITH inserted AS (
             INSERT INTO material_item (project_id, heat_no, mtc_no, description, grade, spec, size,
                                        qty, unit, received_date, location,
                                        extra_json, created_by, updated_by)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $13)
             RETURNING id, to_jsonb(material_item)::text AS doc
         )
         SELECT i.id, i.doc, (SELECT org_id FROM project WHERE id = $1) AS org_id
         FROM inserted i",
    )
    .bind(project.id)
    .bind(&heat_no)
    .bind(clean(&request.mtc_no))
    .bind(clean(&request.description))
    .bind(clean(&request.grade))
    .bind(clean(&request.spec))
    .bind(clean(&request.size))
    .bind(request.qty)
    .bind(clean(&request.unit))
    .bind(request.received_date)
    .bind(clean(&request.location))
    .bind(extra_json)
    .bind(user.id)
    .fetch_one(&mut *tx)
    .await
    .map_err(map_write_error)?;
    let id: i64 = row.get("id");
    let doc = audit_document_from_row(&row, "doc")?;
    let org_id: i64 = row.get("org_id");

    record_audit(
        &mut tx,
        org_id,
        "material",
        "create",
        None,
        Some(&doc),
        user.id,
    )
    .await?;
    tx.commit().await?;

    let fresh = find_row(pool, id)
        .await?
        .ok_or_else(|| ApiError::new_internal("The heat vanished right after it was written."))?;
    Ok(to_dto(&fresh))
}

/// Change a heat. `Ok` carries the row after the write; a stale version is the
/// 409 the `ConflictFactory` builds — the server's current row in FULL, with
/// the name of whoever moved it.
pub async fn update(
    pool: &PgPool,
    id: i64,
    request: &UpdateMaterialRequest,
    user: &crate::auth::CurrentUser,
) -> ApiResult<MaterialDto> {
    let current = find_row(pool, id)
        .await?
        .ok_or_else(|| ApiError::not_found("No such material."))?;
    let project = find_project_by_id(pool, current.project_id, user.org_id).await?;
    ensure_write_permission(pool, user, &project.code).await?;

    // Absent fields stay as they are; present ones are cleaned before the row
    // takes them. An explicitly EMPTY string is a clear — the request carried
    // the field, and empty means the caller wants it gone.
    let heat_no = match request.heat_no.as_deref() {
        None => current.heat_no.clone(),
        Some(value) => value.trim().to_string(),
    };
    let mtc_no = merged(request.mtc_no.as_deref(), current.mtc_no.as_deref());
    let description = merged(
        request.description.as_deref(),
        current.description.as_deref(),
    );
    let grade = merged(request.grade.as_deref(), current.grade.as_deref());
    let spec = merged(request.spec.as_deref(), current.spec.as_deref());
    let size = merged(request.size.as_deref(), current.size.as_deref());
    let qty = request.qty.or(current.qty);
    let unit = merged(request.unit.as_deref(), current.unit.as_deref());
    let received_date = request.received_date.or(current.received_date);
    let location = merged(request.location.as_deref(), current.location.as_deref());
    let extra_json = match request.extra.as_ref() {
        None => current.extra_json.clone(),
        Some(extra) => extra_value(Some(extra)),
    };

    let mut errors = wms_core::materials::validate(wms_core::materials::MaterialFields {
        heat_no: Some(&heat_no),
        qty: qty_sign(qty),
        unit: unit.as_deref(),
        mtc_no: mtc_no.as_deref(),
        description: description.as_deref(),
        grade: grade.as_deref(),
        spec: spec.as_deref(),
        size: size.as_deref(),
        location: location.as_deref(),
    });
    if request.extra.is_some() {
        merge_into(
            &mut errors,
            validate_extra(project.field_sets.as_ref(), request.extra.as_ref()),
        );
    }
    if !errors.is_empty() {
        return Err(ApiError::validation(errors));
    }

    let mut tx = pool.begin().await?;
    let row = crate::db::query(
        "WITH snapshot AS MATERIALIZED (
             SELECT to_jsonb(t)::text AS doc FROM material_item t WHERE t.id = $2
         )
         UPDATE material_item AS t
         SET heat_no = $1, mtc_no = $3, description = $4, grade = $5, spec = $6, size = $7,
             qty = $8, unit = $9, received_date = $10, location = $11,
             extra_json = $12,
             updated_at = now(), updated_by = COALESCE($13, updated_by),
             version = version + 1
         FROM snapshot
         WHERE id = $2 AND version = $14
         RETURNING snapshot.doc AS before_doc, to_jsonb(t)::text AS after_doc,
                   (SELECT org_id FROM project p WHERE p.id = t.project_id) AS tenant_id",
    )
    .bind(&heat_no)
    .bind(id)
    .bind(&mtc_no)
    .bind(&description)
    .bind(&grade)
    .bind(&spec)
    .bind(&size)
    .bind(qty)
    .bind(&unit)
    .bind(received_date)
    .bind(&location)
    .bind(extra_json)
    .bind(user.id)
    .bind(request.version)
    .fetch_optional(&mut *tx)
    .await
    .map_err(map_write_error)?;

    let Some(row) = row else {
        // A stale version changed nothing — the transaction ends with no audit
        // row, because a refused write must not leave a record saying it happened.
        tx.rollback().await.ok();
        return Err(stale_version_conflict(pool, id, request.version, &current).await?);
    };

    let before_doc = audit_document_from_row(&row, "before_doc")?;
    let after_doc = audit_document_from_row(&row, "after_doc")?;
    let tenant_id: i64 = row.get("tenant_id");
    record_audit(
        &mut tx,
        tenant_id,
        "material",
        "update",
        Some(&before_doc),
        Some(&after_doc),
        user.id,
    )
    .await?;
    tx.commit().await?;

    let after = find_row(pool, id)
        .await?
        .ok_or_else(|| ApiError::new_internal("The heat vanished right after it was written."))?;
    Ok(to_dto(&after))
}

/// Remove a heat — a soft delete, so trace reports can still name what the
/// heat once was. The route answers 204: a body would invite a client to show
/// a row the server has already removed from every list.
pub async fn soft_delete(
    pool: &PgPool,
    id: i64,
    version: i32,
    user: &crate::auth::CurrentUser,
) -> ApiResult<()> {
    let current = find_row(pool, id)
        .await?
        .ok_or_else(|| ApiError::not_found("No such material."))?;
    let project = find_project_by_id(pool, current.project_id, user.org_id).await?;
    ensure_write_permission(pool, user, &project.code).await?;

    let mut tx = pool.begin().await?;
    let row = crate::db::query(
        "WITH snapshot AS MATERIALIZED (
             SELECT to_jsonb(t)::text AS doc FROM material_item t WHERE t.id = $2
         )
         UPDATE material_item AS t
         SET deleted_at = now(), deleted_by = $1,
             updated_at = now(), updated_by = $1,
             version = version + 1
         FROM snapshot
         WHERE id = $2 AND version = $3
         RETURNING snapshot.doc AS before_doc, to_jsonb(t)::text AS after_doc,
                   (SELECT org_id FROM project p WHERE p.id = t.project_id) AS tenant_id",
    )
    .bind(user.id)
    .bind(id)
    .bind(version)
    .fetch_optional(&mut *tx)
    .await?;

    let Some(row) = row else {
        tx.rollback().await.ok();
        return Err(stale_version_conflict(pool, id, version, &current).await?);
    };

    let before_doc = audit_document_from_row(&row, "before_doc")?;
    let after_doc = audit_document_from_row(&row, "after_doc")?;
    let tenant_id: i64 = row.get("tenant_id");
    record_audit(
        &mut tx,
        tenant_id,
        "material",
        "delete",
        Some(&before_doc),
        Some(&after_doc),
        user.id,
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

/// The 409 the client can act on: the row's current state in full, and the
/// NAME of whoever changed it — "changed by somebody else" without a name is a
/// message nobody can act on. The .NET `ConflictFactory` returns the same body
/// for both reasons a version check can fail (row moved on, row deleted): a
/// deleted row still answers with the state the caller last saw.
async fn stale_version_conflict(
    pool: &PgPool,
    id: i64,
    expected_version: i32,
    current: &MaterialRow,
) -> ApiResult<ApiError> {
    // A re-read first: the row that beat the caller may have moved further on.
    let fresh = find_row(pool, id).await?.unwrap_or_else(|| current.clone());
    let changed_by = match fresh.updated_by {
        None => None,
        Some(user_id) => crate::db::query("SELECT id, display_name FROM app_user WHERE id = $1")
            .bind(user_id)
            .fetch_optional(pool)
            .await?
            .map(|row| wms_contract::UserRef {
                user_id: row.get("id"),
                display_name: row.get("display_name"),
            }),
    };
    let who = changed_by
        .as_ref()
        .map(|user| user.display_name.as_str())
        .unwrap_or("somebody else")
        .to_string();
    let body = ConflictBody {
        resource: "material".into(),
        id,
        expected_version,
        current_version: fresh.version,
        changed_by,
        changed_at: Some(fresh.updated_at),
        changed_fields: Vec::new(),
        current: Some(serde_json::to_value(to_dto(&fresh)).expect("a DTO serializes")),
    };
    Ok(ApiError::conflict(
        format!("This material was changed by {who} while you were editing it."),
        body,
    ))
}

/// One audit entry, written on the SAME transaction as the change. `None`
/// operation id matches the .NET repositories, which record the operation id
/// only for imports.
async fn record_audit(
    tx: &mut crate::db::Transaction<'_, crate::db::Postgres>,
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

/// A unique-key collision is 422, not 500: the heat number is the key a trace
/// runs on, and a duplicate is content the caller chose, not a server bug.
/// Every other refusal keeps its shape.
fn map_write_error(error: crate::db::Error) -> ApiError {
    if let crate::db::Error::Database(ref database_error) = error
        && database_error.is_unique_violation()
    {
        let constraint = database_error
            .constraint()
            .unwrap_or("unnamed constraint")
            .to_string();
        let message = format!("A row with the same unique key already exists ({constraint}).");
        return ApiError::unique_violation(Some(heat_field_of(&constraint)), message);
    }
    ApiError::from(error)
}

/// The client field the collision is about — always the heat for this table.
/// The .NET field map has one entry (`idx_material_item_heat` ⇒ `heatNo`), and
/// its fallback for an index it does not know is the same key, so an index the
/// map never heard of still reports the heat.
fn heat_field_of(constraint: &str) -> &'static str {
    match constraint {
        "idx_material_item_heat" => "heatNo",
        _ => "heatNo",
    }
}

// ------------------------------------------------------------- value rules

/// The rule reads only the sign of the quantity — see `wms_core::materials`.
fn qty_sign(qty: Option<Decimal>) -> Option<wms_core::materials::QtySign> {
    qty.map(|qty| {
        if qty.is_sign_negative() {
            wms_core::materials::QtySign::Negative
        } else {
            wms_core::materials::QtySign::NonNegative
        }
    })
}

fn clean(value: &Option<String>) -> Option<&str> {
    value
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

/// A present request value replaces the stored one (trimmed, empty → null); an
/// absent one leaves the stored value alone. `None` means "the request did not
/// name the field"; `Some("")` means "the caller wants it cleared".
fn merged(request: Option<&str>, current: Option<&str>) -> Option<String> {
    match request {
        None => current.map(str::to_string),
        Some(value) => match value.trim() {
            "" => None,
            trimmed => Some(trimmed.to_string()),
        },
    }
}

/// The custom values of one row, checked against the project's field set — the
/// port of `EntityFieldSetRules.ValidateExtra`. A key the set does not define
/// is refused: the row's extra values are not a place to smuggle untyped data
/// past the definitions.
fn validate_extra(
    field_sets: Option<&Value>,
    extra: Option<&serde_json::Map<String, Value>>,
) -> BTreeMap<String, String> {
    let mut errors = BTreeMap::new();
    let Some(extra) = extra else {
        return errors;
    };
    if extra.is_empty() {
        return errors;
    }

    // First definition wins: a stored blob can carry two custom defs differing
    // only by case, and a read-path rule that crashed on that would take the
    // write down with it (500 instead of an envelope).
    let mut defined: BTreeMap<String, String> = BTreeMap::new();
    for field in custom_fields_of(field_sets) {
        defined
            .entry(field.key.to_lowercase())
            .or_insert_with(|| field.type_.clone());
    }

    for (key, value) in extra {
        let Some(type_) = defined.get(&key.to_lowercase()) else {
            errors.insert(
                format!("extra.{key}"),
                format!("'{key}' is not a column this project has defined."),
            );
            continue;
        };
        match type_.as_str() {
            "Number" if !value.is_number() && !value.is_null() => {
                errors.insert(
                    format!("extra.{key}"),
                    format!("'{key}' holds a number; that value is not one."),
                );
            }
            "Date" if value.is_string() && !is_iso_date(value.as_str().unwrap_or_default()) => {
                errors.insert(
                    format!("extra.{key}"),
                    format!(
                        "'{key}' holds a date (yyyy-MM-dd); '{}' is not one.",
                        value.as_str().unwrap_or_default()
                    ),
                );
            }
            "Date" if !value.is_string() && !value.is_null() => {
                errors.insert(
                    format!("extra.{key}"),
                    format!("'{key}' holds a date written as text."),
                );
            }
            _ => {}
        }
    }
    errors
}

struct CustomField {
    key: String,
    type_: String,
}

/// The custom column definitions one entity lives under, read out of
/// `project.field_sets` — a JSON block keyed by the entity's canonical name
/// ("Material"), each with `hiddenColumns` and `customFields`. Anything missing
/// or unreadable is an empty set, never a refusal: a project that has not
/// touched the field-set screen has no custom columns.
/// The import-facing view of one project's field set.
///
/// <para>An unreadable block is an empty set, not an error, so a project that
/// never opened the column dialog still has the canonical columns only.</para>
pub fn field_set_for(
    project: &ProjectRef,
    entity: &str,
) -> ApiResult<wms_core::imports::EntityFieldSet> {
    let Some(sets) = project.field_sets.as_ref() else {
        return Ok(wms_core::imports::EntityFieldSet::default());
    };
    let Some(block) = sets.get(entity) else {
        return Ok(wms_core::imports::EntityFieldSet::default());
    };
    Ok(serde_json::from_value(block.clone()).unwrap_or_default())
}

fn custom_fields_of(field_sets: Option<&Value>) -> Vec<CustomField> {
    let Some(block) = field_sets.and_then(|sets| sets.get("Material")) else {
        return Vec::new();
    };
    let Some(fields) = block.get("customFields").and_then(Value::as_array) else {
        return Vec::new();
    };
    fields
        .iter()
        .filter_map(|field| {
            let key = field.get("key").and_then(Value::as_str)?.to_string();
            let type_ = field
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("Text")
                .to_string();
            Some(CustomField { key, type_ })
        })
        .collect()
}

/// A date in the shape the exports write: `yyyy-MM-dd`, all ten characters, no
/// single-digit month or day. chrono's own pattern parser would take "2026-2-3"
/// — .NET's `TryParseExact` refuses it, so the extra shape check keeps the two
/// servers honest about the same strings.
fn is_iso_date(text: &str) -> bool {
    let bytes = text.as_bytes();
    if bytes.len() != 10
        || !bytes[0..4].iter().all(u8::is_ascii_digit)
        || bytes[4] != b'-'
        || !bytes[5..7].iter().all(u8::is_ascii_digit)
        || bytes[7] != b'-'
        || !bytes[8..10].iter().all(u8::is_ascii_digit)
    {
        return false;
    }
    chrono::NaiveDate::parse_from_str(text, "%Y-%m-%d").is_ok()
}

/// The stored form of a row's extra values: `null` when there is nothing, the
/// object verbatim when there is. An empty object is nothing — .NET stores
/// `null` for it, and a stored `{}` would make every read answer `"extra": {}`
/// where the .NET one answers `"extra": null`.
fn extra_value(extra: Option<&serde_json::Map<String, Value>>) -> Option<Value> {
    let extra = extra?;
    if extra.is_empty() {
        return None;
    }
    Some(Value::Object(extra.clone()))
}

/// A row document from PostgreSQL is an audit snapshot, not a wire DTO. Its
/// NUMERIC values can exceed JSON's exact-integer range; the workspace enables
/// serde_json's arbitrary-precision representation so the stored evidence keeps
/// the exact text PostgreSQL returned instead of rounding through a float.
fn audit_document_from_row(row: &crate::db::PgRow, column: &str) -> ApiResult<Value> {
    let text: String = row.get(column);
    serde_json::from_str(&text).map_err(|_| {
        ApiError::new_internal("The written material row could not be read for its audit entry.")
    })
}

fn merge_into(target: &mut BTreeMap<String, String>, more: BTreeMap<String, String>) {
    for (key, message) in more {
        target.entry(key).or_insert(message);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn an_audit_snapshot_keeps_a_numeric_value_beyond_json_integer_precision() {
        let text = r#"{"qty":123456789012345678901234567890.123456789}"#;
        let parsed: Value = serde_json::from_str(text).expect("snapshot parses");
        assert_eq!(
            parsed["qty"].as_number().expect("number").to_string(),
            "123456789012345678901234567890.123456789"
        );
    }

    #[test]
    fn the_mutation_envelope_is_the_wire_shape_the_client_reads() {
        let body = MutationBody::committed(
            "abc123".into(),
            serde_json::json!({ "id": 412, "version": 1 }),
        );
        let value = serde_json::to_value(&body).unwrap();
        assert_eq!(value["outcome"], "Committed");
        assert_eq!(value["operationId"], "abc123");
        assert_eq!(value["data"]["id"], 412);
        // Nulls and empties are WRITTEN, not dropped — the .NET serializer
        // includes them and the shadow comparison treats absence as different.
        assert_eq!(value["fieldErrors"], json!({}));
        assert_eq!(value["warnings"], json!([]));
        assert_eq!(value["recoveryAction"], Value::Null);
        assert_eq!(value["userMessage"], Value::Null);
    }

    #[test]
    fn the_operation_id_is_32_lowercase_hex_digits() {
        let id = new_operation_id();
        assert_eq!(id.len(), 32);
        assert!(
            id.chars()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        );
        assert!(!id.contains('-'));
    }

    #[test]
    fn a_present_value_replaces_and_an_absent_one_leaves_the_row_alone() {
        assert_eq!(merged(Some("  H-2 "), Some("H-1")), Some("H-2".into()));
        assert_eq!(merged(None, Some("H-1")), Some("H-1".into()));
        // An explicitly EMPTY string clears the value: the request carried the
        // field, and empty means the caller wants it gone.
        assert_eq!(merged(Some(""), Some("H-1")), None);
        assert_eq!(merged(Some("   "), Some("H-1")), None);
        assert_eq!(merged(None, None), None);
        assert_eq!(merged(Some("H-2"), None), Some("H-2".into()));
    }

    #[test]
    fn clean_turns_empty_into_nothing() {
        assert_eq!(clean(&Some("  MTC-1 ".into())), Some("MTC-1"));
        assert_eq!(clean(&Some("   ".into())), None);
        assert_eq!(clean(&None), None);
    }

    #[test]
    fn the_qty_rule_reads_only_the_sign() {
        let qty = Decimal::new(-5, 0);
        assert_eq!(
            qty_sign(Some(qty)),
            Some(wms_core::materials::QtySign::Negative)
        );
        let qty = Decimal::new(0, 0);
        assert_eq!(
            qty_sign(Some(qty)),
            Some(wms_core::materials::QtySign::NonNegative)
        );
        assert_eq!(qty_sign(None), None);
    }

    fn field_set() -> Value {
        json!({
            "Material": {
                "hiddenColumns": [],
                "customFields": [
                    { "key": "maSon", "label": "Mã sơn", "type": "Text", "order": 0 },
                    { "key": "soLot", "label": "Số lô", "type": "Number", "order": 1 },
                    { "key": "hanSuDung", "label": "Hạn dùng", "type": "Date", "order": 2 }
                ]
            }
        })
    }

    #[test]
    fn the_extra_rule_refuses_what_the_project_never_defined() {
        let set = field_set();

        let errors = validate_extra(
            Some(&set),
            Some(&serde_json::from_str(r#"{ "maSon": "ABC", "unknown": 1 }"#).unwrap()),
        );
        assert_eq!(errors.len(), 1);
        assert_eq!(
            errors["extra.unknown"],
            "'unknown' is not a column this project has defined."
        );

        // Types are checked: a number must be a number, a date must parse.
        let errors = validate_extra(
            Some(&set),
            Some(
                &serde_json::from_str(r#"{ "soLot": "twelve", "hanSuDung": "03/04/2026" }"#)
                    .unwrap(),
            ),
        );
        assert_eq!(
            errors["extra.soLot"],
            "'soLot' holds a number; that value is not one."
        );
        assert_eq!(
            errors["extra.hanSuDung"],
            "'hanSuDung' holds a date (yyyy-MM-dd); '03/04/2026' is not one."
        );

        let errors = validate_extra(
            Some(&set),
            Some(&serde_json::from_str(r#"{ "hanSuDung": 5 }"#).unwrap()),
        );
        assert_eq!(
            errors["extra.hanSuDung"],
            "'hanSuDung' holds a date written as text."
        );

        // Exactly the shapes the set allows pass.
        let errors = validate_extra(
            Some(&set),
            Some(
                &serde_json::from_str(
                    r#"{ "maSon": "ABC", "soLot": 12, "hanSuDung": "2026-02-28", "other": null }"#,
                )
                .unwrap(),
            ),
        );
        assert_eq!(errors.len(), 1); // only "other" is undefined
        assert!(errors.contains_key("extra.other"));

        // An absent extra is nothing to check, and an empty object is nothing.
        assert!(validate_extra(Some(&set), None).is_empty());
        assert!(validate_extra(Some(&set), Some(&serde_json::Map::new())).is_empty());
    }

    #[test]
    fn a_missing_field_set_means_no_custom_columns() {
        // A project that never touched the field-set screen has an empty
        // default, so every extra key is refused — a rule cannot read a set
        // that is not there.
        let errors = validate_extra(
            None,
            Some(&serde_json::from_str(r#"{ "maSon": "ABC" }"#).unwrap()),
        );
        assert_eq!(
            errors["extra.maSon"],
            "'maSon' is not a column this project has defined."
        );
        let errors = validate_extra(
            Some(&json!({})),
            Some(&serde_json::from_str(r#"{ "maSon": "ABC" }"#).unwrap()),
        );
        assert!(errors.contains_key("extra.maSon"));
    }

    #[test]
    fn a_date_must_be_a_whole_iso_day() {
        assert!(is_iso_date("2026-02-28"));
        assert!(is_iso_date("2024-02-29"));
        // chrono would take the short forms; .NET's TryParseExact does not.
        assert!(!is_iso_date("2026-2-8"));
        assert!(!is_iso_date("2026-02-8"));
        assert!(!is_iso_date("26-02-08"));
        // And the calendar still applies.
        assert!(!is_iso_date("2026-02-30"));
        assert!(!is_iso_date("2026-13-01"));
    }

    #[test]
    fn an_empty_extra_object_stores_null_like_the_reference() {
        assert_eq!(extra_value(None), None);
        assert_eq!(extra_value(Some(&serde_json::Map::new())), None);
        let extra: serde_json::Map<String, Value> =
            serde_json::from_str(r#"{"maSon":"ABC"}"#).unwrap();
        assert_eq!(extra_value(Some(&extra)), Some(json!({"maSon":"ABC"})));
    }

    #[test]
    fn a_duplicate_heat_is_always_reported_on_the_heat_field() {
        assert_eq!(heat_field_of("idx_material_item_heat"), "heatNo");
        // Even an index the map does not know names the heat — the table has
        // exactly one unique key, and a misnamed one is still that one.
        assert_eq!(heat_field_of("idx_material_item_something_new"), "heatNo");
    }

    #[test]
    fn a_qty_reaches_the_wire_as_a_number() {
        assert_eq!(decimal_to_json(Decimal::new(125, 1)), json!(12.5));
        assert_eq!(decimal_to_json(Decimal::new(7, 0)), json!(7));
    }
}
