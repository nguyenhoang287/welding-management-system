//! The WPS register: WPS heads, their revisions, attached files and the joint
//! links the weld map created.
//!
//! <para>Reads are always mounted. Every handler runs the same fence as the
//! other project registers: the project named in the URL is resolved with the
//! caller's org (404 elsewhere), then membership and the finer `wps.*`
//! permission. Writes live behind `WMS_ENABLE_WRITES` + the `wps` module.</para>
//!
//! <para>The list shows ONE revision per WPS: `Approved` when one exists,
//! otherwise the newest. That is the same choice `wms_core::wps` makes, and
//! the SQL orders by exactly that rule so the screen and the rules cannot
//! disagree.</para>

use std::collections::BTreeMap;

use axum::extract::State;
use axum::{Extension, Json};
use serde::Deserialize;

use wms_contract::wps::{
    WpsDocumentDto, WpsFileDto, WpsListRow, WpsReviewGroup, WpsRevisionDto, WpsUsageJoint,
};

use crate::AppState;
use crate::auth::CurrentUser;
use crate::db::Row;
use crate::error::{ApiError, ApiResult};
use crate::http_errors::{ApiPath, ApiQuery, ApiUpload, NumericId};
use crate::materials::{find_project_by_code, find_project_by_id, load_permission_map};
use crate::permissions;
use crate::routes::{PagedBody, require_user};

/// The fence of an id-addressed WPS route. The permission map is loaded from
/// the project the ROW belongs to, because the path carries no project code
/// and the request middleware can only pre-load the map for project paths.
async fn ensure_wps_permission(
    pool: &crate::db::PgPool,
    user: &CurrentUser,
    project_code: &str,
    permission: &str,
) -> ApiResult<()> {
    let map = load_permission_map(pool, user, project_code).await?;
    crate::permission_gate::ensure(user, &map, project_code, permission)
}

/// The query string of the WPS list. Kept apart from the shared `PageQuery`
/// in `routes` because the register filters by columns that only it has.
#[derive(Debug, Deserialize)]
pub struct WpsQuery {
    #[serde(default)]
    page: Option<i32>,
    #[serde(rename = "pageSize", default)]
    page_size: Option<i32>,
    #[serde(default)]
    q: Option<String>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    process: Option<String>,
    #[serde(default)]
    discipline: Option<String>,
    #[serde(default)]
    subcontractor: Option<String>,
}

impl WpsQuery {
    /// Page 1 is the first page; a size of 0 means "no limit" and is clamped
    /// here rather than in each handler.
    fn normalise(&self) -> (i32, i32, i64) {
        let page = self.page.unwrap_or(1).max(1);
        let size = self.page_size.unwrap_or(200);
        let size = if size < 0 { 200 } else { size.min(1000) };
        (page, size, i64::from(page - 1) * i64::from(size))
    }
}

/// A LIKE filter with the wildcards escaped: a WPS number may contain `%` or
/// `_`, and a search must treat those as text, not as patterns.
fn like_filter(text: Option<&str>) -> Option<String> {
    let text = text?.trim();
    if text.is_empty() {
        return None;
    }
    let escaped = text
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_");
    Some(format!("%{escaped}%"))
}

/// The displayed revision of a document: approved first, otherwise newest.
const REVISION_LATERAL: &str = "LEFT JOIN LATERAL (
        SELECT wr.id, wr.revision, wr.process, wr.discipline, wr.status, wr.notes
        FROM wps_revision wr
        WHERE wr.wps_document_id = d.id AND wr.deleted_at IS NULL
        ORDER BY (wr.status = 'Approved') DESC, wr.id DESC
        LIMIT 1
    ) r ON true";

