//! Reads of the project's Weld Map register and import batches.
//!
//! <para>The register is append-only: a re-import creates a new batch and new rows,
//! so the newest row per natural key wins on the pipeline screens. These reads
//! return the RAW rows, however — the caller is looking at the import ledger, not
//! at a derived pipeline state. The org fence is applied before the permission gate,
//! so a code belonging to another company is a 404 even to an Admin.</para>

use serde::Deserialize;
use wms_contract::{QacSourceRowDto, WeldMapBatchDto, WeldMapRowDto};

use crate::db::{PgPool, Row};
use crate::error::{ApiError, ApiResult};
use crate::permission_gate::PermissionMap;

#[derive(Debug, Default, Deserialize)]
pub struct RowQuery {
    #[serde(default)]
    pub page: Option<i32>,
    #[serde(rename = "pageSize", default)]
    pub page_size: Option<i32>,
    #[serde(rename = "batchId", default)]
    pub batch_id: Option<i64>,
    #[serde(default)]
    pub drawing_no: Option<String>,
    #[serde(default)]
    pub joint_no: Option<String>,
}

impl RowQuery {
    pub fn normalise(&self) -> (i32, i32) {
        let page = self.page.unwrap_or(1).max(1);
        let size = self.page_size.unwrap_or(200);
        let size = if size < 0 { 200 } else { size.min(1000) };
        (page, size)
    }

    pub fn offset(&self) -> i64 {
        let (page, size) = self.normalise();
        ((page - 1) as i64) * (size as i64)
    }

    fn trimmed(&self) -> (Option<String>, Option<String>) {
        let clean = |value: &Option<String>| {
            value
                .as_deref()
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .map(str::to_string)
        };
        (clean(&self.drawing_no), clean(&self.joint_no))
    }
}

#[derive(Debug, Default, Deserialize)]
pub struct BatchQuery {
    #[serde(default)]
    pub page: Option<i32>,
    #[serde(rename = "pageSize", default)]
    pub page_size: Option<i32>,
}

impl BatchQuery {
    pub fn normalise(&self) -> (i32, i32) {
        let page = self.page.unwrap_or(1).max(1);
        let size = self.page_size.unwrap_or(200);
        let size = if size < 0 { 200 } else { size.min(1000) };
        (page, size)
    }

    pub fn offset(&self) -> i64 {
        let (page, size) = self.normalise();
        ((page - 1) as i64) * (size as i64)
    }
}

fn text(row: &crate::db::PgRow, column: &str) -> String {
    row.get::<Option<String>, _>(column).unwrap_or_default()
}

fn map_row(row: &crate::db::PgRow) -> WeldMapRowDto {
    WeldMapRowDto {
        id: row.get("id"),
        batch_id: row.get("batch_id"),
        project_code: text(row, "project_code"),
        facility_code: text(row, "facility_code"),
        priority: text(row, "priority"),
        afc_drawing_no: text(row, "afc_drawing_no"),
        afc_sheet: text(row, "afc_sheet"),
        afc_rev: text(row, "afc_rev"),
        weld_map_drawing_no: text(row, "weld_map_drawing_no"),
        wm_sheet: text(row, "wm_sheet"),
        wm_rev: text(row, "wm_rev"),
        piece_mark_no: text(row, "piece_mark_no"),
        piece_description: text(row, "piece_description"),
        piece_mat: text(row, "piece_mat"),
        part_cat: text(row, "part_cat"),
        piece_mark_no02: text(row, "piece_mark_no02"),
        piece_description_no02: text(row, "piece_description_no02"),
        piece2_mat: text(row, "piece2_mat"),
        piece2_cat: text(row, "piece2_cat"),
        inspection_level: text(row, "inspection_level"),
        structural_category: text(row, "structural_category"),
        joint_no: text(row, "joint_no"),
        weld_type: text(row, "weld_type"),
        cat: text(row, "cat"),
        catcal: text(row, "catcal"),
        utlam_percent: text(row, "utlam_percent"),
        ut_percent: text(row, "ut_percent"),
        mt_percent: text(row, "mt_percent"),
        rt_percent: text(row, "rt_percent"),
        pt_percent: text(row, "pt_percent"),
        paut_percent: text(row, "paut_percent"),
        length_weld: text(row, "length_weld"),
        thickness_weld: text(row, "thickness_weld"),
        wps_no: text(row, "wps_no"),
        remark: text(row, "remark"),
        fabrication_type: text(row, "fabrication_type"),
        extra: row.get("extra"),
        created_at: row.get("created_at"),
    }
}

