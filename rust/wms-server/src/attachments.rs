//! Attachment metadata links — the .NET `AttachmentService` parity port.
//!
//! <para>Signed-in users only, matching .NET. The row links immutable bytes or a
//! legacy relative path to a welder/certificate in the SAME organisation. This
//! module never reads, writes or deletes a blob. Deletes soft-delete the link;
//! update keeps the reference server's `blobHash` validation-field quirk.</para>

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use serde::Deserialize;
use wms_contract::workforce::{
    AttachmentDto, CreateAttachmentRequest, DeleteWorkforceRequest, UpdateAttachmentRequest,
};
use wms_core::workforce::{
    clean, photo_base_for, sanitize_file_base_with_fallback, validate_attachment_create,
    validate_attachment_update_hash,
};

use crate::auth::CurrentUser;
use crate::db::{PgPool, Row};
use crate::error::{ApiError, ApiResult};
use crate::http_errors::{ApiJson, ApiQuery, NumericId};
use crate::materials::{MutationBody, new_operation_id};
use crate::registers_write::find_welder;
use crate::routes::{PagedBody, require_user};

const COLUMNS: &str = "id, org_id, certificate_id, welder_id, kind, rel_path, blob_sha256, \
     created_at, created_by, updated_at, updated_by, version";

#[derive(Debug, Clone)]
pub(crate) struct AttachmentRow {
    pub id: i64,
    pub org_id: i64,
    pub certificate_id: Option<i64>,
    pub welder_id: Option<i64>,
    pub kind: Option<String>,
    pub rel_path: String,
    pub blob_sha256: Option<String>,
    pub created_at: DateTime<Utc>,
    pub created_by: Option<i64>,
    pub updated_at: DateTime<Utc>,
    pub updated_by: Option<i64>,
    pub version: i32,
}

fn map_row(row: crate::db::PgRow) -> AttachmentRow {
    AttachmentRow {
        id: row.get("id"),
        org_id: row.get("org_id"),
        certificate_id: row.get("certificate_id"),
        welder_id: row.get("welder_id"),
        kind: row.get("kind"),
        rel_path: row.get("rel_path"),
        blob_sha256: row.get("blob_sha256"),
        created_at: row.get("created_at"),
        created_by: row.get("created_by"),
        updated_at: row.get("updated_at"),
        updated_by: row.get("updated_by"),
        version: row.get("version"),
    }
}

pub(crate) async fn find_row(
    pool: &PgPool,
    id: i64,
    org_id: i64,
) -> ApiResult<Option<AttachmentRow>> {
    Ok(crate::db::query(&format!(
        "SELECT {COLUMNS} FROM attachment WHERE id = $1 AND org_id = $2 AND deleted_at IS NULL"
    ))
    .bind(id)
    .bind(org_id)
    .fetch_optional(pool)
    .await?
    .map(map_row))
}

pub(crate) fn to_dto(row: &AttachmentRow) -> AttachmentDto {
    AttachmentDto {
        id: row.id,
        certificate_id: row.certificate_id,
        welder_id: row.welder_id,
        kind: row.kind.clone(),
        rel_path: row.rel_path.clone(),
        blob_sha256: row.blob_sha256.clone(),
        // .NET deliberately reports no file measurement here: these facts belong
        // to the blob, not the link, and two links must never disagree about them.
        size_bytes: None,
        content_type: None,
        created_at: row.created_at,
        created_by: row.created_by,
        updated_at: row.updated_at,
        updated_by: row.updated_by,
        version: row.version,
    }
}

#[derive(Debug, Deserialize)]
pub struct AttachmentListQuery {
    #[serde(rename = "welderId", alias = "WelderId", default)]
    pub welder_id: Option<i64>,
    #[serde(rename = "certificateId", alias = "CertificateId", default)]
    pub certificate_id: Option<i64>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub page: Option<i32>,
    #[serde(rename = "pageSize", default)]
    pub page_size: Option<i32>,
}

impl AttachmentListQuery {
    pub fn normalise(&self) -> (i32, i32) {
        (
            self.page.unwrap_or(1).max(1),
            if self.page_size.unwrap_or(200) < 0 {
                200
            } else {
                self.page_size.unwrap_or(200).min(1000)
            },
        )
    }
}

