//! The per-project Drawing/Material column configuration.
//!
//! <para>This is the port of FieldSetEndpoints + FieldSetService. The read is
//! always mounted: the desktop 'Columns' button needs it before any write flag
//! is open. The PUT is mounted with the master write flag and the projects
//! module, because the field set IS project configuration - a column edit races
//! a name edit on the same version and must be refused with the same 409.</para>
//!
//! <para>The org fence runs before the permission gate, and the stored JSONB
//! block is replaced one entity at a time. A write that rebuilt the whole block
//! from one form would silently wipe the other entity's columns.</para>

use axum::extract::State;
use axum::{Extension, Json};
use serde::Deserialize;
use wms_contract::{ConflictBody, CustomFieldPayload, FieldSetPayload, FieldSetResponse, UserRef};
use wms_core::imports::{CustomFieldDef, EntityFieldSet};
use wms_core::project_control::field_sets as rules;

use crate::AppState;
use crate::auth::CurrentUser;
use crate::db::{PgPool, Row};
use crate::error::{ApiError, ApiResult};
use crate::http_errors::ApiJson;
use crate::materials::find_project_by_code;
use crate::permission_gate::PermissionMap;
use crate::permissions;
use crate::routes::require_user;

#[derive(Debug, Deserialize)]
pub struct FieldSetPath {
    pub code: String,
    pub entity: String,
}

fn canonical_entity(entity: &str) -> ApiResult<&'static str> {
    rules::canonical_entity(entity).ok_or_else(|| {
        let mut error =
            ApiError::invalid("entity", "The entity must be one of: Drawing, Material.");
        error.message = "Unknown entity.".into();
        error
    })
}

fn from_payload(payload: &FieldSetPayload) -> EntityFieldSet {
    EntityFieldSet {
        hidden_columns: payload.hidden_columns.clone().unwrap_or_default(),
        custom_fields: payload
            .custom_fields
            .clone()
            .unwrap_or_default()
            .into_iter()
            .map(|field| CustomFieldDef {
                key: field.key,
                label: field.label,
                field_type: field.field_type,
                order: field.order,
            })
            .collect(),
    }
}

fn to_response(version: i32, entity: &str, set: &EntityFieldSet) -> FieldSetResponse {
    FieldSetResponse {
        version,
        entity: entity.to_string(),
        hidden_columns: set.hidden_columns.clone(),
        custom_fields: set
            .custom_fields
            .iter()
            .map(|field| CustomFieldPayload {
                key: field.key.clone(),
                label: field.label.clone(),
                field_type: field.field_type.clone(),
                order: field.order,
            })
            .collect(),
    }
}

async fn project_version(pool: &PgPool, project_id: i64, org_id: i64) -> ApiResult<Option<i32>> {
    Ok(crate::db::query(
        "SELECT version FROM project
         WHERE id = $1 AND org_id = $2 AND deleted_at IS NULL",
    )
    .bind(project_id)
    .bind(org_id)
    .fetch_optional(pool)
    .await?
    .map(|row| row.get("version")))
}

/// GET /api/v1/projects/{code}/field-sets/{entity}
pub async fn get(
    State(state): State<AppState>,
    Extension(user): Extension<Option<CurrentUser>>,
    Extension(map): Extension<PermissionMap>,
    axum::extract::Path(path): axum::extract::Path<FieldSetPath>,
) -> ApiResult<Json<FieldSetResponse>> {
    let user = require_user(user.map(Extension))?;
    let entity = canonical_entity(&path.entity)?;
    let project = find_project_by_code(&state.pool, &path.code, user.org_id).await?;
    crate::permission_gate::ensure(&user, &map, &project.code, permissions::PROJECT_VIEW)?;

    let version = project_version(&state.pool, project.id, user.org_id)
        .await?
        .ok_or_else(|| ApiError::not_found(format!("No such project '{}'.", path.code)))?;
    let set = rules::parse_stored(project.field_sets.as_ref(), entity);
    Ok(Json(to_response(version, entity, &set)))
}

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

/// PUT /api/v1/projects/{code}/field-sets/{entity}
pub async fn put(
    State(state): State<AppState>,
    Extension(user): Extension<Option<CurrentUser>>,
    Extension(map): Extension<PermissionMap>,
    axum::extract::Path(path): axum::extract::Path<FieldSetPath>,
    ApiJson(payload): ApiJson<FieldSetPayload>,
) -> ApiResult<Json<FieldSetResponse>> {
    let user = require_user(user.map(Extension))?;
    let entity = canonical_entity(&path.entity)?;
    let project = find_project_by_code(&state.pool, &path.code, user.org_id).await?;
    crate::permission_gate::ensure(&user, &map, &project.code, permissions::PROJECT_EDIT)?;

    let set = from_payload(&payload);
    let errors = rules::validate(entity, &set);
    if !errors.is_empty() {
        let mut error = ApiError::validation(errors);
        error.message = "The column set has problems.".into();
        return Err(error);
    }
    let updated_json = rules::replace_block(project.field_sets.as_ref(), entity, &set);

    // The field set lives on the project row; its version gate is the same one
    // a name edit uses. Zero rows means either a stale version or a deleted
    // project, and only a second read can tell those apart.
    let written = crate::db::query(
        "UPDATE project
         SET field_sets = $1::jsonb,
             updated_at = now(),
             updated_by = COALESCE($2, updated_by),
             version = version + 1
         WHERE id = $3 AND org_id = $4 AND version = $5 AND deleted_at IS NULL
         RETURNING version",
    )
    .bind(&updated_json)
    .bind(user.id)
    .bind(project.id)
    .bind(user.org_id)
    .bind(payload.version)
    .fetch_optional(&state.pool)
    .await?;

    let Some(written) = written else {
        let fresh = crate::db::query(
            "SELECT version, updated_by, updated_at, code, name
             FROM project
             WHERE id = $1 AND org_id = $2 AND deleted_at IS NULL",
        )
        .bind(project.id)
        .bind(user.org_id)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| ApiError::not_found(format!("No such project '{}'.", path.code)))?;
        let current_version: i32 = fresh.get("version");
        let current = serde_json::json!({
            "id": project.id,
            "code": fresh.get::<String, _>("code"),
            "name": fresh.get::<String, _>("name"),
            "version": current_version,
        });
        let body = ConflictBody {
            resource: "project".into(),
            id: project.id,
            expected_version: payload.version,
            current_version,
            changed_by: changed_by_ref(&state.pool, fresh.get("updated_by")).await?,
            changed_at: fresh.get("updated_at"),
            changed_fields: vec![],
            current: Some(current),
        };
        let who = body
            .changed_by
            .as_ref()
            .map(|user| user.display_name.clone())
            .unwrap_or_else(|| "somebody else".into());
        return Err(ApiError::conflict(
            format!("This project was changed by {who} while you were editing it."),
            body,
        ));
    };

    let version: i32 = written.get("version");
    Ok(Json(to_response(version, entity, &set)))
}