const LIST_FILTER: &str = "WHERE d.project_id = $1
      AND d.deleted_at IS NULL
      AND ($2::text IS NULL
           OR d.wps_no::text ILIKE $2 ESCAPE E'\\\\'
           OR COALESCE(d.subcontractor, '') ILIKE $2 ESCAPE E'\\\\'
           OR COALESCE(r.revision, '') ILIKE $2 ESCAPE E'\\\\')
      AND ($3::text IS NULL OR r.status = $3)
      AND ($4::text IS NULL OR r.process = $4)
      AND ($5::text IS NULL OR r.discipline = $5)
      AND ($6::text IS NULL OR COALESCE(d.subcontractor, '') ILIKE $6 ESCAPE E'\\\\')";

/// The WPS register, one row per WPS head carrying its displayed revision.
pub async fn list(
    State(state): State<AppState>,
    ApiPath(code): ApiPath<String>,
    Extension(user): Extension<Option<CurrentUser>>,
    ApiQuery(query): ApiQuery<WpsQuery>,
) -> ApiResult<Json<PagedBody<WpsListRow>>> {
    let user = require_user(user.map(Extension))?;
    let project = find_project_by_code(&state.pool, &code, user.org_id).await?;
    ensure_wps_permission(&state.pool, &user, &project.code, permissions::WPS_VIEW).await?;

    let (page, size, offset) = query.normalise();
    let q = like_filter(query.q.as_deref());
    let status = query
        .status
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty());
    let process = query
        .process
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty());
    let discipline = query
        .discipline
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty());
    let subcontractor = like_filter(query.subcontractor.as_deref());

    let total: i64 = crate::db::query_scalar(&format!(
        "SELECT count(*) FROM wps_document d {REVISION_LATERAL} {LIST_FILTER}"
    ))
    .bind(project.id)
    .bind(&q)
    .bind(status)
    .bind(process)
    .bind(discipline)
    .bind(&subcontractor)
    .fetch_one(&state.pool)
    .await?;

    let rows = crate::db::query(&format!(
        "SELECT d.id, d.wps_no, d.subcontractor, d.version,
                r.id AS revision_id, r.revision, r.process, r.discipline,
                r.status, r.notes AS remark,
                (SELECT count(*) FROM wps_file wf WHERE wf.wps_revision_id = r.id AND wf.deleted_at IS NULL) AS file_count,
                EXISTS (SELECT 1 FROM wps_file wf
                        WHERE wf.wps_revision_id = r.id AND wf.kind = 'PrimaryPdf'
                          AND wf.deleted_at IS NULL) AS has_primary_pdf
         FROM wps_document d {REVISION_LATERAL} {LIST_FILTER}
         ORDER BY d.wps_no, d.id
         LIMIT $7 OFFSET $8"
    ))
    .bind(project.id)
    .bind(&q)
    .bind(status)
    .bind(process)
    .bind(discipline)
    .bind(&subcontractor)
    .bind(i64::from(size))
    .bind(offset)
    .fetch_all(&state.pool)
    .await?;

    let items = rows.into_iter().map(list_row).collect();
    Ok(Json(PagedBody::new(items, total, page, size)))
}

fn list_row(row: crate::db::PgRow) -> WpsListRow {
    WpsListRow {
        id: row.get("id"),
        wps_no: row.get("wps_no"),
        subcontractor: row.get("subcontractor"),
        revision_id: row.get("revision_id"),
        revision: row.get("revision"),
        process: row.get("process"),
        discipline: row.get("discipline"),
        status: row.get("status"),
        file_count: row.get("file_count"),
        has_primary_pdf: row.get("has_primary_pdf"),
        remark: row.get("remark"),
        version: row.get("version"),
    }
}

const REVISION_COLUMNS: &str = "id, revision, title, discipline, standard_code, process, \
     position, joint_type, base_material, p_no, group_no, thickness_range, od_range, backing, \
     consumable_range, preheat, interpass_temperature, pwht, shielding_gas, issued_date, \
     approval_date, effective_date, issuer, approver, notes, status, version";