pub async fn list(
    State(state): State<crate::AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    ApiQuery(query): ApiQuery<AttachmentListQuery>,
) -> ApiResult<Json<PagedBody<AttachmentDto>>> {
    let user = require_user(user.map(axum::Extension))?;
    let (page, page_size) = query.normalise();
    let kind = clean(query.kind.as_deref());
    let where_clause = "org_id = $1 AND deleted_at IS NULL
         AND ($2::bigint IS NULL OR welder_id = $2)
         AND ($3::bigint IS NULL OR certificate_id = $3)
         AND ($4::text IS NULL OR LOWER(TRIM(kind)) = LOWER(TRIM($4)))";
    let total: i64 = crate::db::query(&format!(
        "SELECT COUNT(*) FROM attachment WHERE {where_clause}"
    ))
    .bind(user.org_id)
    .bind(query.welder_id)
    .bind(query.certificate_id)
    .bind(&kind)
    .fetch_one(&state.pool)
    .await?
    .get(0);

    let rows = crate::db::query(&format!(
        "SELECT {COLUMNS} FROM attachment WHERE {where_clause}
         ORDER BY id LIMIT NULLIF($5, 0) OFFSET $6"
    ))
    .bind(user.org_id)
    .bind(query.welder_id)
    .bind(query.certificate_id)
    .bind(&kind)
    .bind(i64::from(page_size))
    .bind(i64::from(page - 1) * i64::from(page_size))
    .fetch_all(&state.pool)
    .await?;
    let items = rows.into_iter().map(|row| to_dto(&map_row(row))).collect();
    Ok(Json(PagedBody::new(items, total, page, page_size)))
}

pub async fn get(
    State(state): State<crate::AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    NumericId(id): NumericId,
) -> ApiResult<Json<AttachmentDto>> {
    let user = require_user(user.map(axum::Extension))?;
    let row = find_row(&state.pool, id, user.org_id)
        .await?
        .ok_or_else(|| ApiError::not_found("No such attachment."))?;
    Ok(Json(to_dto(&row)))
}

pub async fn create(
    State(state): State<crate::AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    ApiJson(request): ApiJson<CreateAttachmentRequest>,
) -> ApiResult<(StatusCode, Json<MutationBody<AttachmentDto>>)> {
    let user = require_user(user.map(axum::Extension))?;
    // Match AttachmentService: a supplied cross-org/missing parent is 404 before
    // hash/path disclosure, even when the rest of the request is invalid.
    ensure_parent(&state, request.welder_id, request.certificate_id, &user).await?;
    let (blob_hash, rel_path) = validate_attachment_create(
        request.welder_id,
        request.certificate_id,
        request.blob_sha256.as_deref(),
        request.rel_path.as_deref(),
    )
    .map_err(ApiError::validation)?;

    let stored_path = match rel_path {
        Some(path) => sanitize_file_base_with_fallback(
            &path,
            &format!("cert-{}", chrono::Utc::now().timestamp_millis()),
        ),
        None => {
            safe_path_for(
                &state,
                request.welder_id,
                request.certificate_id,
                blob_hash.as_deref().unwrap_or_default(),
                &user,
            )
            .await?
        }
    };
    let id: i64 = crate::db::query(
        "INSERT INTO attachment
            (org_id, certificate_id, welder_id, kind, rel_path, blob_sha256, created_by, updated_by)
         SELECT $1, $2, $3, $4, $5, $6, $7, $7
         WHERE ($2 IS NULL OR EXISTS (
             SELECT 1 FROM certificate c WHERE c.id = $2 AND c.org_id = $1 AND c.deleted_at IS NULL))
           AND ($3 IS NULL OR EXISTS (
             SELECT 1 FROM welder w WHERE w.id = $3 AND w.org_id = $1 AND w.deleted_at IS NULL))
           AND ($2 IS NOT NULL OR $3 IS NOT NULL)
         RETURNING id",
    )
    .bind(user.org_id)
    .bind(request.certificate_id)
    .bind(request.welder_id)
    .bind(clean(request.kind.as_deref()))
    .bind(&stored_path)
    .bind(&blob_hash)
    .bind(user.id)
    .fetch_one(&state.pool)
    .await?
    .get(0);

    let created = find_row(&state.pool, id, user.org_id)
        .await?
        .ok_or_else(|| {
            ApiError::new_internal("The attachment vanished right after it was written.")
        })?;
    Ok((
        StatusCode::CREATED,
        Json(MutationBody::committed(
            new_operation_id(),
            to_dto(&created),
        )),
    ))
}

