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
#[allow(clippy::too_many_arguments)]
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
        documents.org_id,
        documents.project_id,
        None,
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

/// A row document from PostgreSQL is an audit snapshot, not a wire DTO; its
/// NUMERIC values can exceed JSON's exact-integer range and are kept verbatim.
fn audit_document_from_row(row: &crate::db::PgRow, column: &str) -> ApiResult<Value> {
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
    if let DbError::Database(database_error) = error {
        if database_error.is_unique_violation() {
            return Some(database_error.constraint().unwrap_or("unnamed constraint"));
        }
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

fn map_welder(row: crate::db::PgRow) -> WelderRow {
    WelderRow {
        id: row.get("id"),
        org_id: row.get("org_id"),
        name: row.get("name"),
        dob: row.get("dob"),
        id_number: row.get("id_number"),
        phone: row.get("phone"),
        photo_rel: row.get("photo_rel"),
        notes: row.get("notes"),
        status: row.get("status"),
        created_at: row.get("created_at"),
        created_by: row.get("created_by"),
        updated_at: row.get("updated_at"),
        updated_by: row.get("updated_by"),
        version: row.get("version"),
    }
}

/// One live welder of the CALLER's organisation, or none. A deleted row is
/// none, and a row of another org is also none — both are 404s on the wire.
pub async fn find_welder(pool: &PgPool, id: i64, org_id: i64) -> ApiResult<Option<WelderRow>> {
    Ok(crate::db::query(&format!(
        "SELECT {WELDER_COLUMNS} FROM welder
         WHERE id = $1 AND org_id = $2 AND deleted_at IS NULL"
    ))
    .bind(id)
    .bind(org_id)
    .fetch_optional(pool)
    .await?
    .map(map_welder))
}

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

pub fn to_welder_dto(row: &WelderRow) -> WelderDto {
    WelderDto {
        id: row.id,
        name: row.name.clone(),
        dob: row.dob,
        id_number: row.id_number.clone(),
        phone: row.phone.clone(),
        photo_rel: row.photo_rel.clone(),
        notes: row.notes.clone(),
        status: row.status.clone(),
        created_at: crate::routes::dotnet_utc_json(row.created_at),
        created_by: row.created_by,
        updated_at: crate::routes::dotnet_utc_json(row.updated_at),
        updated_by: row.updated_by,
        version: row.version,
    }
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

/// The validation .NET runs before a welder row is written — the port of the
/// field checks of `PeopleService.CreateWelder`/`UpdateWelder`. Returns the
/// field errors and the ADVISORY warnings the CCCD rule produced.
fn welder_validation(
    name: Option<&str>,
    dob: Option<chrono::NaiveDate>,
    id_number: Option<&str>,
    status: Option<&str>,
) -> (BTreeMap<String, String>, Vec<String>) {
    let mut errors = BTreeMap::new();
    let mut warnings = Vec::new();

    let name = name.unwrap_or_default().trim();
    if name.is_empty() {
        errors.insert("name".into(), "Name is required.".into());
    }

    if let Some(day) = dob {
        if day > wms_core::registers::today_local() {
            // A welder born in the future is a typo, and a typo in a date of
            // birth quietly corrupts the personnel report.
            errors.insert(
                "dob".into(),
                "The date of birth cannot be in the future.".into(),
            );
        }
    }

    if !wms_core::registers::is_known_welder_status(status) {
        errors.insert(
            "status".into(),
            "Status must be Active, Inactive or Blacklist.".into(),
        );
    }

    // The ID number is ADVISORY: only a number that LOOKS like a 12-digit CCCD
    // and then disagrees with itself is worth a warning; a passport or an
    // old CMND is another kind of document, and warning about it would teach
    // people to ignore the warnings.
    let dob_text = dob.map(|day| day.format("%Y-%m-%d").to_string());
    let check = wms_core::registers::cccd_inspect(id_number, dob_text.as_deref());
    for conflict in &check.conflicts {
        warnings.push(format!("ID number: {conflict}"));
    }

    (errors, warnings)
}

fn welder_unique_error(_constraint: &str) -> ApiError {
    // The identity number is the roster's only unique key; both index names
    // migration 0021 may leave behind map to the same client field.
    let field = "idNumber";
    let message = "This identity number already exists in the roster.".to_string();
    unique_violation(field, message)
}

/// Add a welder. The name is canonicalised before it is stored, so
/// "Nguyễn Văn A" and "nguyễn văn a" are one person and not two.
pub async fn create_welder(
    pool: &PgPool,
    request: &CreateWelderRequest,
    user: &CurrentUser,
) -> ApiResult<(String, WelderDto, Vec<String>)> {
    ensure_manage_people(user)?;

    let status = Some(
        request
            .status
            .as_deref()
            .unwrap_or(wms_core::registers::WELDER_STATUS_DEFAULT)
            .trim(),
    );
    let (errors, warnings) = welder_validation(
        request.name.as_deref(),
        request.dob,
        clean(&request.id_number),
        status,
    );
    if !errors.is_empty() {
        return Err(ApiError::validation(errors));
    }

    let name =
        wms_core::registers::normalize_welder_name(request.name.as_deref().unwrap_or_default());

    let mut tx = pool.begin().await?;
    let row = crate::db::query(
        "INSERT INTO welder (org_id, name, dob, id_number, phone, notes, status, created_by, updated_by)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $8)
         RETURNING id, to_jsonb(welder)::text AS doc",
    )
    .bind(user.org_id)
    .bind(&name)
    .bind(request.dob)
    .bind(clean(&request.id_number))
    .bind(clean(&request.phone))
    .bind(clean(&request.notes))
    // Validation passed, so the status the rule saw is a known one.
    .bind(status)
    .bind(user.id)
    .fetch_one(&mut *tx)
    .await
    .map_err(|error| {
        if let Some(constraint) = constraint_of(&error) {
            if constraint == "uq_welder_org_id_number" || constraint == "idx_welder_idnumber" {
                return welder_unique_error(constraint);
            }
        }
        ApiError::from(error)
    })?;
    let id: i64 = row.get("id");
    let doc = audit_document_from_row(&row, "doc")?;
    record_audit(
        &mut tx,
        user.org_id,
        "welder",
        "create",
        None,
        Some(&doc),
        user.id,
    )
    .await?;
    tx.commit().await?;

    let created = find_welder(pool, id, user.org_id)
        .await?
        .ok_or_else(|| ApiError::new_internal("The welder vanished right after it was written."))?;
    Ok((new_operation_id(), to_welder_dto(&created), warnings))
}

/// Change a welder. `Ok` carries the row after the write; a stale version is
/// the 409 with the server's current row in FULL.
pub async fn update_welder(
    pool: &PgPool,
    id: i64,
    request: &UpdateWelderRequest,
    user: &CurrentUser,
) -> ApiResult<(String, WelderDto, Vec<String>)> {
    ensure_manage_people(user)?;
    let current = find_welder(pool, id, user.org_id)
        .await?
        .ok_or_else(|| ApiError::not_found("No such welder."))?;

    // Absent fields stay as they are; present ones are cleaned before the row
    // takes them. The rule reads the MERGED row — an update may not be able to
    // write a state the create path would refuse.
    let name = merged(request.name.as_deref(), Some(&current.name));
    let status = merged(request.status.as_deref(), Some(&current.status));
    let dob = request.dob.or(current.dob);
    let (errors, warnings) = welder_validation(
        name.as_deref(),
        dob,
        Some(
            request
                .id_number
                .as_deref()
                .map(str::trim)
                .unwrap_or(current.id_number.as_deref().unwrap_or_default()),
        ),
        status.as_deref(),
    );
    if !errors.is_empty() {
        return Err(ApiError::validation(errors));
    }

    let name = wms_core::registers::normalize_welder_name(&name.unwrap_or_default());
    let id_number = merged(request.id_number.as_deref(), current.id_number.as_deref());
    let phone = merged(request.phone.as_deref(), current.phone.as_deref());
    let notes = merged(request.notes.as_deref(), current.notes.as_deref());
    let status = status.unwrap_or_default();

    let mut tx = pool.begin().await?;
    let row = crate::db::query(
        "WITH snapshot AS MATERIALIZED (
             SELECT to_jsonb(t)::text AS doc FROM welder t WHERE t.id = $1 AND t.org_id = $2
         )
         UPDATE welder AS t
         SET name = $3, dob = $4, id_number = $5, phone = $6, notes = $7, status = $8,
             updated_at = now(), updated_by = $9,
             version = version + 1
         FROM snapshot
         WHERE id = $1 AND org_id = $2 AND version = $10
         RETURNING snapshot.doc AS before_doc, to_jsonb(t)::text AS after_doc",
    )
    .bind(id)
    .bind(user.org_id)
    .bind(&name)
    .bind(dob)
    .bind(&id_number)
    .bind(&phone)
    .bind(&notes)
    .bind(&status)
    .bind(user.id)
    .bind(request.version)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|error| {
        if let Some(constraint) = constraint_of(&error) {
            if constraint == "uq_welder_org_id_number" || constraint == "idx_welder_idnumber" {
                return welder_unique_error(constraint);
            }
        }
        ApiError::from(error)
    })?;

    let Some(row) = row else {
        // A stale version changed nothing — no audit row for a refused write.
        tx.rollback().await.ok();
        return Err(
            welder_version_conflict(pool, id, request.version, user.org_id, &current).await?,
        );
    };
    let before_doc = audit_document_from_row(&row, "before_doc")?;
    let after_doc = audit_document_from_row(&row, "after_doc")?;
    record_audit(
        &mut tx,
        user.org_id,
        "welder",
        "update",
        Some(&before_doc),
        Some(&after_doc),
        user.id,
    )
    .await?;
    tx.commit().await?;

    let after = find_welder(pool, id, user.org_id)
        .await?
        .ok_or_else(|| ApiError::new_internal("The welder vanished right after it was written."))?;
    Ok((new_operation_id(), to_welder_dto(&after), warnings))
}

/// Take a welder out of the roster without erasing them. A welder who has
/// welds cannot be deleted — the welds are the record of what was built and
/// by whom; Inactive or Blacklist says the same thing without losing history.
pub async fn delete_welder(
    pool: &PgPool,
    id: i64,
    version: i32,
    user: &CurrentUser,
) -> ApiResult<()> {
    ensure_manage_people(user)?;
    let current = find_welder(pool, id, user.org_id)
        .await?
        .ok_or_else(|| ApiError::not_found("No such welder."))?;

    // weld_event does NOT carry a welder: a weld belongs to an assignment, and
    // the assignment names the welder. A weld is an EVENT — appended and never
    // deleted, so there is no soft-delete filter here.
    let welds: i64 = crate::db::query_scalar(
        "SELECT COUNT(*) FROM weld_event we JOIN assignment a ON a.id = we.assignment_id
         WHERE a.welder_id = $1",
    )
    .bind(id)
    .fetch_one(pool)
    .await?;
    if welds > 0 {
        return Err(ApiError::rejected_by_rule(format!(
            "This welder has {welds} weld record(s) and cannot be deleted. \
             Set the status to Inactive or Blacklist instead."
        )));
    }

    let mut tx = pool.begin().await?;
    let row = crate::db::query(
        "WITH snapshot AS MATERIALIZED (
             SELECT to_jsonb(t)::text AS doc FROM welder t WHERE t.id = $1 AND t.org_id = $2
         )
         UPDATE welder AS t
         SET deleted_at = now(), deleted_by = $3, updated_at = now(), updated_by = $3,
             version = version + 1
         FROM snapshot
         WHERE id = $1 AND org_id = $2 AND version = $4
         RETURNING snapshot.doc AS before_doc, to_jsonb(t)::text AS after_doc",
    )
    .bind(id)
    .bind(user.org_id)
    .bind(user.id)
    .bind(version)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(row) = row else {
        tx.rollback().await.ok();
        return Err(welder_version_conflict(pool, id, version, user.org_id, &current).await?);
    };
    let before_doc = audit_document_from_row(&row, "before_doc")?;
    let after_doc = audit_document_from_row(&row, "after_doc")?;
    record_audit(
        &mut tx,
        user.org_id,
        "welder",
        "delete",
        Some(&before_doc),
        Some(&after_doc),
        user.id,
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

/// The 409 the client can act on, in the shape `ConflictFactory.Create`
/// builds: the server's current row in FULL and the name of whoever moved it.
async fn welder_version_conflict(
    pool: &PgPool,
    id: i64,
    expected_version: i32,
    org_id: i64,
    current: &WelderRow,
) -> ApiResult<ApiError> {
    // A re-read first: the row that beat the caller may have moved further on.
    let fresh = find_welder(pool, id, org_id)
        .await?
        .unwrap_or_else(|| current.clone());
    let changed_by = changed_by_ref(pool, fresh.updated_by).await?;
    let who = changed_by
        .as_ref()
        .map(|user| user.display_name.as_str())
        .unwrap_or("somebody else");
    Ok(ApiError::conflict(
        format!("This welder was changed by {who} while you were editing it."),
        ConflictBody {
            resource: "welder".into(),
            id,
            expected_version,
            current_version: fresh.version,
            changed_by,
            changed_at: Some(fresh.updated_at),
            changed_fields: Vec::new(),
            current: Some(serde_json::to_value(to_welder_dto(&fresh)).expect("a DTO serializes")),
        },
    ))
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

fn map_certificate(row: crate::db::PgRow) -> CertificateRow {
    CertificateRow {
        id: row.get("id"),
        org_id: row.get("org_id"),
        welder_id: row.get("welder_id"),
        discipline: row.get("discipline"),
        process: row.get("process"),
        position: row.get("position"),
        code: row.get("code"),
        base_metal: row.get("base_metal"),
        od_range: row.get("od_range"),
        thickness_range: row.get("thickness_range"),
        backing: row.get("backing"),
        consumable_range: row.get("consumable_range"),
        date_of_test: row.get("date_of_test"),
        valid_until: row.get("valid_until"),
        expiry_date: row.get("expiry_date"),
        issuer_cert_no: row.get("issuer_cert_no"),
        wqt_ref: row.get("wqt_ref"),
        issued_in_project: row.get("issued_in_project"),
        origin: row.get("origin"),
        qualified_position: row.get("qualified_position"),
        note: row.get("note"),
        superseded_by: row.get("superseded_by"),
        created_at: row.get("created_at"),
        created_by: row.get("created_by"),
        updated_at: row.get("updated_at"),
        updated_by: row.get("updated_by"),
        version: row.get("version"),
    }
}

pub async fn find_certificate(
    pool: &PgPool,
    id: i64,
    org_id: i64,
) -> ApiResult<Option<CertificateRow>> {
    Ok(crate::db::query(&format!(
        "SELECT {CERT_COLUMNS} FROM certificate
         WHERE id = $1 AND org_id = $2 AND deleted_at IS NULL"
    ))
    .bind(id)
    .bind(org_id)
    .fetch_optional(pool)
    .await?
    .map(map_certificate))
}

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

pub fn to_certificate_dto(row: &CertificateRow) -> CertificateDto {
    let status = wms_core::registers::cert_computed_status(
        row.valid_until,
        row.superseded_by,
        wms_core::registers::today_local(),
    );
    CertificateDto {
        id: row.id,
        welder_id: row.welder_id,
        discipline: row.discipline.clone(),
        process: row.process.clone(),
        position: row.position.clone(),
        code: row.code.clone(),
        base_metal: row.base_metal.clone(),
        od_range: row.od_range.clone(),
        thickness_range: row.thickness_range.clone(),
        backing: row.backing.clone(),
        consumable_range: row.consumable_range.clone(),
        date_of_test: row.date_of_test,
        valid_until: row.valid_until,
        expiry_date: row.expiry_date,
        issuer_cert_no: row.issuer_cert_no.clone(),
        wqt_ref: row.wqt_ref.clone(),
        issued_in_project: row.issued_in_project.clone(),
        origin: row.origin.clone(),
        qualified_position: row.qualified_position.clone(),
        note: row.note.clone(),
        superseded_by: row.superseded_by,
        status: status.to_string(),
        created_at: crate::routes::dotnet_utc_json(row.created_at),
        created_by: row.created_by,
        updated_at: crate::routes::dotnet_utc_json(row.updated_at),
        updated_by: row.updated_by,
        version: row.version,
    }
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

/// The .NET contract binds `DateOnly DateOfTest` non-nullable; a client that
/// sends `0001-01-01` binds the struct default and the rule refuses it — the
/// same day shape this port refuses.
fn date_is_default(date: chrono::NaiveDate) -> bool {
    date == chrono::NaiveDate::from_ymd_opt(1, 1, 1).expect("year 1 is a date")
}

/// When the certificate expires, and whether the value the client sent is the
/// one the policy allows — the port of `PeopleService.ResolveValidUntil`. Two
/// rules, and they are NOT the same rule: Valid Until is the policy date for
/// a qualification EARNED here (date of test + 180, exactly), while the
/// printed expiry date is the issuing body's own suggestion.
#[allow(clippy::type_complexity)]
fn resolve_valid_until(
    request: &CreateCertificateRequest,
    date_of_test: chrono::NaiveDate,
    origin: &str,
) -> (
    Option<chrono::NaiveDate>,
    Vec<String>,
    BTreeMap<String, String>,
) {
    use wms_core::registers::{CERT_VALIDITY_DAYS, ORIGIN_PRE_QUALIFIED, cert_policy_valid_until};

    let mut errors = BTreeMap::new();
    let mut warnings = Vec::new();
    let earned_here = origin != ORIGIN_PRE_QUALIFIED;

    if date_is_default(date_of_test) {
        errors.insert(
            "dateOfTest".into(),
            "Date of test must be a valid date in YYYY-MM-DD format.".into(),
        );
        return (None, warnings, errors);
    }

    let expected = cert_policy_valid_until(date_of_test);
    let Some(given) = request.valid_until else {
        if !earned_here {
            // There is no default for a certificate earned elsewhere: the
            // 180-day policy is this system's rule, and it does not reach
            // somebody else's qualification.
            errors.insert(
                "validUntil".into(),
                "Valid until must be a valid date in YYYY-MM-DD format.".into(),
            );
            return (None, warnings, errors);
        }
        warnings.push(format!(
            "Valid Until was set to the policy value: date of test + {CERT_VALIDITY_DAYS} days ({}).",
            expected.format("%Y-%m-%d")
        ));
        return (Some(expected), warnings, errors);
    };

    // Checked BEFORE the policy: a date before the test is wrong whichever way
    // you look at it.
    if given < date_of_test {
        errors.insert(
            "validUntil".into(),
            "Valid until must be on or after the date of test.".into(),
        );
        return (None, warnings, errors);
    }
    if earned_here && given != expected {
        errors.insert(
            "validUntil".into(),
            format!(
                "Valid until must be {CERT_VALIDITY_DAYS} days after the date of test ({}).",
                expected.format("%Y-%m-%d")
            ),
        );
        return (None, warnings, errors);
    }
    (Some(given), warnings, errors)
}

/// The date printed on the certificate, when nobody said — the port of
/// `PeopleService.ResolveExpiryDate`. The issuing body's own validity is a
/// SUGGESTION, and it only ever applies to a new number.
fn resolve_expiry_date(
    request: &CreateCertificateRequest,
    date_of_test: chrono::NaiveDate,
    warnings: &mut Vec<String>,
) -> Option<chrono::NaiveDate> {
    if let Some(given) = request.expiry_date {
        return Some(given);
    }
    let (body, years) =
        wms_core::registers::cert_issuer_validity_years(request.issuer_cert_no.as_deref())?;
    warnings.push(format!(
        "The printed expiry date was suggested from the issuing body's own validity ({body}, {years} year(s))."
    ));
    Some(wms_core::registers::cert_add_years(date_of_test, years))
}

fn certificate_unique_error(_constraint: &str, issuer_cert_no: Option<&str>) -> ApiError {
    let field = "issuerCertNo";
    let message = format!(
        "Certificate number '{}' already exists — numbers are unique.",
        issuer_cert_no.unwrap_or_default()
    );
    unique_violation(field, message)
}

fn cert_write_error(error: DbError, issuer_cert_no: Option<&str>) -> ApiError {
    if let Some(constraint) = constraint_of(&error) {
        if constraint == "uq_certificate_org_issuer" || constraint == "idx_cert_issuer" {
            return certificate_unique_error(constraint, issuer_cert_no);
        }
    }
    ApiError::from(error)
}

/// Add a qualification to a welder. The origin decides WHICH rules apply, so
/// it is settled before anything else is checked.
pub async fn create_certificate(
    pool: &PgPool,
    welder_id: i64,
    request: &CreateCertificateRequest,
    user: &CurrentUser,
) -> ApiResult<(String, CertificateDto, Vec<String>)> {
    ensure_manage_people(user)?;

    // The holder must exist in the caller's organisation. .NET answers this
    // through the SAME 400 validation envelope as a bad field, not a 404.
    let holder = find_welder(pool, welder_id, user.org_id).await?;
    let mut errors = BTreeMap::new();
    if holder.is_none() {
        errors.insert(
            "welder".into(),
            "The certificate holder does not exist in the roster.".into(),
        );
        return Err(ApiError::validation(errors));
    }

    let mut warnings = Vec::new();
    let discipline = request.discipline.as_deref().unwrap_or_default().trim();
    let process = request.process.as_deref().unwrap_or_default().trim();
    let position = request.position.as_deref().unwrap_or_default().trim();
    let code = request.code.as_deref().unwrap_or_default().trim();
    if discipline.is_empty() {
        errors.insert("discipline".into(), "Discipline is required.".into());
    }
    if process.is_empty() {
        errors.insert("process".into(), "Process is required.".into());
    }
    if position.is_empty() {
        errors.insert("position".into(), "Position is required.".into());
    }
    if code.is_empty() {
        errors.insert("code".into(), "Code is required.".into());
    }

    let origin = wms_core::registers::origin_canonical(request.origin.as_deref())
        .unwrap_or(wms_core::registers::ORIGIN_DEFAULT);

    // The contract's dateOfTest is required; a missing member never reaches
    // this rule (the deserializer refuses first), and the default-day check
    // keeps the port honest about the one value .NET binds as a default.
    let Some(date_of_test) = request.date_of_test else {
        errors.insert(
            "dateOfTest".into(),
            "Date of test must be a valid date in YYYY-MM-DD format.".into(),
        );
        return Err(ApiError::validation(errors));
    };
    let (valid_until, mut policy_warnings, policy_errors) =
        resolve_valid_until(request, date_of_test, origin);
    warnings.append(&mut policy_warnings);
    for (key, message) in policy_errors {
        errors.insert(key, message);
    }

    if errors.is_empty() {
        if let Some(until) = valid_until {
            if !date_is_default(date_of_test) && until < date_of_test {
                errors.insert(
                    "validUntil".into(),
                    "Valid until must be on or after the date of test.".into(),
                );
            }
        }
    }
    if !errors.is_empty() {
        return Err(ApiError::validation(errors));
    }
    let valid_until = valid_until.expect("no error leaves the policy date resolved");

    let expiry_date = resolve_expiry_date(request, date_of_test, &mut warnings);

    let mut tx = pool.begin().await?;
    let row = crate::db::query(
        "INSERT INTO certificate (
             org_id, welder_id, discipline, process, \"position\", code, base_metal, od_range,
             thickness_range, backing, consumable_range, date_of_test, valid_until, expiry_date,
             issuer_cert_no, wqt_ref, issued_in_project, origin, qualified_position, note,
             created_by, updated_by)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19, $20, $21, $21)
         RETURNING id, to_jsonb(certificate)::text AS doc",
    )
    .bind(user.org_id)
    .bind(welder_id)
    .bind(discipline)
    .bind(process)
    .bind(position)
    .bind(code)
    .bind(clean(&request.base_metal))
    .bind(clean(&request.od_range))
    .bind(clean(&request.thickness_range))
    .bind(clean(&request.backing))
    .bind(clean(&request.consumable_range))
    .bind(date_of_test)
    .bind(valid_until)
    .bind(expiry_date)
    .bind(clean(&request.issuer_cert_no))
    .bind(clean(&request.wqt_ref))
    .bind(clean(&request.issued_in_project))
    .bind(origin)
    .bind(clean(&request.qualified_position))
    .bind(clean(&request.note))
    .bind(user.id)
    .fetch_one(&mut *tx)
    .await
    // The message echoes the RAW request value, the way the .NET
             // PeopleService writes {request.IssuerCertNo} — the caller's own
             // bytes, not a normalised copy.
             .map_err(|error| cert_write_error(error, request.issuer_cert_no.as_deref()))?;
    let id: i64 = row.get("id");
    let doc = audit_document_from_row(&row, "doc")?;
    record_audit(
        &mut tx,
        user.org_id,
        "certificate",
        "create",
        None,
        Some(&doc),
        user.id,
    )
    .await?;
    tx.commit().await?;

    let created = find_certificate(pool, id, user.org_id)
        .await?
        .ok_or_else(|| {
            ApiError::new_internal("The certificate vanished right after it was written.")
        })?;
    Ok((new_operation_id(), to_certificate_dto(&created), warnings))
}

/// Change a qualification. The 180-day policy applies to an EDIT as well as a
/// create: a certificate cannot be edited into a state the policy forbids.
pub async fn update_certificate(
    pool: &PgPool,
    id: i64,
    request: &UpdateCertificateRequest,
    user: &CurrentUser,
) -> ApiResult<(String, CertificateDto, Vec<String>)> {
    ensure_manage_people(user)?;
    let current = find_certificate(pool, id, user.org_id)
        .await?
        .ok_or_else(|| ApiError::not_found("No such certificate."))?;

    let mut errors = BTreeMap::new();
    let discipline = merged(request.discipline.as_deref(), Some(&current.discipline));
    let process = merged(request.process.as_deref(), Some(&current.process));
    let position = merged(request.position.as_deref(), Some(&current.position));
    let code = merged(request.code.as_deref(), Some(&current.code));
    if discipline.as_deref().unwrap_or_default().trim().is_empty() {
        errors.insert("discipline".into(), "Discipline is required.".into());
    }
    if process.as_deref().unwrap_or_default().trim().is_empty() {
        errors.insert("process".into(), "Process is required.".into());
    }
    if position.as_deref().unwrap_or_default().trim().is_empty() {
        errors.insert("position".into(), "Position is required.".into());
    }
    if code.as_deref().unwrap_or_default().trim().is_empty() {
        errors.insert("code".into(), "Code is required.".into());
    }

    let origin = match request.origin.as_deref() {
        None => current.origin.clone(),
        Some(text) => wms_core::registers::origin_canonical(Some(text))
            .unwrap_or(wms_core::registers::ORIGIN_DEFAULT)
            .to_string(),
    };

    let date_of_test = request.date_of_test.unwrap_or(current.date_of_test);
    let valid_until = request.valid_until.unwrap_or(current.valid_until);

    // The rule lives in wms_core so the create path and any later import
    // enforce exactly the same thing, including the date-before-test case.
    if let Some(problem) =
        wms_core::registers::cert_valid_until_problem(date_of_test, valid_until, Some(&origin))
    {
        errors.insert("validUntil".into(), problem);
    }
    if !errors.is_empty() {
        return Err(ApiError::validation(errors));
    }

    let base_metal = merged(request.base_metal.as_deref(), current.base_metal.as_deref());
    let od_range = merged(request.od_range.as_deref(), current.od_range.as_deref());
    let thickness_range = merged(
        request.thickness_range.as_deref(),
        current.thickness_range.as_deref(),
    );
    let backing = merged(request.backing.as_deref(), current.backing.as_deref());
    let consumable_range = merged(
        request.consumable_range.as_deref(),
        current.consumable_range.as_deref(),
    );
    let expiry_date = request.expiry_date.or(current.expiry_date);
    let issuer_cert_no = merged(
        request.issuer_cert_no.as_deref(),
        current.issuer_cert_no.as_deref(),
    );
    let wqt_ref = merged(request.wqt_ref.as_deref(), current.wqt_ref.as_deref());
    let issued_in_project = merged(
        request.issued_in_project.as_deref(),
        current.issued_in_project.as_deref(),
    );
    let qualified_position = merged(
        request.qualified_position.as_deref(),
        current.qualified_position.as_deref(),
    );
    let note = merged(request.note.as_deref(), current.note.as_deref());

    let mut tx = pool.begin().await?;
    let row = crate::db::query(
        "WITH snapshot AS MATERIALIZED (
             SELECT to_jsonb(t)::text AS doc FROM certificate t WHERE t.id = $1 AND t.org_id = $2
         )
         UPDATE certificate AS t
         SET discipline = $3, process = $4, \"position\" = $5, code = $6,
             base_metal = $7, od_range = $8, thickness_range = $9, backing = $10,
             consumable_range = $11, date_of_test = $12, valid_until = $13, expiry_date = $14,
             issuer_cert_no = $15, wqt_ref = $16, issued_in_project = $17, origin = $18,
             qualified_position = $19, note = $20,
             updated_at = now(), updated_by = $21,
             version = version + 1
         FROM snapshot
         WHERE id = $1 AND org_id = $2 AND version = $22
         RETURNING snapshot.doc AS before_doc, to_jsonb(t)::text AS after_doc",
    )
    .bind(id)
    .bind(user.org_id)
    .bind(discipline.as_deref().map(str::trim))
    .bind(process.as_deref().map(str::trim))
    .bind(position.as_deref().map(str::trim))
    .bind(code.as_deref().map(str::trim))
    .bind(&base_metal)
    .bind(&od_range)
    .bind(&thickness_range)
    .bind(&backing)
    .bind(&consumable_range)
    .bind(date_of_test)
    .bind(valid_until)
    .bind(expiry_date)
    .bind(&issuer_cert_no)
    .bind(&wqt_ref)
    .bind(&issued_in_project)
    .bind(&origin)
    .bind(&qualified_position)
    .bind(&note)
    .bind(user.id)
    .bind(request.version)
    .fetch_optional(&mut *tx)
    .await
    // The message echoes the RAW request value, the way the .NET
    // PeopleService writes {request.IssuerCertNo} — the caller's own
    // bytes, not a normalised copy.
    .map_err(|error| cert_write_error(error, request.issuer_cert_no.as_deref()))?;

    let Some(row) = row else {
        tx.rollback().await.ok();
        return Err(
            certificate_version_conflict(pool, id, request.version, user.org_id, &current).await?,
        );
    };
    let before_doc = audit_document_from_row(&row, "before_doc")?;
    let after_doc = audit_document_from_row(&row, "after_doc")?;
    record_audit(
        &mut tx,
        user.org_id,
        "certificate",
        "update",
        Some(&before_doc),
        Some(&after_doc),
        user.id,
    )
    .await?;
    tx.commit().await?;

    let after = find_certificate(pool, id, user.org_id)
        .await?
        .ok_or_else(|| {
            ApiError::new_internal("The certificate vanished right after it was written.")
        })?;
    Ok((new_operation_id(), to_certificate_dto(&after), Vec::new()))
}

/// Take a certificate out of circulation without erasing it. A certificate
/// registered in a project is part of that project's record.
pub async fn delete_certificate(
    pool: &PgPool,
    id: i64,
    version: i32,
    user: &CurrentUser,
) -> ApiResult<()> {
    ensure_manage_people(user)?;
    let current = find_certificate(pool, id, user.org_id)
        .await?
        .ok_or_else(|| ApiError::not_found("No such certificate."))?;

    let entries: i64 = crate::db::query_scalar(
        "SELECT COUNT(*) FROM register_entry WHERE cert_id = $1 AND deleted_at IS NULL",
    )
    .bind(id)
    .fetch_one(pool)
    .await?;
    if entries > 0 {
        return Err(ApiError::rejected_by_rule(format!(
            "This certificate is registered in {entries} project register entry/entries \
             and cannot be deleted. Remove it from the register first."
        )));
    }

    let mut tx = pool.begin().await?;
    let row = crate::db::query(
        "WITH snapshot AS MATERIALIZED (
             SELECT to_jsonb(t)::text AS doc FROM certificate t WHERE t.id = $1 AND t.org_id = $2
         )
         UPDATE certificate AS t
         SET deleted_at = now(), deleted_by = $3, updated_at = now(), updated_by = $3,
             version = version + 1
         FROM snapshot
         WHERE id = $1 AND org_id = $2 AND version = $4
         RETURNING snapshot.doc AS before_doc, to_jsonb(t)::text AS after_doc",
    )
    .bind(id)
    .bind(user.org_id)
    .bind(user.id)
    .bind(version)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(row) = row else {
        tx.rollback().await.ok();
        return Err(certificate_version_conflict(pool, id, version, user.org_id, &current).await?);
    };
    let before_doc = audit_document_from_row(&row, "before_doc")?;
    let after_doc = audit_document_from_row(&row, "after_doc")?;
    record_audit(
        &mut tx,
        user.org_id,
        "certificate",
        "delete",
        Some(&before_doc),
        Some(&after_doc),
        user.id,
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

async fn certificate_version_conflict(
    pool: &PgPool,
    id: i64,
    expected_version: i32,
    org_id: i64,
    current: &CertificateRow,
) -> ApiResult<ApiError> {
    let fresh = find_certificate(pool, id, org_id)
        .await?
        .unwrap_or_else(|| current.clone());
    let changed_by = changed_by_ref(pool, fresh.updated_by).await?;
    let who = changed_by
        .as_ref()
        .map(|user| user.display_name.as_str())
        .unwrap_or("somebody else");
    Ok(ApiError::conflict(
        format!("This certificate was changed by {who} while you were editing it."),
        ConflictBody {
            resource: "certificate".into(),
            id,
            expected_version,
            current_version: fresh.version,
            changed_by,
            changed_at: Some(fresh.updated_at),
            changed_fields: Vec::new(),
            current: Some(
                serde_json::to_value(to_certificate_dto(&fresh)).expect("a DTO serializes"),
            ),
        },
    ))
}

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

fn map_drawing(row: crate::db::PgRow) -> DrawingRow {
    DrawingRow {
        id: row.get("id"),
        project_id: row.get("project_id"),
        number: row.get("number"),
        revision: row.get("revision"),
        title: row.get("title"),
        discipline: row.get("discipline"),
        status: row.get("status"),
        issue_date: row.get("issue_date"),
        received_date: row.get("received_date"),
        supersedes_id: row.get("supersedes_id"),
        file_rel: row.get("file_rel"),
        file_blob_sha256: row.get("file_blob_sha256"),
        file_bytes: row.get("file_bytes"),
        notes: row.get("notes"),
        extra_json: row.get("extra_json"),
        updated_at: row.get("updated_at"),
        updated_by: row.get("updated_by"),
        version: row.get("version"),
    }
}

/// One drawing row, WITHOUT an org filter — the read .NET's `FindById` makes,
/// which is why the id-addressed writes resolve the project (and its org)
/// before the fence.
pub async fn find_drawing(pool: &PgPool, id: i64) -> ApiResult<Option<DrawingRow>> {
    Ok(crate::db::query(&format!(
        "SELECT {DRAWING_COLUMNS} FROM drawing
         WHERE id = $1 AND deleted_at IS NULL"
    ))
    .bind(id)
    .fetch_optional(pool)
    .await?
    .map(map_drawing))
}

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

pub fn to_drawing_dto(row: &DrawingRow) -> DrawingDto {
    DrawingDto {
        id: row.id,
        number: row.number.clone(),
        revision: row.revision.clone(),
        title: row.title.clone(),
        discipline: row.discipline.clone(),
        status: row.status.clone(),
        issue_date: row.issue_date,
        received_date: row.received_date,
        supersedes_id: row.supersedes_id,
        file_rel: row.file_rel.clone(),
        file_blob_sha256: row.file_blob_sha256.clone(),
        file_bytes: row.file_bytes,
        notes: row.notes.clone(),
        extra: row.extra_json.clone(),
        version: row.version,
    }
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

/// A revision may only supersede a revision of the SAME project — a chain that
/// crosses a register is a chain nobody can walk — and may not close a cycle
/// in it. The walk is bounded at 32 hops: a cycle hits the bound long before a
/// real chain would.
async fn supersedes_errors(
    pool: &PgPool,
    project_id: i64,
    target_id: i64,
    self_id: i64,
) -> ApiResult<BTreeMap<String, String>> {
    let mut errors = BTreeMap::new();
    let Some(target) = find_drawing(pool, target_id).await? else {
        errors.insert(
            "supersedesId".into(),
            "The drawing superseded must be on the same project.".into(),
        );
        return Ok(errors);
    };
    if target.project_id != project_id {
        errors.insert(
            "supersedesId".into(),
            "The drawing superseded must be on the same project.".into(),
        );
        return Ok(errors);
    }

    // One recursive read, not one point lookup per hop: a ten-revision chain
    // used to pay eleven round trips before the write transaction even opened.
    // The depth bound keeps a corrupt (cyclic) chain from looping forever; the
    // returned rows are then checked for a repeat, which is exactly the loop
    // the old walk detected.
    let chain = crate::db::query(
        "WITH RECURSIVE chain AS (
             SELECT d.id, d.supersedes_id, 1 AS depth
             FROM drawing d
             WHERE d.id = $2 AND d.deleted_at IS NULL
             UNION ALL
             SELECT d.id, d.supersedes_id, c.depth + 1
             FROM drawing d
             JOIN chain c ON d.id = c.supersedes_id
             WHERE d.deleted_at IS NULL AND c.depth < 64
         )
         SELECT id, supersedes_id, depth FROM chain ORDER BY depth",
    )
    .bind(self_id)
    .bind(target_id)
    .fetch_all(pool)
    .await?;
    let mut seen = std::collections::BTreeSet::new();
    seen.insert(self_id);
    for row in &chain {
        if !seen.insert(row.get::<i64, _>("id")) {
            errors.insert(
                "supersedesId".into(),
                "That supersedes chain would close into a loop.".into(),
            );
            return Ok(errors);
        }
    }
    // The bound was reached while the last row still named a parent: the chain
    // is longer than this register accepts (or is corrupt). Reject it rather
    // than silently accepting a loop that sits just past the bound.
    let truncated = chain.len() >= 64
        && chain
            .last()
            .is_some_and(|row| row.get::<Option<i64>, _>("supersedes_id").is_some());
    if truncated {
        errors.insert(
            "supersedesId".into(),
            "That supersedes chain is too long or closes into a loop.".into(),
        );
        return Ok(errors);
    }
    Ok(errors)
}

fn drawing_unique_error(constraint: &str) -> ApiError {
    let field = "number";
    let message = format!("A row with the same unique key already exists ({constraint}).");
    unique_violation(field, message)
}

fn drawing_write_error(error: DbError) -> ApiError {
    if let Some(constraint) = constraint_of(&error) {
        if constraint == "idx_drawing_number_rev" {
            return drawing_unique_error(constraint);
        }
    }
    ApiError::from(error)
}

/// Add a drawing to the register. A duplicated number+revision is 422.
pub async fn create_drawing(
    pool: &PgPool,
    code: &str,
    request: &CreateDrawingRequest,
    user: &CurrentUser,
) -> ApiResult<(String, DrawingDto)> {
    // The fence, in the .NET order: the project the URL names (org-scoped
    // 404), then membership (403), then the finer permission (403).
    let project = find_project_by_code(pool, code, user.org_id).await?;
    user.ensure_can_access(&project.code)?;
    ensure_register_permission(pool, user, &project.code, permissions::DRAWING_EDIT).await?;

    let status = request
        .status
        .as_deref()
        .unwrap_or(wms_core::registers::DRAWING_STATUS_CURRENT)
        .trim();

    let mut errors = wms_core::registers::drawing_validate(
        request.number.as_deref(),
        request.revision.as_deref(),
        request.title.as_deref(),
        request.discipline.as_deref(),
        Some(status),
        request.notes.as_deref(),
        request.supersedes_id,
        0,
    );
    for (key, message) in wms_core::registers::validate_extra(
        project.field_sets.as_ref(),
        "Drawing",
        request.extra.as_ref(),
    ) {
        errors.entry(key).or_insert(message);
    }
    if !errors.is_empty() {
        return Err(ApiError::validation(errors));
    }

    if let Some(target) = request.supersedes_id {
        let supersedes = supersedes_errors(pool, project.id, target, 0).await?;
        if !supersedes.is_empty() {
            return Err(ApiError::validation(supersedes));
        }
    }

    let number = request
        .number
        .as_deref()
        .unwrap_or_default()
        .trim()
        .to_string();
    let revision = request
        .revision
        .as_deref()
        .unwrap_or_default()
        .trim()
        .to_string();
    let status = status.to_string();
    let extra_json = extra_value(request.extra.as_ref());

    let mut tx = pool.begin().await?;
    let row = crate::db::query(
        "WITH inserted AS (
             INSERT INTO drawing (project_id, number, revision, title, discipline, status,
                                  issue_date, received_date, supersedes_id,
                                  file_rel, file_blob_sha256, file_bytes, notes, extra_json,
                                  created_by, updated_by)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $15)
             RETURNING to_jsonb(drawing)::text AS doc, drawing.id, drawing.project_id
         )
         SELECT i.id, i.doc, (SELECT org_id FROM project p WHERE p.id = i.project_id) AS org_id
         FROM inserted i",
    )
    .bind(project.id)
    .bind(&number)
    .bind(&revision)
    .bind(clean(&request.title))
    .bind(clean(&request.discipline))
    .bind(&status)
    .bind(request.issue_date)
    .bind(request.received_date)
    .bind(request.supersedes_id)
    .bind(clean(&request.file_rel))
    .bind(clean(&request.file_blob_sha256))
    .bind(request.file_bytes)
    .bind(clean(&request.notes))
    .bind(extra_json)
    .bind(user.id)
    .fetch_one(&mut *tx)
    .await
    .map_err(drawing_write_error)?;
    let id: i64 = row.get("id");
    let doc = audit_document_from_row(&row, "doc")?;
    let org_id: i64 = row.get("org_id");
    record_audit(
        &mut tx,
        org_id,
        "drawing",
        "create",
        None,
        Some(&doc),
        user.id,
    )
    .await?;
    tx.commit().await?;

    let created = find_drawing(pool, id).await?.ok_or_else(|| {
        ApiError::new_internal("The drawing vanished right after it was written.")
    })?;
    Ok((new_operation_id(), to_drawing_dto(&created)))
}

