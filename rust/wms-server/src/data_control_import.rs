//! Transactional writer for the 104-column Data Control workbook. Only
//! metadata is merged: weld-map cells are updated in place, report document
//! numbers/dates/notes are upserted, and the original file is kept as raw rows.

use std::collections::BTreeMap;

use serde_json::json;
use wms_core::imports::Grid;
use wms_core::imports::data_control_import::{DataControlImportResult, parse};

use crate::auth::CurrentUser;
use crate::db::{PgPool, Row};
use crate::error::{ApiError, ApiResult};
use crate::materials::ProjectRef;
use crate::permission_gate::PermissionMap;

fn row_errors(parsed: &DataControlImportResult) -> BTreeMap<String, String> {
    let mut errors: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for issue in &parsed.issues {
        errors
            .entry(issue.source_row.to_string())
            .or_default()
            .push(issue.message.clone());
    }
    errors
        .into_iter()
        .map(|(row, messages)| (row, messages.join("  ")))
        .collect()
}

// A workbook import carries the file identity and the permission map separately
// from the parsed rows; grouping them in a struct would add a type used once.
#[allow(clippy::too_many_arguments)]
pub async fn import_workbook(
    pool: &PgPool,
    project: &ProjectRef,
    source_name: &str,
    source_sha256: &str,
    grid: &Grid,
    dry_run: bool,
    user: &CurrentUser,
    map: &PermissionMap,
) -> ApiResult<crate::qc::ImportReport> {
    let parsed = parse(grid);
    if let Some(error) = &parsed.error {
        return Err(ApiError::import_failed(error, BTreeMap::new()));
    }
    if !parsed.issues.is_empty() {
        return Err(ApiError::import_failed(
            "Data Control file refused; fix the named rows.",
            row_errors(&parsed),
        ));
    }
    if parsed.rows.is_empty() {
        return Err(ApiError::import_failed(
            "Data Control file refused: no editable rows.",
            BTreeMap::new(),
        ));
    }
    let needs_weld = parsed.rows.iter().any(|row| !row.weld.is_empty());
    let needs_reports = parsed.rows.iter().any(|row| !row.reports.is_empty());
    if needs_weld {
        crate::permission_gate::ensure(user, map, &project.code, crate::permissions::WELDMAP_EDIT)?;
    }
    if needs_reports {
        crate::permission_gate::ensure(user, map, &project.code, crate::permissions::QUALITY_EDIT)?;
    }

    // One array query for the whole file, never one per row.
    let drawings: Vec<&str> = parsed
        .rows
        .iter()
        .map(|row| row.drawing_no.trim())
        .collect();
    let joints: Vec<&str> = parsed.rows.iter().map(|row| row.joint_no.trim()).collect();
    let found = crate::db::query(
        "SELECT t.drawing_no::text AS drawing_no, t.joint_no::text AS joint_no
         FROM unnest($2::citext[], $3::citext[]) AS t(drawing_no, joint_no)
         WHERE EXISTS (
             SELECT 1 FROM weld_map_row m
             WHERE m.project_id = $1 AND m.weld_map_drawing_no = t.drawing_no
               AND m.joint_no = t.joint_no)",
    )
    .bind(project.id)
    .bind(&drawings)
    .bind(&joints)
    .fetch_all(pool)
    .await?;
    let found: std::collections::BTreeSet<(String, String)> = found
        .into_iter()
        .map(|row| (row.get("drawing_no"), row.get("joint_no")))
        .collect();
    let mut missing: BTreeMap<String, String> = BTreeMap::new();
    for row in &parsed.rows {
        let key = (
            row.drawing_no.trim().to_string(),
            row.joint_no.trim().to_string(),
        );
        if !found.contains(&key) {
            missing.insert(
                row.source_row.to_string(),
                format!(
                    "Drawing '{}' / joint '{}' is not in this project's weld map.",
                    key.0, key.1
                ),
            );
        }
    }
    if !missing.is_empty() {
        return Err(ApiError::import_failed(
            "Data Control file refused; fix the named rows.",
            missing,
        ));
    }

    let operation_id = crate::materials::new_operation_id();
    let mut tx = pool.begin().await?;
    let batch_id: i64 = crate::db::query(
        "INSERT INTO qc_import_batch
             (project_id, dataset_kind, source_name, source_sha256, source_sheet,
              row_count, mapping_revision, operation_id, created_by)
         VALUES ($1,'DataControl',$2,$3,$4,$5,$6,$7,$8) RETURNING id",
    )
    .bind(project.id)
    .bind(source_name)
    .bind(source_sha256)
    .bind(&grid.sheet_name)
    .bind(parsed.rows.len() as i32)
    .bind("DATA-CONTROL-1")
    .bind(&operation_id)
    .bind(user.id)
    .fetch_one(&mut *tx)
    .await?
    .get("id");

    let mut source_rows: Vec<(i32, serde_json::Value)> = Vec::new();
    for row in &parsed.rows {
        let mut fields: BTreeMap<String, String> = BTreeMap::new();
        for (key, value) in &row.weld {
            fields.insert(key.clone(), value.clone().unwrap_or_default());
        }
        for (kind, values) in &row.reports {
            for (field, value) in values {
                fields.insert(format!("{kind}.{field}"), value.clone().unwrap_or_default());
            }
        }
        source_rows.push((row.source_row as i32, json!(fields)));

        if !row.weld.is_empty() {
            let mut assignments = Vec::new();
            let mut values: Vec<Option<String>> = Vec::new();
            for (key, value) in &row.weld {
                if let Some(column) = crate::data_control::weld_column(key) {
                    assignments.push(format!("{column} = ${}", values.len() + 1));
                    values.push(value.clone());
                }
            }
            if !assignments.is_empty() {
                let n = values.len();
                assignments.push("version = version + 1".to_string());
                assignments.push("updated_at = now()".to_string());
                assignments.push(format!("updated_by = ${}", n + 1));
                let sql = format!(
                    "UPDATE weld_map_row SET {} WHERE id = (
                         SELECT id FROM weld_map_row
                         WHERE project_id = ${} AND weld_map_drawing_no = ${}::citext
                           AND joint_no = ${}::citext
                         ORDER BY id DESC LIMIT 1
                     ) AND project_id = ${} RETURNING id",
                    assignments.join(", "),
                    n + 4,
                    n + 2,
                    n + 3,
                    n + 4
                );
                let mut query = crate::db::query(&sql);
                for value in values {
                    query = query.bind(value);
                }
                query
                    .bind(user.id)
                    .bind(row.drawing_no.trim())
                    .bind(row.joint_no.trim())
                    .bind(project.id)
                    .execute(&mut *tx)
                    .await?;
            }
        }
        for (kind, fields) in &row.reports {
            crate::data_control::upsert_report(
                &mut tx,
                project.id,
                row.drawing_no.trim(),
                row.joint_no.trim(),
                kind,
                fields,
                user,
            )
            .await
            .map_err(|error| {
                if !error.status.is_client_error() {
                    return error;
                }
                let message = error.field_errors.as_ref().map_or_else(
                    || error.message.clone(),
                    |fields| {
                        fields
                            .values()
                            .map(String::as_str)
                            .collect::<Vec<_>>()
                            .join(" ")
                    },
                );
                ApiError::import_failed(
                    "Data Control file refused; fix the named rows.",
                    BTreeMap::from([(row.source_row.to_string(), message)]),
                )
            })?;
        }
    }
    for chunk in source_rows.chunks(200) {
        let mut sql = String::from(
            "INSERT INTO qc_import_source_row (batch_id, source_row, fields_json) VALUES ",
        );
        for index in 0..chunk.len() {
            if index > 0 {
                sql.push_str(", ");
            }
            let base = index * 3 + 1;
            sql.push_str(&format!("(${base}, ${}, ${})", base + 1, base + 2));
        }
        let mut query = crate::db::query(&sql);
        for (source_row, fields) in chunk {
            query = query.bind(batch_id).bind(*source_row).bind(fields.clone());
        }
        query.execute(&mut *tx).await?;
    }
    crate::qc::audit_shared(
        &mut tx,
        project.org_id,
        user.id,
        &operation_id,
        "data_control",
        "Imported",
        Some(json!({
            "batchId": batch_id,
            "sourceName": source_name,
            "rows": parsed.rows.len(),
            "dryRun": dry_run,
        })),
    )
    .await?;
    if dry_run {
        tx.rollback().await?;
    } else {
        tx.commit().await?;
    }
    Ok(crate::qc::ImportReport {
        row_count: parsed.rows.len() as i32,
        created: parsed.rows.len() as i32,
        updated: 0,
        warnings: parsed.warnings,
    })
}