pub async fn update(
    State(state): State<crate::AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    NumericId(id): NumericId,
    ApiJson(request): ApiJson<UpdateAttachmentRequest>,
) -> ApiResult<Json<MutationBody<AttachmentDto>>> {
    let user = require_user(user.map(axum::Extension))?;
    let current = require_row(&state, id, &user).await?;
    let blob_hash = match request.blob_sha256.as_deref() {
        None => current.blob_sha256.clone(),
        Some(value) => {
            validate_attachment_update_hash(Some(value)).map_err(ApiError::validation)?
        }
    };
    let certificate_id = request.certificate_id.or(current.certificate_id);
    let welder_id = request.welder_id.or(current.welder_id);
    if let Some(welder_id) = request.welder_id {
        ensure_welder(&state, welder_id, &user).await?;
    }
    if let Some(certificate_id) = request.certificate_id {
        ensure_certificate(&state, certificate_id, &user).await?;
    }

    let rel_path = match request.rel_path.as_deref() {
        None => current.rel_path.clone(),
        Some(value) => clean(Some(value)).unwrap_or_default(),
    };
    let rel_path = if request.rel_path.is_some() && rel_path.is_empty() {
        safe_path_for(
            &state,
            welder_id,
            certificate_id,
            blob_hash.as_deref().unwrap_or_default(),
            &user,
        )
        .await?
    } else if request.rel_path.is_some() {
        sanitize_file_base_with_fallback(
            &rel_path,
            &format!("cert-{}", chrono::Utc::now().timestamp_millis()),
        )
    } else {
        current.rel_path.clone()
    };
    let kind = match request.kind.as_deref() {
        None => current.kind.clone(),
        Some(value) => clean(Some(value)),
    };

    let affected = crate::db::query(
        "UPDATE attachment AS t
         SET certificate_id = $3, welder_id = $4, kind = $5, rel_path = $6, blob_sha256 = $7,
             updated_at = now(), updated_by = $8, version = version + 1
         WHERE t.id = $1 AND t.org_id = $2 AND t.deleted_at IS NULL AND t.version = $9
           AND ($3 IS NULL OR EXISTS (
               SELECT 1 FROM certificate c WHERE c.id = $3 AND c.org_id = $2 AND c.deleted_at IS NULL))
           AND ($4 IS NULL OR EXISTS (
               SELECT 1 FROM welder w WHERE w.id = $4 AND w.org_id = $2 AND w.deleted_at IS NULL))
           AND (($3 IS NOT NULL AND EXISTS (
               SELECT 1 FROM certificate c WHERE c.id = $3 AND c.org_id = $2 AND c.deleted_at IS NULL))
             OR ($4 IS NOT NULL AND EXISTS (
               SELECT 1 FROM welder w WHERE w.id = $4 AND w.org_id = $2 AND w.deleted_at IS NULL)))
         RETURNING t.id",
    )
    .bind(id)
    .bind(user.org_id)
    .bind(certificate_id)
    .bind(welder_id)
    .bind(&kind)
    .bind(&rel_path)
    .bind(&blob_hash)
    .bind(user.id)
    .bind(request.version)
    .fetch_optional(&state.pool)
    .await?;
    if affected.is_none() {
        return Err(stale_version_conflict(&state, id, request.version, &current).await?);
    }

    let updated = find_row(&state.pool, id, user.org_id)
        .await?
        .ok_or_else(|| {
            ApiError::new_internal("The attachment vanished right after it was updated.")
        })?;
    Ok(Json(MutationBody::committed(
        new_operation_id(),
        to_dto(&updated),
    )))
}