/// Change a drawing. A stale version is the 409; the supersedes chain is
/// re-checked only when the request CHANGES the target.
pub async fn update_drawing(
    pool: &PgPool,
    id: i64,
    request: &UpdateDrawingRequest,
    user: &CurrentUser,
) -> ApiResult<(String, DrawingDto)> {
    let current = find_drawing(pool, id)
        .await?
        .ok_or_else(|| ApiError::not_found("No such drawing."))?;
    let project = find_project_by_id(pool, current.project_id, user.org_id).await?;
    user.ensure_can_access(&project.code)?;
    ensure_register_permission(pool, user, &project.code, permissions::DRAWING_EDIT).await?;

    let number = merged(request.number.as_deref(), Some(&current.number))
        .unwrap_or_default()
        .trim()
        .to_string();
    let revision = merged(request.revision.as_deref(), Some(&current.revision))
        .unwrap_or_default()
        .trim()
        .to_string();
    let status = merged(request.status.as_deref(), Some(&current.status))
        .unwrap_or_default()
        .trim()
        .to_string();

    let mut errors = wms_core::registers::drawing_validate(
        Some(&number),
        Some(&revision),
        request.title.as_deref().or(current.title.as_deref()),
        request
            .discipline
            .as_deref()
            .or(current.discipline.as_deref()),
        Some(&status),
        request.notes.as_deref().or(current.notes.as_deref()),
        request.supersedes_id.or(current.supersedes_id),
        id,
    );
    if request.extra.is_some() {
        for (key, message) in wms_core::registers::validate_extra(
            project.field_sets.as_ref(),
            "Drawing",
            request.extra.as_ref(),
        ) {
            errors.entry(key).or_insert(message);
        }
    }
    if !errors.is_empty() {
        return Err(ApiError::validation(errors));
    }

    let supersedes_id = request.supersedes_id.or(current.supersedes_id);
    if let Some(changed) = request.supersedes_id {
        if Some(changed) != current.supersedes_id {
            let supersedes = supersedes_errors(pool, current.project_id, changed, id).await?;
            if !supersedes.is_empty() {
                return Err(ApiError::validation(supersedes));
            }
        }
    }

    let title = merged(request.title.as_deref(), current.title.as_deref());
    let discipline = merged(request.discipline.as_deref(), current.discipline.as_deref());
    let notes = merged(request.notes.as_deref(), current.notes.as_deref());
    let file_rel = merged(request.file_rel.as_deref(), current.file_rel.as_deref());
    let file_blob_sha256 = merged(
        request.file_blob_sha256.as_deref(),
        current.file_blob_sha256.as_deref(),
    );
    let file_bytes = request.file_bytes.or(current.file_bytes);
    let issue_date = request.issue_date.or(current.issue_date);
    let received_date = request.received_date.or(current.received_date);
    let extra_json = match request.extra.as_ref() {
        None => current.extra_json.clone(),
        Some(extra) => extra_value(Some(extra)),
    };

    let mut tx = pool.begin().await?;
    let row = crate::db::query(
        "WITH snapshot AS MATERIALIZED (
             SELECT to_jsonb(t)::text AS doc FROM drawing t WHERE t.id = $1
         )
         UPDATE drawing AS t
         SET number = $2, revision = $3, title = $4, discipline = $5, status = $6,
             issue_date = $7, received_date = $8, supersedes_id = $9,
             file_rel = $10, file_blob_sha256 = $11, file_bytes = $12, notes = $13,
             extra_json = $14,
             updated_at = now(), updated_by = $15,
             version = version + 1
         FROM snapshot
         WHERE id = $1 AND version = $16
         RETURNING snapshot.doc AS before_doc, to_jsonb(t)::text AS after_doc,
                   (SELECT org_id FROM project p WHERE p.id = t.project_id) AS org_id",
    )
    .bind(id)
    .bind(&number)
    .bind(&revision)
    .bind(&title)
    .bind(&discipline)
    .bind(&status)
    .bind(issue_date)
    .bind(received_date)
    .bind(supersedes_id)
    .bind(&file_rel)
    .bind(&file_blob_sha256)
    .bind(file_bytes)
    .bind(&notes)
    .bind(extra_json)
    .bind(user.id)
    .bind(request.version)
    .fetch_optional(&mut *tx)
    .await
    .map_err(drawing_write_error)?;

    let Some(row) = row else {
        tx.rollback().await.ok();
        return Err(drawing_version_conflict(pool, id, request.version, &current).await?);
    };
    let before_doc = audit_document_from_row(&row, "before_doc")?;
    let after_doc = audit_document_from_row(&row, "after_doc")?;
    let org_id: i64 = row.get("org_id");
    record_audit(
        &mut tx,
        org_id,
        "drawing",
        "update",
        Some(&before_doc),
        Some(&after_doc),
        user.id,
    )
    .await?;
    tx.commit().await?;

    let after = find_drawing(pool, id).await?.ok_or_else(|| {
        ApiError::new_internal("The drawing vanished right after it was written.")
    })?;
    Ok((new_operation_id(), to_drawing_dto(&after)))
}

