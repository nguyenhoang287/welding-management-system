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
#[cfg(test)]
mod tests;
mod types;
mod welder;
mod wps;

pub use types::*;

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