pub async fn delete(
    State(state): State<crate::AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    NumericId(id): NumericId,
    ApiJson(request): ApiJson<DeleteWorkforceRequest>,
) -> ApiResult<StatusCode> {
    let user = require_user(user.map(axum::Extension))?;
    let current = require_row(&state, id, &user).await?;
    let affected = crate::db::query(
        "UPDATE attachment
         SET deleted_at = now(), deleted_by = $3, updated_at = now(), updated_by = $3,
             version = version + 1
         WHERE id = $1 AND org_id = $2 AND deleted_at IS NULL AND version = $4",
    )
    .bind(id)
    .bind(user.org_id)
    .bind(user.id)
    .bind(request.version)
    .execute(&state.pool)
    .await?;
    // UPDATE without RETURNING has no row to fetch; rows_affected is the
    // version-check result. fetch_optional() here always reported a conflict.
    if affected.rows_affected() == 0 {
        return Err(stale_version_conflict(&state, id, request.version, &current).await?);
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn require_row(
    state: &crate::AppState,
    id: i64,
    user: &CurrentUser,
) -> ApiResult<AttachmentRow> {
    find_row(&state.pool, id, user.org_id)
        .await?
        .ok_or_else(|| ApiError::not_found("No such attachment."))
}

async fn ensure_parent(
    state: &crate::AppState,
    welder_id: Option<i64>,
    certificate_id: Option<i64>,
    user: &CurrentUser,
) -> ApiResult<()> {
    if let Some(id) = welder_id {
        ensure_welder(state, id, user).await?;
    }
    if let Some(id) = certificate_id {
        ensure_certificate(state, id, user).await?;
    }
    Ok(())
}

async fn ensure_welder(state: &crate::AppState, id: i64, user: &CurrentUser) -> ApiResult<()> {
    find_welder(&state.pool, id, user.org_id)
        .await?
        .map(|_| ())
        .ok_or_else(|| ApiError::not_found("No such welder."))
}

async fn ensure_certificate(state: &crate::AppState, id: i64, user: &CurrentUser) -> ApiResult<()> {
    let exists = crate::db::query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT 1 FROM certificate
                        WHERE id = $1 AND org_id = $2 AND deleted_at IS NULL)",
    )
    .bind(id)
    .bind(user.org_id)
    .fetch_one(&state.pool)
    .await?;
    if exists {
        Ok(())
    } else {
        Err(ApiError::not_found("No such certificate."))
    }
}

async fn safe_path_for(
    state: &crate::AppState,
    welder_id: Option<i64>,
    certificate_id: Option<i64>,
    blob_hash: &str,
    user: &CurrentUser,
) -> ApiResult<String> {
    let base = if let Some(id) = welder_id {
        let welder = find_welder(&state.pool, id, user.org_id)
            .await?
            .ok_or_else(|| ApiError::not_found("No such welder."))?;
        photo_base_for(id, welder.id_number.as_deref())
    } else if let Some(id) = certificate_id {
        format!("cert-{id}")
    } else {
        blob_hash.to_string()
    };
    Ok(sanitize_file_base_with_fallback(
        &base,
        &format!("cert-{}", chrono::Utc::now().timestamp_millis()),
    ))
}

async fn stale_version_conflict(
    state: &crate::AppState,
    id: i64,
    expected_version: i32,
    current: &AttachmentRow,
) -> ApiResult<ApiError> {
    let fresh = find_row(&state.pool, id, current.org_id)
        .await?
        .unwrap_or_else(|| current.clone());
    let changed_by = match fresh.updated_by {
        None => None,
        Some(user_id) => crate::db::query("SELECT id, display_name FROM app_user WHERE id = $1")
            .bind(user_id)
            .fetch_optional(&state.pool)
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
    Ok(ApiError::conflict(
        format!("This attachment was changed by {who} while you were editing it."),
        wms_contract::ConflictBody {
            resource: "attachment".into(),
            id,
            expected_version,
            current_version: fresh.version,
            changed_by,
            changed_at: Some(fresh.updated_at),
            changed_fields: Vec::new(),
            current: Some(
                serde_json::to_value(to_dto(&fresh)).expect("an attachment DTO serializes"),
            ),
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attachment_dto_keeps_the_dotnet_wire_shape() {
        let stamp = DateTime::from_timestamp(1_700_000_000, 0).unwrap();
        let row = AttachmentRow {
            id: 1,
            org_id: 1,
            certificate_id: None,
            welder_id: Some(7),
            kind: None,
            rel_path: "welder-7/cv.pdf".into(),
            blob_sha256: None,
            created_at: stamp,
            created_by: None,
            updated_at: stamp,
            updated_by: Some(3),
            version: 2,
        };
        let value = serde_json::to_value(to_dto(&row)).unwrap();
        assert_eq!(value["certificateId"], serde_json::Value::Null);
        assert_eq!(value["welderId"], 7);
        assert_eq!(value["kind"], serde_json::Value::Null);
        assert_eq!(value["relPath"], "welder-7/cv.pdf");
        assert_eq!(value["blobSha256"], serde_json::Value::Null);
        assert_eq!(value["sizeBytes"], serde_json::Value::Null);
        assert_eq!(value["contentType"], serde_json::Value::Null);
        assert_eq!(value["createdBy"], serde_json::Value::Null);
        assert_eq!(value["updatedBy"], 3);
        assert_eq!(value["version"], 2);
        assert!(value.get("rel_path").is_none());
    }
}