/// One WPS head with every live revision and its files.
pub async fn get(
    State(state): State<AppState>,
    NumericId(id): NumericId,
    Extension(user): Extension<Option<CurrentUser>>,
) -> ApiResult<Json<WpsDocumentDto>> {
    let user = require_user(user.map(Extension))?;
    let project = document_project(&state.pool, id, user.org_id).await?;
    ensure_wps_permission(&state.pool, &user, &project.code, permissions::WPS_VIEW).await?;

    Ok(Json(load_document(&state.pool, id).await?))
}

/// The org fence of an id-addressed WPS: the row's own project, resolved in
/// the caller's org. A WPS of another organisation is a 404, never a 403.
pub(crate) async fn document_project(
    pool: &crate::db::PgPool,
    id: i64,
    org_id: i64,
) -> ApiResult<crate::materials::ProjectRef> {
    let row = crate::db::query(
        "SELECT project_id FROM wps_document WHERE id = $1 AND deleted_at IS NULL",
    )
    .bind(id)
    .fetch_optional(pool)
    .await?
    .ok_or_else(|| ApiError::not_found("No such WPS."))?;
    let project_id: i64 = row.get("project_id");
    find_project_by_id(pool, project_id, org_id).await
}

/// The full WPS document, WITHOUT a fence: callers resolve the project and
/// permission first. Shared by the read route and the write responses.
pub(crate) async fn load_document(pool: &crate::db::PgPool, id: i64) -> ApiResult<WpsDocumentDto> {
    let mut connection = pool.acquire().await?;
    load_document_in(&mut connection, id).await
}

async fn load_document_in(
    connection: &mut crate::db::PgConnection,
    id: i64,
) -> ApiResult<WpsDocumentDto> {
    let head = crate::db::query(
        "SELECT id, wps_no, subcontractor, version
         FROM wps_document WHERE id = $1 AND deleted_at IS NULL",
    )
    .bind(id)
    .fetch_optional(&mut *connection)
    .await?
    .ok_or_else(|| ApiError::not_found("No such WPS."))?;

    let rows = crate::db::query(&format!(
        "SELECT {REVISION_COLUMNS} FROM wps_revision
         WHERE wps_document_id = $1 AND deleted_at IS NULL
         ORDER BY id"
    ))
    .bind(id)
    .fetch_all(&mut *connection)
    .await?;
    let revision_ids: Vec<i64> = rows.iter().map(|row| row.get("id")).collect();

    let file_rows = crate::db::query(
        "SELECT id, wps_revision_id, kind, original_name, rel_path, extension,
                mime_type, size_bytes, sha256
         FROM wps_file
         WHERE wps_revision_id = ANY($1) AND deleted_at IS NULL
         ORDER BY wps_revision_id, id",
    )
    .bind(&revision_ids)
    .fetch_all(&mut *connection)
    .await?;
    let mut files: BTreeMap<i64, Vec<WpsFileDto>> = BTreeMap::new();
    for row in file_rows {
        let revision_id: i64 = row.get("wps_revision_id");
        files.entry(revision_id).or_default().push(WpsFileDto {
            id: row.get("id"),
            kind: row.get("kind"),
            original_name: row.get("original_name"),
            rel_path: row.get("rel_path"),
            extension: row.get("extension"),
            mime_type: row.get("mime_type"),
            size_bytes: row.get("size_bytes"),
            sha256: row.get("sha256"),
        });
    }

    let revisions = rows
        .into_iter()
        .map(|row| {
            let id: i64 = row.get("id");
            revision_from_row(row, files.remove(&id).unwrap_or_default())
        })
        .collect();

    Ok(WpsDocumentDto {
        id: head.get("id"),
        wps_no: head.get("wps_no"),
        subcontractor: head.get("subcontractor"),
        version: head.get("version"),
        revisions,
    })
}