/// The raw register page. The natural key columns are citext: the parameter is
/// cast explicitly so "d-001" finds "D-001" exactly as the .NET repository does.
pub async fn list_rows(
    pool: &PgPool,
    project_id: i64,
    query: &RowQuery,
) -> ApiResult<(Vec<WeldMapRowDto>, i64)> {
    let (drawing_no, joint_no) = query.trimmed();
    // Placeholders are numbered ONLY for filters that are present. Binding an
    // unused $2 makes PostgreSQL reject the statement with a parameter-count
    // mismatch — an easy mistake to miss until a request omits a filter.
    let mut filters = vec!["m.project_id = $1".to_string()];
    let mut next = 2usize;
    if query.batch_id.is_some() {
        filters.push(format!("m.batch_id = ${next}"));
        next += 1;
    }
    if drawing_no.is_some() {
        filters.push(format!("m.weld_map_drawing_no = ${next}::citext"));
        next += 1;
    }
    if joint_no.is_some() {
        filters.push(format!("m.joint_no = ${next}::citext"));
        next += 1;
    }
    let where_sql = filters.join(" AND ");
    let limit = next;
    let offset = next + 1;

    let count_sql = format!("SELECT count(*) FROM weld_map_row m WHERE {where_sql}");
    let mut count_query = crate::db::query(&count_sql).bind(project_id);
    if let Some(batch_id) = query.batch_id {
        count_query = count_query.bind(batch_id);
    }
    if let Some(value) = &drawing_no {
        count_query = count_query.bind(value);
    }
    if let Some(value) = &joint_no {
        count_query = count_query.bind(value);
    }
    let total: i64 = count_query.fetch_one(pool).await?.get(0);

    let rows_sql = format!(
        "SELECT m.id, m.batch_id, m.project_code, m.facility_code, m.priority,
                m.afc_drawing_no, m.afc_sheet, m.afc_rev, m.weld_map_drawing_no,
                m.wm_sheet, m.wm_rev, m.piece_mark_no, m.piece_description, m.piece_mat,
                m.part_cat, m.piece_mark_no02, m.piece_description_no02, m.piece2_mat,
                m.piece2_cat, m.inspection_level, m.structural_category, m.joint_no,
                m.weld_type, m.cat, m.catcal, m.utlam_percent, m.ut_percent, m.mt_percent,
                m.rt_percent, m.pt_percent, m.paut_percent, m.length_weld,
                m.thickness_weld, m.wps_no, m.remark, m.fabrication_type,
                m.extra_json AS extra, m.created_at
         FROM weld_map_row m WHERE {where_sql}
         ORDER BY m.id LIMIT ${limit} OFFSET ${offset}"
    );
    let (_, size) = query.normalise();
    let mut rows_query = crate::db::query(&rows_sql).bind(project_id);
    if let Some(batch_id) = query.batch_id {
        rows_query = rows_query.bind(batch_id);
    }
    if let Some(value) = &drawing_no {
        rows_query = rows_query.bind(value);
    }
    if let Some(value) = &joint_no {
        rows_query = rows_query.bind(value);
    }
    let rows = rows_query
        .bind(size as i64)
        .bind(query.offset())
        .fetch_all(pool)
        .await?;
    Ok((rows.iter().map(map_row).collect(), total))
}

fn map_batch(row: &crate::db::PgRow) -> WeldMapBatchDto {
    WeldMapBatchDto {
        id: row.get("id"),
        dataset_kind: row.get("dataset_kind"),
        source_name: row.get("source_name"),
        source_sha256: row.get("source_sha256"),
        source_sheet: row.get("source_sheet"),
        project_code: row.get("project_code"),
        row_count: row.get("row_count"),
        mapping_revision: row.get("mapping_revision"),
        imported_at: row.get("imported_at"),
        created_by: row.get("created_by"),
    }
}