/// Remove a drawing from the register. A stale version is the 409.
pub async fn delete_drawing(
    pool: &PgPool,
    id: i64,
    version: i32,
    user: &CurrentUser,
) -> ApiResult<()> {
    let current = find_drawing(pool, id)
        .await?
        .ok_or_else(|| ApiError::not_found("No such drawing."))?;
    let project = find_project_by_id(pool, current.project_id, user.org_id).await?;
    user.ensure_can_access(&project.code)?;
    ensure_register_permission(pool, user, &project.code, permissions::DRAWING_EDIT).await?;

    let mut tx = pool.begin().await?;
    let row = crate::db::query(
        "WITH snapshot AS MATERIALIZED (
             SELECT to_jsonb(t)::text AS doc FROM drawing t WHERE t.id = $1
         )
         UPDATE drawing AS t
         SET deleted_at = now(), deleted_by = $2,
             updated_at = now(), updated_by = $2,
             version = version + 1
         FROM snapshot
         WHERE id = $1 AND version = $3
         RETURNING snapshot.doc AS before_doc, to_jsonb(t)::text AS after_doc,
                   (SELECT org_id FROM project p WHERE p.id = t.project_id) AS org_id",
    )
    .bind(id)
    .bind(user.id)
    .bind(version)
    .fetch_optional(&mut *tx)
    .await?;

    let Some(row) = row else {
        tx.rollback().await.ok();
        return Err(drawing_version_conflict(pool, id, version, &current).await?);
    };
    let before_doc = audit_document_from_row(&row, "before_doc")?;
    let after_doc = audit_document_from_row(&row, "after_doc")?;
    let org_id: i64 = row.get("org_id");
    record_audit(
        &mut tx,
        org_id,
        "drawing",
        "delete",
        Some(&before_doc),
        Some(&after_doc),
        user.id,
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

async fn drawing_version_conflict(
    pool: &PgPool,
    id: i64,
    expected_version: i32,
    current: &DrawingRow,
) -> ApiResult<ApiError> {
    let fresh = find_drawing(pool, id)
        .await?
        .unwrap_or_else(|| current.clone());
    let changed_by = changed_by_ref(pool, fresh.updated_by).await?;
    let who = changed_by
        .as_ref()
        .map(|user| user.display_name.as_str())
        .unwrap_or("somebody else");
    Ok(ApiError::conflict(
        format!("This drawing was changed by {who} while you were editing it."),
        ConflictBody {
            resource: "drawing".into(),
            id,
            expected_version,
            current_version: fresh.version,
            changed_by,
            changed_at: Some(fresh.updated_at),
            changed_fields: Vec::new(),
            current: Some(serde_json::to_value(to_drawing_dto(&fresh)).expect("a DTO serializes")),
        },
    ))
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
    pub id_prefix: String,
    pub id_width: i32,
    pub cert_no_prefix: String,
    pub cert_no_width: i32,
    pub updated_at: chrono::DateTime<chrono::Utc>,
    pub updated_by: Option<i64>,
    pub version: i32,
}

const PROJECT_COLUMNS: &str = "id, org_id, code, name, client, location, site, \
     id_prefix, id_width, cert_no_prefix, cert_no_width, updated_at, updated_by, version";

fn map_project(row: crate::db::PgRow) -> ProjectRow {
    ProjectRow {
        id: row.get("id"),
        org_id: row.get("org_id"),
        code: row.get("code"),
        name: row.get("name"),
        client: row.get("client"),
        location: row.get("location"),
        site: row.get("site"),
        id_prefix: row.get("id_prefix"),
        id_width: row.get("id_width"),
        cert_no_prefix: row.get("cert_no_prefix"),
        cert_no_width: row.get("cert_no_width"),
        updated_at: row.get("updated_at"),
        updated_by: row.get("updated_by"),
        version: row.get("version"),
    }
}

pub async fn find_project_row_by_code(
    pool: &PgPool,
    code: &str,
    org_id: i64,
) -> ApiResult<Option<ProjectRow>> {
    let trimmed = code.trim();
    Ok(crate::db::query(&format!(
        "SELECT {PROJECT_COLUMNS} FROM project
         WHERE code = $1 AND org_id = $2 AND deleted_at IS NULL"
    ))
    .bind(trimmed)
    .bind(org_id)
    .fetch_optional(pool)
    .await?
    .map(map_project))
}

fn to_summary(row: &ProjectRow) -> ProjectSummary {
    ProjectSummary {
        id: row.id,
        code: row.code.clone(),
        name: row.name.clone(),
        client: row.client.clone(),
        location: row.location.clone(),
        site: row.site.clone(),
        id_prefix: row.id_prefix.clone(),
        id_width: row.id_width,
        cert_no_prefix: row.cert_no_prefix.clone(),
        cert_no_width: row.cert_no_width,
        version: row.version,
    }
}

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

fn project_unique_error(constraint: &str) -> ApiError {
    let field = "code";
    let message = format!("A row with the same unique key already exists ({constraint}).");
    unique_violation(field, message)
}

fn project_write_error(error: DbError) -> ApiError {
    if let Some(constraint) = constraint_of(&error) {
        if constraint == "idx_project_code" {
            return project_unique_error(constraint);
        }
    }
    ApiError::from(error)
}

/// Create a project. Admin only — a project is the container every other row
/// points into, and a container built casually is a container somebody has to
/// dismantle with real data inside it. The creator becomes the project's
/// manager, so the person who built it never has to ask somebody else for the
/// row that lets them see it.
///
/// <para>NO audit row is written: the .NET `ProjectRepository.Insert` records
/// none, and the audit read endpoint serves this same table.</para>
pub async fn create_project(
    pool: &PgPool,
    request: &CreateProjectRequest,
    user: &CurrentUser,
) -> ApiResult<(String, ProjectSummary)> {
    ensure_project_admin(user)?;

    let mut errors = wms_core::registers::project_validate_code(request.code.as_deref());
    for (key, message) in
        wms_core::registers::project_validate_widths(request.id_width, request.cert_no_width)
    {
        errors.entry(key).or_insert(message);
    }
    if !errors.is_empty() {
        return Err(ApiError::validation(errors));
    }

    let code = request
        .code
        .as_deref()
        .unwrap_or_default()
        .trim()
        .to_string();
    let mut tx = pool.begin().await?;
    let id: i64 = crate::db::query(
        "INSERT INTO project (org_id, code, name, client, location, site,
                              id_prefix, id_width, cert_no_prefix, cert_no_width,
                              created_by, updated_by)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $11)
         RETURNING id",
    )
    .bind(user.org_id)
    .bind(&code)
    .bind(request.name.as_deref().unwrap_or_default().trim())
    .bind(request.client.as_deref().unwrap_or_default().trim())
    .bind(request.location.as_deref().unwrap_or_default().trim())
    .bind(request.site.as_deref().unwrap_or_default().trim())
    .bind(request.id_prefix.as_deref().unwrap_or_default().trim())
    .bind(request.id_width.unwrap_or(4))
    .bind(request.cert_no_prefix.as_deref().unwrap_or_default().trim())
    .bind(request.cert_no_width.unwrap_or(4))
    .bind(user.id)
    .fetch_one(&mut *tx)
    .await
    .map_err(project_write_error)?
    .get(0);

    // The creator becomes the project's manager. The role is looked up by its
    // STABLE key, never by display name; a missing seed role skips the grant
    // rather than failing the write, exactly as .NET's null check does.
    if let Some(role_id) =
        crate::db::query_scalar::<_, i64>("SELECT id FROM app_role WHERE key = 'project-manager'")
            .fetch_optional(&mut *tx)
            .await?
    {
        crate::db::query(
            "INSERT INTO project_member (org_id, user_id, project_id, role_id, created_by)
             VALUES ($1, $2, $3, $4, $2)
             ON CONFLICT (user_id, project_id) DO NOTHING",
        )
        .bind(user.org_id)
        .bind(user.id)
        .bind(id)
        .bind(role_id)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;

    let created = find_project_row_by_code(pool, &code, user.org_id)
        .await?
        .ok_or_else(|| {
            ApiError::new_internal("The project vanished right after it was written.")
        })?;
    Ok((new_operation_id(), to_summary(&created)))
}