fn revision_from_row(row: crate::db::PgRow, files: Vec<WpsFileDto>) -> WpsRevisionDto {
    WpsRevisionDto {
        id: row.get("id"),
        revision: row.get("revision"),
        title: row.get("title"),
        discipline: row.get("discipline"),
        standard_code: row.get("standard_code"),
        process: row.get("process"),
        position: row.get("position"),
        joint_type: row.get("joint_type"),
        base_material: row.get("base_material"),
        p_no: row.get("p_no"),
        group_no: row.get("group_no"),
        thickness_range: row.get("thickness_range"),
        od_range: row.get("od_range"),
        backing: row.get("backing"),
        consumable_range: row.get("consumable_range"),
        preheat: row.get("preheat"),
        interpass_temperature: row.get("interpass_temperature"),
        pwht: row.get("pwht"),
        shielding_gas: row.get("shielding_gas"),
        issued_date: row.get("issued_date"),
        approval_date: row.get("approval_date"),
        effective_date: row.get("effective_date"),
        issuer: row.get("issuer"),
        approver: row.get("approver"),
        notes: row.get("notes"),
        status: row.get("status"),
        version: row.get("version"),
        files,
    }
}

// ------------------------------------------------------------------- files
//
// A WPS file is metadata in `wps_file` plus bytes in a content-addressed
// store: the SHA-256 IS the address, so the same PDF attached twice costs one
// file. The root is deployment configuration (`WMS_FILE_ROOT`), never a
// project setting, and a missing root refuses the file routes with a 503
// instead of half-writing a row that points nowhere.

/// The directory holding every uploaded blob.
fn file_root() -> ApiResult<std::path::PathBuf> {
    std::env::var("WMS_FILE_ROOT")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .map(std::path::PathBuf::from)
        .ok_or_else(|| {
            let mut error = ApiError::unavailable();
            error.message = "File storage is not configured on this server (WMS_FILE_ROOT).".into();
            error
        })
}

fn extension_of(file_name: &str) -> String {
    std::path::Path::new(file_name)
        .extension()
        .and_then(|value| value.to_str())
        .map(|value| value.trim().to_ascii_lowercase())
        .unwrap_or_default()
}

/// The content-addressed relative path of one blob. Pure, so the layout is
/// pinned by a test without touching a disk.
pub fn stored_rel_path(project_id: i64, sha256: &str, extension: &str) -> String {
    let safe_extension = if extension.is_empty()
        || extension.len() > 8
        || !extension.chars().all(|ch| ch.is_ascii_alphanumeric())
    {
        "bin"
    } else {
        extension
    };
    let prefix = sha256.get(0..2).unwrap_or("00");
    format!("wps/{project_id}/{prefix}/{sha256}.{safe_extension}")
}

fn file_io_error(context: &str, error: std::io::Error) -> ApiError {
    ApiError::new_internal(format!("{context}: {error}"))
}

async fn store_blob(root: &std::path::Path, rel_path: &str, bytes: &[u8]) -> ApiResult<()> {
    let path = root.join(rel_path);
    if path.is_file() {
        // Content-addressed: the same bytes are already stored.
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|error| file_io_error("The file directory could not be created", error))?;
    }
    // Write beside the final name, then rename: a crash never leaves a
    // half-written blob under its hash.
    let temporary = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4().simple()));
    tokio::fs::write(&temporary, bytes)
        .await
        .map_err(|error| file_io_error("The file could not be written", error))?;
    tokio::fs::rename(&temporary, &path)
        .await
        .map_err(|error| file_io_error("The file could not be moved into place", error))?;
    Ok(())
}

async fn read_blob(root: &std::path::Path, rel_path: &str) -> ApiResult<Vec<u8>> {
    let root = root
        .canonicalize()
        .map_err(|_| ApiError::not_found("No such file."))?;
    let path = root
        .join(rel_path)
        .canonicalize()
        .map_err(|_| ApiError::not_found("No such file."))?;
    // The stored path is server-generated, but a hand-edited row must still
    // never read outside the file root.
    if !path.starts_with(&root) {
        return Err(ApiError::not_found("No such file."));
    }
    tokio::fs::read(&path)
        .await
        .map_err(|_| ApiError::not_found("No such file."))
}

#[derive(Debug, Deserialize)]
pub struct WpsFileQuery {
    #[serde(default)]
    kind: Option<String>,
}

