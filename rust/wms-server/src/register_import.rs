//! Whole-file register imports.
//!
//! <para>The parser in `wms-core` decides what a row means; this module only
//! writes those rows. One transaction owns the entire file, so a refusal after
//! row 500 leaves none of the first 499 behind. The UPDATE arms are built from
//! the columns the file actually carried — a file that edits the quantity must
//! not blank the heat's description.</para>

use serde_json::{Value, json};

use crate::db::{PgPool, Row, Transaction};
use crate::error::{ApiError, ApiResult};
use wms_core::imports::{MaterialImportRow, ParseResult};
use wms_core::materials::QtySign;

fn import_report(created: i32, updated: i32, warnings: Vec<String>) -> Value {
    json!({
        "rowCount": created + updated,
        "created": created,
        "updated": updated,
        "warnings": warnings,
    })
}

pub fn import_failed(result: &ParseResult<impl std::fmt::Debug>) -> ApiResult<()> {
    if let Some(error) = &result.error {
        return Err(ApiError::import_failed(
            error,
            std::collections::BTreeMap::new(),
        ));
    }
    if result.issues.is_empty() {
        return Ok(());
    }
    let mut rows = std::collections::BTreeMap::new();
    for issue in &result.issues {
        rows.entry(issue.source_row.to_string())
            .and_modify(|message: &mut String| {
                message.push_str("  ");
                message.push_str(&issue.message);
            })
            .or_insert_with(|| issue.message.clone());
    }
    Err(ApiError::import_failed(
        "The file was refused; fix the named rows and import again.",
        rows,
    ))
}

async fn audit_import(
    tx: &mut Transaction<'_, crate::db::Postgres>,
    org_id: i64,
    entity: &str,
    entity_id: &str,
    action: &str,
    after: &Value,
    user_id: i64,
) -> ApiResult<()> {
    let documents = crate::audit::for_row(
        entity,
        action,
        None,
        Some(after),
        Some(user_id),
        Some(org_id),
    )?;
    crate::audit::record(
        tx,
        crate::audit::AuditRecord {
            org_id: documents.org_id,
            project_id: documents.project_id,
            operation_id: None,
            entity,
            entity_id: Some(entity_id),
            action,
            before: None,
            after: None,
            diff: documents.diff,
            actor_id: Some(user_id),
        },
    )
    .await
}

/// Commit a materials import into one project.
pub async fn import_materials(
    pool: &PgPool,
    project_id: i64,
    result: ParseResult<MaterialImportRow>,
    user: &crate::auth::CurrentUser,
) -> ApiResult<Value> {
    import_failed(&result)?;
    let mut tx = pool.begin().await?;
    let mut created = 0i32;
    let mut updated = 0i32;

    for row in &result.rows {
        let qty = row.qty.map(|value| {
            if value.is_sign_negative() {
                QtySign::Negative
            } else {
                QtySign::NonNegative
            }
        });
        let errors = wms_core::materials::validate(wms_core::materials::MaterialFields {
            heat_no: Some(&row.heat_no),
            qty,
            unit: row.unit.as_deref(),
            mtc_no: row.mtc_no.as_deref(),
            description: row.description.as_deref(),
            grade: row.grade.as_deref(),
            spec: row.spec.as_deref(),
            size: row.size.as_deref(),
            location: row.location.as_deref(),
        });
        if !errors.is_empty() {
            tx.rollback().await.ok();
            return Err(ApiError::validation(errors));
        }

        let written = crate::db::query(
            "INSERT INTO material_item (
                project_id, heat_no, mtc_no, description, grade, spec, size, qty, unit,
                received_date, location, extra_json, created_by, updated_by)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12::jsonb, $13, $13)
             ON CONFLICT (project_id, heat_no) WHERE deleted_at IS NULL
             DO UPDATE SET
                mtc_no = CASE WHEN $14 THEN EXCLUDED.mtc_no ELSE material_item.mtc_no END,
                description = CASE WHEN $15 THEN EXCLUDED.description ELSE material_item.description END,
                grade = CASE WHEN $16 THEN EXCLUDED.grade ELSE material_item.grade END,
                spec = CASE WHEN $17 THEN EXCLUDED.spec ELSE material_item.spec END,
                size = CASE WHEN $18 THEN EXCLUDED.size ELSE material_item.size END,
                qty = CASE WHEN $19 THEN EXCLUDED.qty ELSE material_item.qty END,
                unit = CASE WHEN $20 THEN EXCLUDED.unit ELSE material_item.unit END,
                received_date = CASE WHEN $21 THEN EXCLUDED.received_date ELSE material_item.received_date END,
                location = CASE WHEN $22 THEN EXCLUDED.location ELSE material_item.location END,
                extra_json = material_item.extra_json || EXCLUDED.extra_json,
                updated_at = now(), updated_by = $13, version = material_item.version + 1
             RETURNING id, (xmax = 0) AS inserted, to_jsonb(material_item)::text AS doc",
        )
        .bind(project_id)
        .bind(&row.heat_no)
        .bind(row.mtc_no.as_deref())
        .bind(row.description.as_deref())
        .bind(row.grade.as_deref())
        .bind(row.spec.as_deref())
        .bind(row.size.as_deref())
        .bind(row.qty)
        .bind(row.unit.as_deref())
        .bind(row.received_date)
        .bind(row.location.as_deref())
        .bind(json!(row.extra))
        .bind(user.id)
        .bind(result.present_fields.iter().any(|field| field == "mtcNo"))
        .bind(result.present_fields.iter().any(|field| field == "description"))
        .bind(result.present_fields.iter().any(|field| field == "grade"))
        .bind(result.present_fields.iter().any(|field| field == "spec"))
        .bind(result.present_fields.iter().any(|field| field == "size"))
        .bind(result.present_fields.iter().any(|field| field == "qty"))
        .bind(result.present_fields.iter().any(|field| field == "unit"))
        .bind(result.present_fields.iter().any(|field| field == "receivedDate"))
        .bind(result.present_fields.iter().any(|field| field == "location"))
        .fetch_one(&mut *tx)
        .await?;
        let inserted: bool = written.get("inserted");
        let id: i64 = written.get("id");
        let doc: Value = {
            let text: String = written.get("doc");
            serde_json::from_str(&text).map_err(|_| {
                ApiError::new_internal("The written heat could not be read for audit.")
            })?
        };
        audit_import(
            &mut tx,
            user.org_id,
            "material",
            &id.to_string(),
            if inserted { "create" } else { "update" },
            &doc,
            user.id,
        )
        .await?;
        if inserted {
            created += 1;
        } else {
            updated += 1;
        }
    }
    tx.commit().await?;
    Ok(import_report(created, updated, result.warnings))
}

