//! Weld Map workbook import.
//!
//! <para>One workbook is one append-only batch. The batch, the verbatim source
//! snapshot and the parsed weld-map rows are written in ONE transaction: a commit
//! with only two of the three would be a ledger entry without a ledger. Re-importing
//! the same joint in a later batch is a NEW row; the old batch never changes.</para>

use std::collections::BTreeMap;

use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::db::{PgPool, Row};
use crate::error::{ApiError, ApiResult};
use wms_core::imports::weldmap_parser;

fn refused(issues: Vec<(usize, String)>, message: &str) -> ApiError {
    let rows = issues
        .into_iter()
        .map(|(row, text)| (row.to_string(), text))
        .collect();
    ApiError::import_failed(message, rows)
}

/// One Weld Map workbook to commit: the target project, the uploaded file and
/// the settings the parser uses. Grouped so the import signature stays stable.
pub struct WeldmapImport<'a> {
    pub pool: &'a PgPool,
    pub project_id: i64,
    pub project_code: &'a str,
    pub source_name: &'a str,
    pub bytes: &'a [u8],
    pub grid: &'a wms_file::Grid,
    pub settings: &'a wms_contract::WeldMapSettings,
    pub user: &'a crate::auth::CurrentUser,
}

/// Commit a Weld Map workbook as a new batch.
pub async fn import_weldmap(import: WeldmapImport<'_>) -> ApiResult<Value> {
    let WeldmapImport {
        pool,
        project_id,
        project_code,
        source_name,
        bytes,
        grid,
        settings,
        user,
    } = import;
    let parsed = weldmap_parser::parse(grid, settings);
    if let Some(error) = &parsed.error {
        return Err(ApiError::import_failed(
            error,
            std::collections::BTreeMap::new(),
        ));
    }
    if !parsed.issues.is_empty() {
        return Err(refused(
            parsed.issues.clone(),
            "The workbook was refused; fix the named rows and import again.",
        ));
    }
    let duplicates = weldmap_parser::duplicate_rows(&parsed.rows);
    if !duplicates.is_empty() {
        return Err(refused(
            duplicates
                .into_iter()
                .map(|row| {
                    (
                        row,
                        "This drawing+joint appears again earlier in the file — one joint, one row per batch.".to_string(),
                    )
                })
                .collect(),
            "The workbook carries the same drawing+joint more than once. One joint, one row per batch.",
        ));
    }
    if parsed.rows.is_empty() {
        return Err(ApiError::import_failed(
            "The workbook has no Weld Map rows.",
            std::collections::BTreeMap::new(),
        ));
    }

    let sha256 = hex::encode(Sha256::digest(bytes));
    let mapping_revision = wms_core::project_control::weldmap_default_revision();
    let mut tx = pool.begin().await?;
    let batch_row = crate::db::query(
        "INSERT INTO qac_import_batch (
            project_id, dataset_kind, source_name, source_sha256, source_sheet,
            project_code, row_count, mapping_revision, created_by, updated_by)
         VALUES ($1, 'WeldMap', $2, $3, $4, $5, $6, $7, $8, $8)
         RETURNING id",
    )
    .bind(project_id)
    .bind(source_name)
    .bind(&sha256)
    .bind(&parsed.sheet_name)
    .bind(project_code)
    .bind(parsed.rows.len() as i32)
    .bind(mapping_revision)
    .bind(user.id)
    .fetch_one(&mut *tx)
    .await?;
    let batch_id: i64 = batch_row.get("id");

    let mut operations: BTreeMap<String, Value> = BTreeMap::new();
    let mut source_rows: Vec<(i32, String, String, String, Value)> = Vec::new();
    for (index, row) in parsed.rows.iter().enumerate() {
        let drawing = row
            .values
            .get("WeldMapDrawingNo")
            .map_or("", String::as_str)
            .trim();
        let joint = row.values.get("JointNo").map_or("", String::as_str).trim();
        let source_row = row.source_row as i32;
        source_rows.push((
            source_row,
            row.values
                .get("PieceMarkNo")
                .map_or("", String::as_str)
                .trim()
                .to_string(),
            drawing.to_string(),
            joint.to_string(),
            weldmap_parser::fields_json(row),
        ));

        let mut query = crate::db::query(
            "INSERT INTO weld_map_row (
                project_id, project_code, batch_id, created_by, updated_by, extra_json,
                weld_map_drawing_no, joint_no, piece_mark_no, wps_no)
             VALUES ($1, $2, $3, $4, $5, $6::jsonb, $7::citext, $8::citext, $9::citext, $10)
             RETURNING id",
        );
        query = query
            .bind(project_id)
            .bind(project_code)
            .bind(batch_id)
            .bind(user.id)
            .bind(user.id)
            .bind(serde_json::to_value(&row.extra).unwrap_or(serde_json::Value::Null))
            .bind(drawing)
            .bind(joint)
            .bind(
                row.values
                    .get("PieceMarkNo")
                    .map_or("", String::as_str)
                    .trim(),
            )
            .bind(row.values.get("WPSNo").map(String::as_str));

        let inserted_row: crate::db::PgRow = query.fetch_one(&mut *tx).await?;
        let inserted_id: i64 = inserted_row.get("id");
        // One UPDATE per row instead of one per canonical column.
        let mut assignments: Vec<String> = Vec::new();
        let mut values: Vec<&String> = Vec::new();
        for (field, value) in &row.values {
            if matches!(
                field.as_str(),
                "WMID" | "Rev" | "WeldMapDrawingNo" | "JointNo" | "PieceMarkNo" | "WPSNo"
            ) {
                continue;
            }
            // Custom columns live in extra_json; canonical ones map to real
            // snake_case SQL identifiers (AFCDrawingNo -> afc_drawing_no).
            let Some(column) = wms_core::project_control::db_column(field) else {
                continue;
            };
            assignments.push(format!("{column} = ${}", values.len() + 1));
            values.push(value);
        }
        if !assignments.is_empty() {
            let sql = format!(
                "UPDATE weld_map_row SET {} WHERE id = ${}",
                assignments.join(", "),
                values.len() + 1
            );
            let mut query = crate::db::query(&sql);
            for value in values {
                query = query.bind(value);
            }
            query.bind(inserted_id).execute(&mut *tx).await?;
        }
        operations.insert(
            format!("row-{}", index + 1),
            serde_json::json!({ "sourceRow": source_row, "drawingNo": drawing, "jointNo": joint }),
        );
    }

    // Source rows are plain inserts: one multi-row VALUES per 200 rows.
    for chunk in source_rows.chunks(200) {
        let mut sql = String::from(
            "INSERT INTO qac_source_row (
                project_id, batch_id, source_row, piece_mark_no, weld_map_drawing_no,
                joint_no, fields_json, created_by, updated_by) VALUES ",
        );
        for index in 0..chunk.len() {
            if index > 0 {
                sql.push_str(", ");
            }
            let base = index * 9 + 1;
            sql.push_str(&format!(
                "(${base}, ${}, ${}, ${}, ${}::citext, ${}::citext, ${}::jsonb, ${}, ${})",
                base + 1,
                base + 2,
                base + 3,
                base + 4,
                base + 5,
                base + 6,
                base + 7,
                base + 8
            ));
        }
        let mut query = crate::db::query(&sql);
        for (source_row, piece_mark, drawing, joint, fields) in chunk {
            query = query
                .bind(project_id)
                .bind(batch_id)
                .bind(*source_row)
                .bind(piece_mark.as_str())
                .bind(drawing.as_str())
                .bind(joint.as_str())
                .bind(fields.clone())
                .bind(user.id)
                .bind(user.id);
        }
        query.execute(&mut *tx).await?;
    }
    crate::audit::record(
        &mut tx,
        crate::audit::AuditRecord {
            org_id: user.org_id,
            project_id: Some(project_id),
            operation_id: None,
            entity: "qac_import_batch",
            entity_id: Some(batch_id.to_string().as_str()),
            action: "Imported",
            before: None,
            after: None,
            diff: serde_json::json!({
                "sourceName": source_name,
                "sha256": sha256,
                "rows": parsed.rows.len(),
            }),
            actor_id: Some(user.id),
        },
    )
    .await?;
    tx.commit().await?;

    Ok(weldmap_parser::import_report(
        batch_id,
        source_name,
        parsed.rows.len() as i32,
        &parsed.sheet_name,
        parsed.header_row,
        parsed.warnings,
    ))
}