fn file_kind(raw: Option<&str>) -> ApiResult<&'static str> {
    match raw.map(str::trim).unwrap_or("") {
        "" | "Supporting" => Ok("Supporting"),
        "PrimaryPdf" => Ok("PrimaryPdf"),
        other => Err(ApiError::invalid(
            "kind",
            format!("Unknown WPS file kind '{other}'."),
        )),
    }
}

fn content_type_of(mime_type: Option<&str>) -> &'static str {
    match mime_type {
        Some("application/pdf") => "application/pdf",
        _ => "application/octet-stream",
    }
}

/// Attach one file to a revision. The row and its audit entry commit together;
/// the blob is written first, so a failed row leaves at most an unreferenced
/// file (the store is content-addressed and garbage is never a lie).
pub(crate) async fn upload_file(
    State(state): State<AppState>,
    NumericId(revision_id): NumericId,
    Extension(user): Extension<Option<CurrentUser>>,
    claim: Option<Extension<crate::idempotency::ClaimedWrite>>,
    ApiQuery(query): ApiQuery<WpsFileQuery>,
    upload: ApiUpload,
) -> ApiResult<(axum::http::StatusCode, Json<WpsDocumentDto>)> {
    let user = require_user(user.map(Extension))?;
    let root = file_root()?;
    let revision = crate::db::query(
        "SELECT project_id, wps_document_id FROM wps_revision
         WHERE id = $1 AND deleted_at IS NULL",
    )
    .bind(revision_id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| ApiError::not_found("No such WPS revision."))?;
    let project_id: i64 = revision.get("project_id");
    let document_id: i64 = revision.get("wps_document_id");
    let project = find_project_by_id(&state.pool, project_id, user.org_id).await?;
    ensure_wps_permission(&state.pool, &user, &project.code, permissions::WPS_EDIT).await?;

    let kind = file_kind(query.kind.as_deref())?;
    if upload.content.is_empty() {
        return Err(ApiError::invalid("file", "The file is empty."));
    }
    if upload.content.len() > MAX_WPS_FILE_BYTES {
        return Err(ApiError::payload_too_large());
    }
    let extension = extension_of(&upload.file_name);
    if kind == "PrimaryPdf" && extension != "pdf" {
        return Err(ApiError::invalid(
            "file",
            "The primary document must be a PDF.",
        ));
    }
    if kind == "PrimaryPdf" {
        let existing: i64 = crate::db::query_scalar(
            "SELECT count(*) FROM wps_file
             WHERE wps_revision_id = $1 AND kind = 'PrimaryPdf' AND deleted_at IS NULL",
        )
        .bind(revision_id)
        .fetch_one(&state.pool)
        .await?;
        if existing > 0 {
            return Err(ApiError::unique_violation(
                Some("file"),
                "This revision already has a primary PDF.",
            ));
        }
    }

    use sha2::Digest;
    let mut hasher = sha2::Sha256::new();
    hasher.update(&upload.content);
    let sha256 = hex::encode(hasher.finalize());
    let rel_path = stored_rel_path(project_id, &sha256, &extension);
    store_blob(&root, &rel_path, &upload.content).await?;
    let mime_type = match extension.as_str() {
        "pdf" => Some("application/pdf"),
        _ => Some("application/octet-stream"),
    };

    let mut tx = state.pool.begin().await?;
    let row = crate::db::query(
        "INSERT INTO wps_file
            (project_id, wps_revision_id, kind, original_name, rel_path, extension,
             mime_type, size_bytes, sha256, created_by, updated_by)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $10)
         RETURNING to_jsonb(wps_file)::text AS doc",
    )
    .bind(project_id)
    .bind(revision_id)
    .bind(kind)
    .bind(upload.file_name.trim())
    .bind(&rel_path)
    .bind(&extension)
    .bind(mime_type)
    .bind(upload.content.len() as i32)
    .bind(&sha256)
    .bind(user.id)
    .fetch_one(&mut *tx)
    .await?;
    let doc = crate::registers_write::audit_document_from_row(&row, "doc")?;
    crate::registers_write::record_audit(
        &mut tx,
        user.org_id,
        "wps_file",
        "create",
        None,
        Some(&doc),
        user.id,
    )
    .await?;
    let status = axum::http::StatusCode::CREATED;
    let document = load_document_in(&mut tx, document_id).await?;
    if let Some(Extension(claim)) = claim {
        claim.complete_in(&mut tx, status, &document).await?;
    }
    tx.commit().await?;

    Ok((status, Json(document)))
}

