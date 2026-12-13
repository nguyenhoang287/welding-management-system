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
/// Whole-file WPS import: one row is one revision of one WPS head.
///
/// <para>The head is created on demand by its WPS number. That number is
/// unique across the company (legacy numbers embed the project code), so a
/// number already owned by ANOTHER project refuses the row instead of hanging
/// this project's revision on a stranger's head.</para>
///
/// <para>The UPDATE is built from the columns the file actually carried, so a
/// workbook that edits the process does not blank the heat treatment text. A
/// row is written one at a time inside the single file transaction because the
/// head must exist (and its id be known) before its revision can be written;
/// the all-or-nothing rule is what matters, and it holds.</para>
pub async fn import_wps(
    pool: &PgPool,
    project_id: i64,
    result: ParseResult<wms_core::imports::WpsImportRow>,
    user: &crate::auth::CurrentUser,
) -> ApiResult<Value> {
    import_failed(&result)?;
    let present = |name: &str| result.present_fields.iter().any(|field| field == name);
    let mut row_errors = std::collections::BTreeMap::new();
    let mut tx = pool.begin().await?;
    let mut created = 0i32;
    let mut updated = 0i32;

    for row in &result.rows {
        // 1. The head, by its company-wide WPS number.
        let existing_head = crate::db::query(
            "SELECT id, project_id FROM wps_document
             WHERE wps_no = $1::citext AND deleted_at IS NULL",
        )
        .bind(&row.wps_no)
        .fetch_optional(&mut *tx)
        .await?;
        let document_id: i64 = match existing_head {
            Some(head) => {
                let head_project: i64 = head.get("project_id");
                if head_project != project_id {
                    row_errors.insert(
                        row.source_row.to_string(),
                        format!("WPS {} belongs to another project.", row.wps_no),
                    );
                    continue;
                }
                let id: i64 = head.get("id");
                if present("subcontractor") {
                    crate::db::query(
                        "UPDATE wps_document
                         SET subcontractor = $2, updated_at = now(), updated_by = $3,
                             version = version + 1
                         WHERE id = $1",
                    )
                    .bind(id)
                    .bind(row.subcontractor.as_deref())
                    .bind(user.id)
                    .execute(&mut *tx)
                    .await?;
                }
                id
            }
            None => {
                let head = crate::db::query(
                    "INSERT INTO wps_document (project_id, wps_no, subcontractor, created_by, updated_by)
                     VALUES ($1, $2, $3, $4, $4) RETURNING id",
                )
                .bind(project_id)
                .bind(&row.wps_no)
                .bind(row.subcontractor.as_deref())
                .bind(user.id)
                .fetch_one(&mut *tx)
                .await?;
                head.get("id")
            }
        };

        // 2. The revision on that head.
        let existing_revision = crate::db::query(
            "SELECT id, status, title, issued_date, approval_date, effective_date
             FROM wps_revision
             WHERE wps_document_id = $1 AND revision = $2::citext AND deleted_at IS NULL
             FOR UPDATE",
        )
        .bind(document_id)
        .bind(&row.revision)
        .fetch_optional(&mut *tx)
        .await?;

        if let Some(existing) = existing_revision {
            let status: String = existing.get("status");
            let revision_id: i64 = existing.get("id");
            if !wms_core::wps::can_edit(&status) {
                row_errors.insert(
                    row.source_row.to_string(),
                    format!(
                        "Revision {} is {status} and read-only; add a new revision instead.",
                        row.revision
                    ),
                );
                continue;
            }

            let old_title: String = existing.get("title");
            let merged_date = |field: &str, column: &str, uploaded| {
                if present(field) {
                    uploaded
                } else {
                    existing.get(column)
                }
            };
            let errors = wms_core::wps::revision_validate(wms_core::wps::WpsRevisionFields {
                revision: Some(&row.revision),
                title: if present("title") {
                    row.title.as_deref()
                } else {
                    Some(&old_title)
                },
                status: row.status.as_deref().or(Some(&status)),
                issued_date: merged_date("issuedDate", "issued_date", row.issued_date),
                approval_date: merged_date("approvalDate", "approval_date", row.approval_date),
                effective_date: merged_date("effectiveDate", "effective_date", row.effective_date),
            });
            if !errors.is_empty() {
                row_errors.insert(
                    row.source_row.to_string(),
                    errors.into_values().collect::<Vec<_>>().join(" "),
                );
                continue;
            }

            let mut assignments: Vec<String> = Vec::new();
            let mut binds: Vec<Option<String>> = Vec::new();
            let mut push = |column: &str, value: Option<String>, cast: &str| {
                binds.push(value);
                assignments.push(format!("{column} = ${}::{cast}", binds.len() + 2));
            };
            if present("title") {
                match &row.title {
                    Some(title) => push("title", Some(title.clone()), "text"),
                    None => {
                        row_errors.insert(
                            row.source_row.to_string(),
                            "Title cannot be cleared on an existing revision.".into(),
                        );
                        continue;
                    }
                }
            }
            if present("discipline") {
                push("discipline", row.discipline.clone(), "citext");
            }
            if present("standardCode") {
                push("standard_code", row.standard_code.clone(), "text");
            }
            if present("process") {
                push("process", row.process.clone(), "citext");
            }
            if present("position") {
                push("position", row.position.clone(), "text");
            }
            if present("jointType") {
                push("joint_type", row.joint_type.clone(), "text");
            }
            if present("baseMaterial") {
                push("base_material", row.base_material.clone(), "text");
            }
            if present("pNo") {
                push("p_no", row.p_no.clone(), "text");
            }
            if present("groupNo") {
                push("group_no", row.group_no.clone(), "text");
            }
            if present("thicknessRange") {
                push("thickness_range", row.thickness_range.clone(), "text");
            }
            if present("odRange") {
                push("od_range", row.od_range.clone(), "text");
            }
            if present("backing") {
                push("backing", row.backing.clone(), "text");
            }
            if present("consumableRange") {
                push("consumable_range", row.consumable_range.clone(), "text");
            }
            if present("preheat") {
                push("preheat", row.preheat.clone(), "text");
            }
            if present("interpassTemperature") {
                push(
                    "interpass_temperature",
                    row.interpass_temperature.clone(),
                    "text",
                );
            }
            if present("pwht") {
                push("pwht", row.pwht.clone(), "text");
            }
            if present("shieldingGas") {
                push("shielding_gas", row.shielding_gas.clone(), "text");
            }
            if present("issuedDate") {
                push(
                    "issued_date",
                    row.issued_date.map(|date| date.to_string()),
                    "date",
                );
            }
            if present("approvalDate") {
                push(
                    "approval_date",
                    row.approval_date.map(|date| date.to_string()),
                    "date",
                );
            }
            if present("effectiveDate") {
                push(
                    "effective_date",
                    row.effective_date.map(|date| date.to_string()),
                    "date",
                );
            }
            if present("issuer") {
                push("issuer", row.issuer.clone(), "text");
            }
            if present("approver") {
                push("approver", row.approver.clone(), "text");
            }
            if present("remark") {
                push("notes", row.remark.clone(), "text");
            }
            // An empty Status cell means "no change"; status is NOT NULL.
            if present("status") && row.status.is_some() {
                push("status", row.status.clone(), "text");
            }

            let doc = if assignments.is_empty() {
                crate::db::query(
                    "SELECT to_jsonb(t)::text AS doc FROM wps_revision t WHERE t.id = $1",
                )
                .bind(revision_id)
                .fetch_one(&mut *tx)
                .await?
            } else {
                let sql = format!(
                    "UPDATE wps_revision SET {}, updated_at = now(), updated_by = $2,
                         version = version + 1
                     WHERE id = $1
                     RETURNING to_jsonb(wps_revision)::text AS doc",
                    assignments.join(", ")
                );
                let mut query = crate::db::query(&sql).bind(revision_id).bind(user.id);
                for value in binds {
                    query = query.bind(value);
                }
                query.fetch_one(&mut *tx).await?
            };
            let text: String = doc.get("doc");
            let after: Value = serde_json::from_str(&text).map_err(|_| {
                ApiError::new_internal("The written WPS revision could not be read for audit.")
            })?;
            let id = after
                .get("id")
                .and_then(Value::as_i64)
                .unwrap_or(revision_id);
            audit_import(
                &mut tx,
                user.org_id,
                "wps_revision",
                &id.to_string(),
                "update",
                &after,
                user.id,
            )
            .await?;
            updated += 1;
        } else {
            let title = row.title.clone().filter(|title| !title.trim().is_empty());
            let Some(title) = title else {
                row_errors.insert(
                    row.source_row.to_string(),
                    "A title is required to create a new revision.".into(),
                );
                continue;
            };
            let errors = wms_core::wps::revision_validate(wms_core::wps::WpsRevisionFields {
                revision: Some(&row.revision),
                title: Some(&title),
                status: row.status.as_deref(),
                issued_date: row.issued_date,
                approval_date: row.approval_date,
                effective_date: row.effective_date,
            });
            if !errors.is_empty() {
                row_errors.insert(
                    row.source_row.to_string(),
                    errors.into_values().collect::<Vec<_>>().join(" "),
                );
                continue;
            }
            let doc = crate::db::query(
                "INSERT INTO wps_revision
                    (project_id, wps_document_id, revision, title, discipline, standard_code,
                     process, position, joint_type, base_material, p_no, group_no,
                     thickness_range, od_range, backing, consumable_range, preheat,
                     interpass_temperature, pwht, shielding_gas, issued_date, approval_date,
                     effective_date, issuer, approver, notes, status, created_by, updated_by)
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14,
                         $15, $16, $17, $18, $19, $20, $21::date, $22::date, $23::date,
                         $24, $25, $26, $27, $28, $28)
                 RETURNING to_jsonb(wps_revision)::text AS doc",
            )
            .bind(project_id)
            .bind(document_id)
            .bind(&row.revision)
            .bind(&title)
            .bind(row.discipline.as_deref())
            .bind(row.standard_code.as_deref())
            .bind(row.process.as_deref())
            .bind(row.position.as_deref())
            .bind(row.joint_type.as_deref())
            .bind(row.base_material.as_deref())
            .bind(row.p_no.as_deref())
            .bind(row.group_no.as_deref())
            .bind(row.thickness_range.as_deref())
            .bind(row.od_range.as_deref())
            .bind(row.backing.as_deref())
            .bind(row.consumable_range.as_deref())
            .bind(row.preheat.as_deref())
            .bind(row.interpass_temperature.as_deref())
            .bind(row.pwht.as_deref())
            .bind(row.shielding_gas.as_deref())
            .bind(row.issued_date.map(|date| date.to_string()))
            .bind(row.approval_date.map(|date| date.to_string()))
            .bind(row.effective_date.map(|date| date.to_string()))
            .bind(row.issuer.as_deref())
            .bind(row.approver.as_deref())
            .bind(row.remark.as_deref())
            .bind(
                row.status
                    .as_deref()
                    .unwrap_or(wms_core::wps::WPS_STATUS_DRAFT),
            )
            .bind(user.id)
            .fetch_one(&mut *tx)
            .await?;
            let text: String = doc.get("doc");
            let after: Value = serde_json::from_str(&text).map_err(|_| {
                ApiError::new_internal("The written WPS revision could not be read for audit.")
            })?;
            let id = after.get("id").and_then(Value::as_i64).unwrap_or_default();
            audit_import(
                &mut tx,
                user.org_id,
                "wps_revision",
                &id.to_string(),
                "create",
                &after,
                user.id,
            )
            .await?;
            created += 1;
        }
    }

    if !row_errors.is_empty() {
        tx.rollback().await.ok();
        return Err(ApiError::import_failed(
            "The file was refused; fix the named rows and import again.",
            row_errors,
        ));
    }
    tx.commit().await?;
    Ok(import_report(created, updated, result.warnings))
}
