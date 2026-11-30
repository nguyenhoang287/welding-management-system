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

/// Commit a Weld Map workbook as a new batch.
// The import/report service signatures mirror the .NET service calls;
// grouping them into a context struct would not change behavior.
#[allow(clippy::too_many_arguments)]
pub async fn import_weldmap(
    pool: &PgPool,
    project_id: i64,
    project_code: &str,
    source_name: &str,
    bytes: &[u8],
    grid: &wms_file::Grid,
    settings: &wms_contract::WeldMapSettings,
    user: &crate::auth::CurrentUser,
) -> ApiResult<Value> {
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
    for (index, row) in parsed.rows.iter().enumerate() {
        let drawing = row
            .values
            .get("WeldMapDrawingNo")
            .map_or("", String::as_str)
            .trim();
        let joint = row.values.get("JointNo").map_or("", String::as_str).trim();
        let source_row = row.source_row as i32;
        crate::db::query(
            "INSERT INTO qac_source_row (
                project_id, batch_id, source_row, piece_mark_no, weld_map_drawing_no,
                joint_no, fields_json, created_by, updated_by)
             VALUES ($1, $2, $3, $4, $5::citext, $6::citext, $7::jsonb, $8, $8)",
        )
        .bind(project_id)
        .bind(batch_id)
        .bind(source_row)
        .bind(
            row.values
                .get("PieceMarkNo")
                .map_or("", String::as_str)
                .trim(),
        )
        .bind(drawing)
        .bind(joint)
        .bind(weldmap_parser::fields_json(row))
        .bind(user.id)
        .execute(&mut *tx)
        .await?;

        let mut query = crate::db::query(
            "INSERT INTO weld_map_row (
                project_id, project_code, batch_id, created_by, updated_by, extra_json,
                weld_map_drawing_no, joint_no, piece_mark_no)
             VALUES ($1, $2, $3, $4, $5, $6::jsonb, $7::citext, $8::citext, $9::citext)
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
            );
        let inserted_row: crate::db::PgRow = query.fetch_one(&mut *tx).await?;
        let inserted_id: i64 = inserted_row.get("id");
        for (field, value) in &row.values {
            if matches!(
                field.as_str(),
                "WMID" | "Rev" | "WeldMapDrawingNo" | "JointNo" | "PieceMarkNo"
            ) {
                continue;
            }
            // Custom columns live in extra_json; canonical ones map to real
            // snake_case SQL identifiers (AFCDrawingNo -> afc_drawing_no).
            let Some(column) = wms_core::project_control::db_column(field) else {
                continue;
            };
            let sql = format!("UPDATE weld_map_row SET {column} = $1 WHERE id = $2");
            crate::db::query(&sql)
                .bind(value)
                .bind(inserted_id)
                .execute(&mut *tx)
                .await?;
        }
        operations.insert(
            format!("row-{}", index + 1),
            serde_json::json!({ "sourceRow": source_row, "drawingNo": drawing, "jointNo": joint }),
        );
    }

    crate::audit::record(
        &mut tx,
        user.org_id,
        Some(project_id),
        None,
        "qac_import_batch",
        Some(batch_id.to_string().as_str()),
        "Imported",
        None,
        None,
        serde_json::json!({
            "sourceName": source_name,
            "sha256": sha256,
            "rows": parsed.rows.len(),
        }),
        Some(user.id),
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