/// Remove one file row. The blob stays: another row may address the same
/// bytes, and a content-addressed store is garbage-collected, never
/// deleted from under a second reference.
pub async fn delete_file(
    State(state): State<AppState>,
    NumericId(id): NumericId,
    Extension(user): Extension<Option<CurrentUser>>,
) -> ApiResult<axum::http::StatusCode> {
    let user = require_user(user.map(Extension))?;
    let row = crate::db::query("SELECT project_id FROM wps_file WHERE id = $1")
        .bind(id)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| ApiError::not_found("No such WPS file."))?;
    let project_id: i64 = row.get("project_id");
    let project = find_project_by_id(&state.pool, project_id, user.org_id).await?;
    ensure_wps_permission(&state.pool, &user, &project.code, permissions::WPS_EDIT).await?;

    let mut tx = state.pool.begin().await?;
    let row = crate::db::query(
        "WITH snapshot AS MATERIALIZED (
             SELECT to_jsonb(t)::text AS doc FROM wps_file t
             WHERE t.id = $1 AND t.deleted_at IS NULL
         )
         UPDATE wps_file AS t
         SET deleted_at = now(), deleted_by = $2, version = t.version + 1
         FROM snapshot
         WHERE t.id = $1
         RETURNING snapshot.doc AS before_doc, to_jsonb(t)::text AS after_doc",
    )
    .bind(id)
    .bind(user.id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| ApiError::not_found("No such WPS file."))?;
    let before_doc = crate::registers_write::audit_document_from_row(&row, "before_doc")?;
    let after_doc = crate::registers_write::audit_document_from_row(&row, "after_doc")?;
    crate::registers_write::record_audit(
        &mut tx,
        user.org_id,
        "wps_file",
        "delete",
        Some(&before_doc),
        Some(&after_doc),
        user.id,
    )
    .await?;
    tx.commit().await?;
    Ok(axum::http::StatusCode::NO_CONTENT)
}

/// The bytes of one file, with the name the uploader supplied. The fence runs
/// before the disk is touched.
pub async fn file_content(
    State(state): State<AppState>,
    NumericId(id): NumericId,
    Extension(user): Extension<Option<CurrentUser>>,
) -> ApiResult<axum::response::Response> {
    let user = require_user(user.map(Extension))?;
    let row = crate::db::query(
        "SELECT project_id, rel_path, original_name, mime_type
         FROM wps_file WHERE id = $1 AND deleted_at IS NULL",
    )
    .bind(id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| ApiError::not_found("No such WPS file."))?;
    let project_id: i64 = row.get("project_id");
    let project = find_project_by_id(&state.pool, project_id, user.org_id).await?;
    ensure_wps_permission(&state.pool, &user, &project.code, permissions::WPS_VIEW).await?;

    let root = file_root()?;
    let rel_path: String = row.get("rel_path");
    let original_name: String = row.get("original_name");
    let mime_type: Option<String> = row.get("mime_type");
    let bytes = read_blob(&root, &rel_path).await?;
    Ok(crate::register_export::file_response(
        bytes,
        &original_name,
        content_type_of(mime_type.as_deref()),
    ))
}

pub(crate) const MAX_WPS_FILE_BYTES: usize = 25 * 1024 * 1024;

// ------------------------------------------------------------- joint links