/// Commit a drawing register import into one project.
pub async fn import_drawings(
    pool: &PgPool,
    project_id: i64,
    result: wms_core::imports::ParseResult<wms_core::imports::DrawingImportRow>,
    user: &crate::auth::CurrentUser,
) -> ApiResult<Value> {
    import_failed(&result)?;
    let mut tx = pool.begin().await?;
    let mut created = 0i32;
    let mut updated = 0i32;
    let present = &result.present_fields;

    for row in &result.rows {
        let written = crate::db::query(
            "INSERT INTO drawing (project_id, number, revision, title, discipline, status,
                                  issue_date, received_date, notes, extra_json, created_by, updated_by)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10::jsonb, $11, $11)
             ON CONFLICT (project_id, number, revision) WHERE deleted_at IS NULL
             DO UPDATE SET
                title = CASE WHEN $12 THEN EXCLUDED.title ELSE drawing.title END,
                discipline = CASE WHEN $13 THEN EXCLUDED.discipline ELSE drawing.discipline END,
                status = CASE WHEN $14 THEN EXCLUDED.status ELSE drawing.status END,
                issue_date = CASE WHEN $15 THEN EXCLUDED.issue_date ELSE drawing.issue_date END,
                received_date = CASE WHEN $16 THEN EXCLUDED.received_date ELSE drawing.received_date END,
                notes = CASE WHEN $17 THEN EXCLUDED.notes ELSE drawing.notes END,
                extra_json = drawing.extra_json || EXCLUDED.extra_json,
                updated_at = now(), updated_by = $11, version = drawing.version + 1
             RETURNING id, (xmax = 0) AS inserted, to_jsonb(drawing)::text AS doc",
        )
        .bind(project_id)
        .bind(&row.number)
        .bind(&row.revision)
        .bind(row.title.as_deref())
        .bind(row.discipline.as_deref())
        // Blank status means "not mentioned": default a create, keep an update.
        .bind(row.status.as_deref().unwrap_or(wms_core::registers::DRAWING_STATUS_CURRENT))
        .bind(row.issue_date)
        .bind(row.received_date)
        .bind(row.notes.as_deref())
        .bind(json!(row.extra))
        .bind(user.id)
        .bind(present.iter().any(|field| field == "title"))
        .bind(present.iter().any(|field| field == "discipline"))
        .bind(row.status.is_some())
        .bind(present.iter().any(|field| field == "issueDate"))
        .bind(present.iter().any(|field| field == "receivedDate"))
        .bind(present.iter().any(|field| field == "notes"))
        .fetch_one(&mut *tx)
        .await?;
        let inserted: bool = written.get("inserted");
        let id: i64 = written.get("id");
        let doc: Value = {
            let text: String = written.get("doc");
            serde_json::from_str(&text).map_err(|_| {
                ApiError::new_internal("The written drawing could not be read for audit.")
            })?
        };
        audit_import(
            &mut tx,
            user.org_id,
            "drawing",
            &id.to_string(),
            if inserted { "create" } else { "update" },
            &doc,
            user.id,
        )
        .await?;
        if inserted { created += 1 } else { updated += 1 }
    }
    tx.commit().await?;
    Ok(import_report(created, updated, result.warnings))
}