pub async fn list_batches(
    pool: &PgPool,
    project_id: i64,
    query: &BatchQuery,
) -> ApiResult<(Vec<WeldMapBatchDto>, i64)> {
    let total: i64 = crate::db::query_scalar(
        "SELECT count(*) FROM qac_import_batch WHERE project_id = $1 AND dataset_kind = 'WeldMap'",
    )
    .bind(project_id)
    .fetch_one(pool)
    .await?;
    let (_, size) = query.normalise();
    let rows = crate::db::query(
        "SELECT id, dataset_kind, source_name, source_sha256, source_sheet, project_code,
                row_count, mapping_revision, imported_at, created_by
         FROM qac_import_batch
         WHERE project_id = $1 AND dataset_kind = 'WeldMap'
         ORDER BY imported_at DESC, id DESC LIMIT $2 OFFSET $3",
    )
    .bind(project_id)
    .bind(size as i64)
    .bind(query.offset())
    .fetch_all(pool)
    .await?;
    Ok((rows.iter().map(map_batch).collect(), total))
}

/// Resolve a source-row batch through its project so the org fence is applied
/// before any data from that batch is returned.
pub async fn batch_project(pool: &PgPool, batch_id: i64, org_id: i64) -> ApiResult<(i64, String)> {
    crate::db::query(
        "SELECT b.id, p.id AS project_id, p.code
         FROM qac_import_batch b JOIN project p ON p.id = b.project_id
         WHERE b.id = $1 AND p.org_id = $2 AND p.deleted_at IS NULL",
    )
    .bind(batch_id)
    .bind(org_id)
    .fetch_optional(pool)
    .await?
    .map(|row| -> ApiResult<(i64, String)> { Ok((row.get("project_id"), row.get("code"))) })
    .transpose()?
    .ok_or_else(|| ApiError::not_found("No such import batch."))
}

/// The path names a batch, not a project, so this endpoint must load the same
/// one-request permission map the middleware preloads for project paths.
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

pub async fn list_source_rows(
    pool: &PgPool,
    batch_id: i64,
    query: &BatchQuery,
) -> ApiResult<(Vec<QacSourceRowDto>, i64)> {
    let total: i64 =
        crate::db::query_scalar("SELECT count(*) FROM qac_source_row WHERE batch_id = $1")
            .bind(batch_id)
            .fetch_one(pool)
            .await?;
    let (_, size) = query.normalise();
    let rows = crate::db::query(
        "SELECT id, batch_id, source_row, piece_mark_no, weld_map_drawing_no, joint_no,
                fields_json, created_at
         FROM qac_source_row WHERE batch_id = $1
         ORDER BY source_row LIMIT $2 OFFSET $3",
    )
    .bind(batch_id)
    .bind(size as i64)
    .bind(query.offset())
    .fetch_all(pool)
    .await?;
    let items = rows
        .iter()
        .map(|row| QacSourceRowDto {
            id: row.get("id"),
            batch_id: row.get("batch_id"),
            source_row: row.get("source_row"),
            piece_mark_no: row.get("piece_mark_no"),
            weld_map_drawing_no: row.get("weld_map_drawing_no"),
            joint_no: row.get("joint_no"),
            fields: row.get("fields_json"),
            created_at: row.get("created_at"),
        })
        .collect();
    Ok((items, total))
}

/// The stored column configuration. A project without a block gets the canonical
/// default; a corrupt block is not a 500 because the editor needs something to fix.
pub async fn settings(pool: &PgPool, project_id: i64) -> ApiResult<serde_json::Value> {
    let row = crate::db::query("SELECT weld_map, version FROM project WHERE id = $1")
        .bind(project_id)
        .fetch_optional(pool)
        .await?
        .ok_or_else(|| ApiError::not_found("No such project."))?;
    let stored: Option<serde_json::Value> = row.get("weld_map");
    let parsed = wms_core::project_control::parse_stored(stored.as_ref());
    let effective = wms_core::project_control::effective_settings(parsed.as_ref());
    Ok(serde_json::json!({
        "version": row.get::<i32, _>("version"),
        "settings": effective,
    }))
}
