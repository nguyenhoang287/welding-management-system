use super::*;
use serde::Deserialize;

/// Filters of `GET /qc/orphan-joints`.
#[derive(Debug, Default, Deserialize)]
pub struct OrphanListQuery {
    #[serde(default)]
    pub page: Option<i32>,
    #[serde(rename = "pageSize", default)]
    pub page_size: Option<i32>,
}

/// QC evidence whose joint is not in the canonical catalogue.
///
/// <para>`0026` gave every QC fact a parent (`joint`) and a trigger that
/// registers a joint from the weld map or refuses the write. The append-only
/// tables still hold rows written BEFORE that gate, and a weld map re-import
/// that renames a drawing can strand old rows too. Those rows are silent
/// orphans: `qc_data` cannot match them to a weld-map line, so the grid simply
/// omits them. This queue makes them visible for a human decision instead of
/// inventing a joint (the plan forbids fake joints).</para>
pub async fn list_orphan_joints(
    pool: &PgPool,
    project: &ProjectRef,
    query: &OrphanListQuery,
    user: &CurrentUser,
    map: &PermissionMap,
) -> ApiResult<QcPaged<wms_contract::qc::OrphanJointDto>> {
    gate_view(user, map, project)?;
    let (page, size) = page_window(query.page, query.page_size);
    let offset = i64::from(page.saturating_sub(1)) * i64::from(size);
    // Every QC table that carries the natural key. `qc_inspection_defect` has
    // no coordinates of its own (it hangs off a result), and a Spool hold has
    // no joint to be orphaned from, so neither is listed.
    let rows = crate::db::query(
        "WITH known AS (
             SELECT weld_map_drawing_no, joint_no
             FROM joint WHERE project_id = $1
         ), evidence AS (
             SELECT 'qc_inspection'::text AS source, weld_map_drawing_no, joint_no
             FROM qc_inspection WHERE project_id = $1
             UNION ALL
             SELECT 'qc_inspection_result', weld_map_drawing_no, joint_no
             FROM qc_inspection_result WHERE project_id = $1
             UNION ALL
             SELECT 'qc_repair', weld_map_drawing_no, joint_no
             FROM qc_repair WHERE project_id = $1
             UNION ALL
             SELECT 'qc_hold_event', weld_map_drawing_no, joint_no
             FROM qc_hold_event WHERE project_id = $1 AND target_type = 'Joint'
             UNION ALL
             SELECT 'report_document_joint', weld_map_drawing_no, joint_no
             FROM report_document_joint WHERE project_id = $1
             UNION ALL
             SELECT 'joint_stage_event', weld_map_drawing_no, joint_no
             FROM joint_stage_event WHERE project_id = $1
         ), orphans AS (
             SELECT e.weld_map_drawing_no::text AS drawing_no,
                    e.joint_no::text AS joint_no,
                    e.source
             FROM evidence e
             WHERE e.weld_map_drawing_no IS NOT NULL AND e.joint_no IS NOT NULL
               AND NOT EXISTS (
                   SELECT 1 FROM known k
                   WHERE k.weld_map_drawing_no = e.weld_map_drawing_no
                     AND k.joint_no = e.joint_no)
         )
         SELECT drawing_no, joint_no,
                array_agg(source ORDER BY source) AS sources,
                count(*) AS records,
                count(*) OVER () AS total
         FROM orphans
         GROUP BY drawing_no, joint_no
         ORDER BY drawing_no, joint_no
         LIMIT $2 OFFSET $3",
    )
    .bind(project.id)
    .bind(i64::from(size))
    .bind(offset)
    .fetch_all(pool)
    .await?;
    let total: i64 = rows.first().map(|row| row.get("total")).unwrap_or(0);
    let mut items = Vec::with_capacity(rows.len());
    for row in rows {
        items.push(wms_contract::qc::OrphanJointDto {
            weld_map_drawing_no: row.get("drawing_no"),
            joint_no: row.get("joint_no"),
            sources: row.get("sources"),
            record_count: row.get("records"),
        });
    }
    Ok(QcPaged::new(items, total, page, size))
}