/// The joints whose weld-map WPS number could not be resolved, grouped by
/// that raw number. Resolving a group is one write and clears the flag.
pub async fn review_queue(
    State(state): State<AppState>,
    ApiPath(code): ApiPath<String>,
    Extension(user): Extension<Option<CurrentUser>>,
) -> ApiResult<Json<Vec<WpsReviewGroup>>> {
    let user = require_user(user.map(Extension))?;
    let project = find_project_by_code(&state.pool, &code, user.org_id).await?;
    ensure_wps_permission(&state.pool, &user, &project.code, permissions::WPS_VIEW).await?;

    let rows = crate::db::query(
        "SELECT weld_map_drawing_no, joint_no, wps_no_raw
         FROM joint
         WHERE project_id = $1 AND wps_needs_review
         ORDER BY wps_no_raw, weld_map_drawing_no, joint_no
         LIMIT 2000",
    )
    .bind(project.id)
    .fetch_all(&state.pool)
    .await?;

    let mut groups: BTreeMap<String, Vec<WpsUsageJoint>> = BTreeMap::new();
    for row in rows {
        let raw: Option<String> = row.get("wps_no_raw");
        let Some(raw) = raw
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
        else {
            continue;
        };
        groups.entry(raw).or_default().push(WpsUsageJoint {
            drawing_no: row.get("weld_map_drawing_no"),
            joint_no: row.get("joint_no"),
            wps_no_raw: row.get("wps_no_raw"),
            needs_review: true,
            revision: None,
            revision_status: None,
        });
    }
    Ok(Json(
        groups
            .into_iter()
            .map(|(wps_no_raw, joints)| WpsReviewGroup {
                wps_no_raw,
                joint_count: joints.len() as i64,
                joints,
            })
            .collect(),
    ))
}

/// Where one WPS head is used: every joint whose revision belongs to it.
/// The revision status rides along so the screen can warn about an Obsolete
/// WPS still attached to work.
pub async fn usage(
    State(state): State<AppState>,
    NumericId(id): NumericId,
    Extension(user): Extension<Option<CurrentUser>>,
) -> ApiResult<Json<Vec<WpsUsageJoint>>> {
    let user = require_user(user.map(Extension))?;
    let project = document_project(&state.pool, id, user.org_id).await?;
    ensure_wps_permission(&state.pool, &user, &project.code, permissions::WPS_VIEW).await?;

    let rows = crate::db::query(
        "SELECT j.weld_map_drawing_no, j.joint_no, j.wps_no_raw, j.wps_needs_review,
                r.revision, r.status AS revision_status
         FROM joint j
         JOIN wps_revision r ON r.id = j.wps_revision_id
         WHERE j.project_id = $1 AND r.wps_document_id = $2
         ORDER BY j.weld_map_drawing_no, j.joint_no",
    )
    .bind(project.id)
    .bind(id)
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(
        rows.into_iter()
            .map(|row| WpsUsageJoint {
                drawing_no: row.get("weld_map_drawing_no"),
                joint_no: row.get("joint_no"),
                wps_no_raw: row.get("wps_no_raw"),
                needs_review: row.get("wps_needs_review"),
                revision: row.get("revision"),
                revision_status: row.get("revision_status"),
            })
            .collect(),
    ))
}

#[cfg(test)]
mod file_tests {
    use super::*;

    #[test]
    fn a_blob_path_is_content_addressed_and_cannot_escape_the_root() {
        let path = stored_rel_path(7, &"ab".repeat(32), "PDF".to_lowercase().as_str());
        assert_eq!(path, format!("wps/7/ab/{}.pdf", "ab".repeat(32)));
        // An extension is display convenience, never a path fragment.
        let path = stored_rel_path(7, &"cd".repeat(32), "../../etc");
        assert!(path.starts_with("wps/7/cd/"));
        assert!(!path.contains(".."));
        assert!(path.ends_with(".bin"));
    }

    #[test]
    fn only_the_two_known_file_kinds_are_accepted() {
        assert_eq!(file_kind(None).unwrap(), "Supporting");
        assert_eq!(file_kind(Some(" PrimaryPdf ")).unwrap(), "PrimaryPdf");
        assert!(file_kind(Some("Executable")).is_err());
    }
}