/// Change a project. The code is deliberately absent from the body: it is the
/// thing every other table points at, and renaming it would be a migration
/// wearing a PATCH. Since project roles, the fine gate is `project.edit` at
/// THAT project — the Admin bypass lives inside the permission rule.
///
/// <para>NO audit row is written: the .NET `ProjectRepository.Update` records
/// none, and the audit read endpoint serves this same table.</para>
pub async fn update_project(
    pool: &PgPool,
    code: &str,
    request: &UpdateProjectRequest,
    user: &CurrentUser,
) -> ApiResult<(String, ProjectSummary)> {
    let current = find_project_row_by_code(pool, code, user.org_id)
        .await?
        .ok_or_else(|| ApiError::not_found(format!("No such project '{}'.", code.trim())))?;
    user.ensure_can_access(&current.code)?;
    ensure_register_permission(pool, user, &current.code, permissions::PROJECT_EDIT).await?;

    let width_errors =
        wms_core::registers::project_validate_widths(request.id_width, request.cert_no_width);
    if !width_errors.is_empty() {
        return Err(ApiError::validation(width_errors));
    }

    let mut tx = pool.begin().await?;
    let affected = crate::db::query(
        "UPDATE project
         SET name = $3, client = $4, location = $5, site = $6,
             id_prefix = $7, id_width = $8, cert_no_prefix = $9, cert_no_width = $10,
             updated_at = now(), updated_by = $11,
             version = version + 1
         WHERE id = $1 AND version = $2",
    )
    .bind(current.id)
    .bind(request.version)
    .bind(
        merged(request.name.as_deref(), Some(&current.name))
            .unwrap_or_default()
            .trim(),
    )
    .bind(
        merged(request.client.as_deref(), Some(&current.client))
            .unwrap_or_default()
            .trim(),
    )
    .bind(
        merged(request.location.as_deref(), Some(&current.location))
            .unwrap_or_default()
            .trim(),
    )
    .bind(
        merged(request.site.as_deref(), Some(&current.site))
            .unwrap_or_default()
            .trim(),
    )
    .bind(
        merged(request.id_prefix.as_deref(), Some(&current.id_prefix))
            .unwrap_or_default()
            .trim(),
    )
    .bind(request.id_width.unwrap_or(current.id_width))
    .bind(
        merged(
            request.cert_no_prefix.as_deref(),
            Some(&current.cert_no_prefix),
        )
        .unwrap_or_default()
        .trim(),
    )
    .bind(request.cert_no_width.unwrap_or(current.cert_no_width))
    .bind(user.id)
    .execute(&mut *tx)
    .await?
    .rows_affected();

    if affected == 0 {
        tx.rollback().await.ok();
        return Err(project_version_conflict(
            pool,
            &current.code,
            user.org_id,
            request.version,
            &current,
        )
        .await?);
    }
    tx.commit().await?;

    let after = find_project_row_by_code(pool, &current.code, user.org_id)
        .await?
        .ok_or_else(|| {
            ApiError::new_internal("The project vanished right after it was written.")
        })?;
    Ok((new_operation_id(), to_summary(&after)))
}

async fn project_version_conflict(
    pool: &PgPool,
    code: &str,
    org_id: i64,
    expected_version: i32,
    current: &ProjectRow,
) -> ApiResult<ApiError> {
    let fresh = find_project_row_by_code(pool, code, org_id)
        .await?
        .unwrap_or_else(|| current.clone());
    let changed_by = changed_by_ref(pool, fresh.updated_by).await?;
    let who = changed_by
        .as_ref()
        .map(|user| user.display_name.as_str())
        .unwrap_or("somebody else");
    Ok(ApiError::conflict(
        format!("This project was changed by {who} while you were editing it."),
        ConflictBody {
            resource: "project".into(),
            id: fresh.id,
            expected_version,
            current_version: fresh.version,
            changed_by,
            changed_at: Some(fresh.updated_at),
            changed_fields: Vec::new(),
            current: Some(serde_json::to_value(to_summary(&fresh)).expect("a DTO serializes")),
        },
    ))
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
