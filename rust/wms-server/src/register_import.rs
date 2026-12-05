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
use wms_core::imports::ParseResult;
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
    result: wms_core::imports::ParseResult<wms_core::imports::MaterialImportRow>,
    user: &crate::auth::CurrentUser,
) -> ApiResult<Value> {
    import_failed(&result)?;
    // Validate the whole file before the first write, exactly like the row
    // loop did: a later invalid row must not leave earlier chunks committed.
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
            return Err(ApiError::validation(errors));
        }
    }

    let mut tx = pool.begin().await?;
    let present = |name: &str| result.present_fields.iter().any(|field| field == name);
    let flags = [
        present("mtcNo"),
        present("description"),
        present("grade"),
        present("spec"),
        present("size"),
        present("qty"),
        present("unit"),
        present("receivedDate"),
        present("location"),
    ];
    let mut created = 0i32;
    let mut updated = 0i32;

    for chunk in result.rows.chunks(200) {
        // 1. UPDATE existing heats, touching only columns the file carried.
        let mut sql = String::from(
            "UPDATE material_item m SET
                mtc_no = CASE WHEN $3 THEN u.mtc_no ELSE m.mtc_no END,
                description = CASE WHEN $4 THEN u.description ELSE m.description END,
                grade = CASE WHEN $5 THEN u.grade ELSE m.grade END,
                spec = CASE WHEN $6 THEN u.spec ELSE m.spec END,
                size = CASE WHEN $7 THEN u.size ELSE m.size END,
                qty = CASE WHEN $8 THEN u.qty ELSE m.qty END,
                unit = CASE WHEN $9 THEN u.unit ELSE m.unit END,
                received_date = CASE WHEN $10 THEN u.received_date ELSE m.received_date END,
                location = CASE WHEN $11 THEN u.location ELSE m.location END,
                extra_json = m.extra_json || u.extra_json,
                updated_at = now(), updated_by = $1, version = m.version + 1
             FROM (VALUES ",
        );
        for index in 0..chunk.len() {
            if index > 0 {
                sql.push_str(", ");
            }
            let base = 12 + index * 11;
            sql.push_str(&format!(
                "(${base}, ${}, ${}, ${}, ${}, ${}, ${}::numeric, ${}, ${}::date, ${}, ${}::jsonb)",
                base + 1,
                base + 2,
                base + 3,
                base + 4,
                base + 5,
                base + 6,
                base + 7,
                base + 8,
                base + 9,
                base + 10
            ));
        }
        sql.push_str(
            ") AS u(heat_no, mtc_no, description, grade, spec, size, qty, unit, received_date,
                   location, extra_json)
             WHERE m.project_id = $2 AND m.heat_no = u.heat_no::citext AND m.deleted_at IS NULL
             RETURNING to_jsonb(m)::text AS doc",
        );
        let mut query = crate::db::query(&sql).bind(user.id).bind(project_id);
        for flag in flags {
            query = query.bind(flag);
        }
        for row in chunk {
            query = query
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
                .bind(json!(row.extra));
        }
        let rows = query.fetch_all(&mut *tx).await?;
        for row in rows {
            let doc: Value = {
                let text: String = row.get("doc");
                serde_json::from_str(&text).map_err(|_| {
                    ApiError::new_internal("The written heat could not be read for audit.")
                })?
            };
            let id = doc.get("id").and_then(Value::as_i64).unwrap_or_default();
            audit_import(
                &mut tx,
                user.org_id,
                "material",
                &id.to_string(),
                "update",
                &doc,
                user.id,
            )
            .await?;
            updated += 1;
        }

        // 2. INSERT heats that did not exist; existing rows were already updated.
        let mut sql = String::from(
            "INSERT INTO material_item (
                project_id, heat_no, mtc_no, description, grade, spec, size, qty, unit,
                received_date, location, extra_json, created_by, updated_by)
             SELECT $1, u.heat_no::citext, u.mtc_no, u.description, u.grade, u.spec,
                    u.size, u.qty, u.unit, u.received_date, u.location, u.extra_json, $2, $2
             FROM (VALUES ",
        );
        for index in 0..chunk.len() {
            if index > 0 {
                sql.push_str(", ");
            }
            let base = 3 + index * 11;
            sql.push_str(&format!(
                "(${base}, ${}, ${}, ${}, ${}, ${}, ${}::numeric, ${}, ${}::date, ${}, ${}::jsonb)",
                base + 1,
                base + 2,
                base + 3,
                base + 4,
                base + 5,
                base + 6,
                base + 7,
                base + 8,
                base + 9,
                base + 10
            ));
        }
        sql.push_str(
            ") AS u(heat_no, mtc_no, description, grade, spec, size, qty, unit, received_date,
                   location, extra_json)
             ON CONFLICT (project_id, heat_no) WHERE deleted_at IS NULL DO NOTHING
             RETURNING to_jsonb(material_item)::text AS doc",
        );
        let mut query = crate::db::query(&sql).bind(project_id).bind(user.id);
        for row in chunk {
            query = query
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
                .bind(json!(row.extra));
        }
        let rows = query.fetch_all(&mut *tx).await?;
        for row in rows {
            let doc: Value = {
                let text: String = row.get("doc");
                serde_json::from_str(&text).map_err(|_| {
                    ApiError::new_internal("The written heat could not be read for audit.")
                })?
            };
            let id = doc.get("id").and_then(Value::as_i64).unwrap_or_default();
            audit_import(
                &mut tx,
                user.org_id,
                "material",
                &id.to_string(),
                "create",
                &doc,
                user.id,
            )
            .await?;
            created += 1;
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
    let present = |name: &str| result.present_fields.iter().any(|field| field == name);
    let has_title = present("title");
    let has_discipline = present("discipline");
    let has_issue = present("issueDate");
    let has_received = present("receivedDate");
    let has_notes = present("notes");
    let mut created = 0i32;
    let mut updated = 0i32;

    for chunk in result.rows.chunks(200) {
        // 1. UPDATE existing drawings, preserving columns the file omits.
        let mut sql = String::from(
            "UPDATE drawing d SET
                title = CASE WHEN u.has_title THEN u.title ELSE d.title END,
                discipline = CASE WHEN u.has_discipline THEN u.discipline ELSE d.discipline END,
                status = CASE WHEN u.has_status THEN u.status ELSE d.status END,
                issue_date = CASE WHEN u.has_issue THEN u.issue_date ELSE d.issue_date END,
                received_date = CASE WHEN u.has_received THEN u.received_date ELSE d.received_date END,
                notes = CASE WHEN u.has_notes THEN u.notes ELSE d.notes END,
                extra_json = d.extra_json || u.extra_json,
                updated_at = now(), updated_by = $1, version = d.version + 1
             FROM (VALUES ",
        );
        for index in 0..chunk.len() {
            if index > 0 {
                sql.push_str(", ");
            }
            let base = 3 + index * 15;
            sql.push_str(&format!(
                "(${base}, ${}, ${}, ${}, ${}, ${}::date, ${}::date, ${}, ${}::jsonb, ${}, ${}, ${}, ${}, ${}, ${})",
                base + 1,
                base + 2,
                base + 3,
                base + 4,
                base + 5,
                base + 6,
                base + 7,
                base + 8,
                base + 9,
                base + 10,
                base + 11,
                base + 12,
                base + 13,
                base + 14
            ));
        }
        sql.push_str(
            ") AS u(number, revision, title, discipline, status, issue_date, received_date,
                   notes, extra_json, has_title, has_discipline, has_status, has_issue,
                   has_received, has_notes)
             WHERE d.project_id = $2 AND d.number = u.number::citext
               AND d.revision = u.revision::citext AND d.deleted_at IS NULL
             RETURNING to_jsonb(d)::text AS doc",
        );
        let mut query = crate::db::query(&sql).bind(user.id).bind(project_id);
        for row in chunk {
            query = query
                .bind(&row.number)
                .bind(&row.revision)
                .bind(row.title.as_deref())
                .bind(row.discipline.as_deref())
                .bind(
                    row.status
                        .as_deref()
                        .unwrap_or(wms_core::registers::DRAWING_STATUS_CURRENT),
                )
                .bind(row.issue_date)
                .bind(row.received_date)
                .bind(row.notes.as_deref())
                .bind(json!(row.extra))
                .bind(has_title)
                .bind(has_discipline)
                .bind(row.status.is_some())
                .bind(has_issue)
                .bind(has_received)
                .bind(has_notes);
        }
        let rows = query.fetch_all(&mut *tx).await?;
        for row in rows {
            let doc: Value = {
                let text: String = row.get("doc");
                serde_json::from_str(&text).map_err(|_| {
                    ApiError::new_internal("The written drawing could not be read for audit.")
                })?
            };
            let id = doc.get("id").and_then(Value::as_i64).unwrap_or_default();
            audit_import(
                &mut tx,
                user.org_id,
                "drawing",
                &id.to_string(),
                "update",
                &doc,
                user.id,
            )
            .await?;
            updated += 1;
        }

        // 2. INSERT drawings that did not exist.
        let mut sql = String::from(
            "INSERT INTO drawing (
                project_id, number, revision, title, discipline, status, issue_date,
                received_date, notes, extra_json, created_by, updated_by)
             SELECT $1, u.number::citext, u.revision::citext, u.title, u.discipline, u.status,
                    u.issue_date, u.received_date, u.notes, u.extra_json, $2, $2
             FROM (VALUES ",
        );
        for index in 0..chunk.len() {
            if index > 0 {
                sql.push_str(", ");
            }
            let base = 3 + index * 15;
            sql.push_str(&format!(
                "(${base}, ${}, ${}, ${}, ${}, ${}::date, ${}::date, ${}, ${}::jsonb, ${}, ${}, ${}, ${}, ${}, ${})",
                base + 1,
                base + 2,
                base + 3,
                base + 4,
                base + 5,
                base + 6,
                base + 7,
                base + 8,
                base + 9,
                base + 10,
                base + 11,
                base + 12,
                base + 13,
                base + 14
            ));
        }
        sql.push_str(
            ") AS u(number, revision, title, discipline, status, issue_date, received_date,
                   notes, extra_json, has_title, has_discipline, has_status, has_issue,
                   has_received, has_notes)
             ON CONFLICT (project_id, number, revision) WHERE deleted_at IS NULL DO NOTHING
             RETURNING to_jsonb(drawing)::text AS doc",
        );
        let mut query = crate::db::query(&sql).bind(project_id).bind(user.id);
        for row in chunk {
            query = query
                .bind(&row.number)
                .bind(&row.revision)
                .bind(row.title.as_deref())
                .bind(row.discipline.as_deref())
                .bind(
                    row.status
                        .as_deref()
                        .unwrap_or(wms_core::registers::DRAWING_STATUS_CURRENT),
                )
                .bind(row.issue_date)
                .bind(row.received_date)
                .bind(row.notes.as_deref())
                .bind(json!(row.extra))
                .bind(has_title)
                .bind(has_discipline)
                .bind(row.status.is_some())
                .bind(has_issue)
                .bind(has_received)
                .bind(has_notes);
        }
        let rows = query.fetch_all(&mut *tx).await?;
        for row in rows {
            let doc: Value = {
                let text: String = row.get("doc");
                serde_json::from_str(&text).map_err(|_| {
                    ApiError::new_internal("The written drawing could not be read for audit.")
                })?
            };
            let id = doc.get("id").and_then(Value::as_i64).unwrap_or_default();
            audit_import(
                &mut tx,
                user.org_id,
                "drawing",
                &id.to_string(),
                "create",
                &doc,
                user.id,
            )
            .await?;
            created += 1;
        }
    }
    tx.commit().await?;
    Ok(import_report(created, updated, result.warnings))
}
