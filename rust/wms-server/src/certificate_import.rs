//! Certificate register imports.
//!
//! <para>`(welder, code)` has no database index — the .NET service looks for an
//! existing row inside the transaction and updates it, otherwise inserts. The
//! welder cell is a NAME, resolved against the roster in the caller's org; a
//! missing or ambiguous name is a row error, never a guess.</para>

use serde_json::{Value, json};

use crate::db::{PgPool, Row};
use crate::error::{ApiError, ApiResult};
use wms_core::imports::{CertificateImportRow, ParseResult};

use crate::register_import::import_failed;

fn import_report(created: i32, updated: i32, warnings: Vec<String>) -> Value {
    json!({
        "rowCount": created + updated,
        "created": created,
        "updated": updated,
        "warnings": warnings,
    })
}

async fn audit_import(
    tx: &mut crate::db::Transaction<'_, crate::db::Postgres>,
    org_id: i64,
    entity_id: &str,
    action: &str,
    after: &Value,
    user_id: i64,
) -> ApiResult<()> {
    let documents = crate::audit::for_row(
        "certificate",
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
            entity: "certificate",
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

/// Commit one certificate workbook transactionally.
pub async fn import_certificates(
    pool: &PgPool,
    result: ParseResult<CertificateImportRow>,
    user: &crate::auth::CurrentUser,
) -> ApiResult<Value> {
    // PeopleService.RequireCompanyPermission(ManagePeople) in .NET: an Operator
    // may maintain one certificate through a welder, but importing the whole
    // qualification register is an Admin verb.
    crate::registers_write::ensure_manage_people(user)?;
    import_failed(&result)?;
    let mut tx = pool.begin().await?;
    let mut created = 0i32;
    let mut pending: Vec<PendingCertificate> = Vec::new();
    let mut updated = 0i32;
    let present = &result.present_fields;

    for row in &result.rows {
        // Resolve the holder by the canonical name the roster stores, not by
        // raw text: "Nguyễn Văn A" and "nguyen van a" are one person.
        let mut holders: Vec<(i64, String)> = Vec::new();
        let candidates = crate::db::query(
            "SELECT id, name FROM welder WHERE org_id = $1 AND deleted_at IS NULL",
        )
        .bind(user.org_id)
        .fetch_all(&mut *tx)
        .await?;
        for candidate in candidates {
            let id: i64 = candidate.get("id");
            let name: String = candidate.get("name");
            // PeopleService.ImportCertificates matches the roster name with
            // StringComparer.OrdinalIgnoreCase - NO diacritic folding. Using
            // the canonical stored name here refused the .NET template row
            // "Nguyen Van A" against the very welder it was exported from.
            if name.eq_ignore_ascii_case(&row.welder) {
                holders.push((id, name));
            }
        }
        if holders.len() != 1 {
            tx.rollback().await.ok();
            let mut rows = std::collections::BTreeMap::new();
            rows.insert(
                row.source_row.to_string(),
                if holders.is_empty() {
                    format!(
                        "Welder '{}' is not in the roster. Check the spelling or add the welder first.",
                        row.welder
                    )
                } else {
                    format!(
                        "'{}' matches {} welders — the roster must name people unambiguously.",
                        row.welder,
                        holders.len()
                    )
                },
            );
            return Err(ApiError::import_failed(
                "The certificate file was refused; fix the named rows and import again.",
                rows,
            ));
        }
        let welder_id = holders[0].0;

        let existing: Option<(i64, String)> = crate::db::query_as(
            "SELECT id, origin FROM certificate WHERE org_id = $1 AND welder_id = $2
               AND code = $3 AND deleted_at IS NULL LIMIT 1 FOR UPDATE",
        )
        .bind(user.org_id)
        .bind(welder_id)
        .bind(&row.code)
        .fetch_optional(&mut *tx)
        .await?;

        let origin = row
            .origin
            .as_deref()
            .or_else(|| existing.as_ref().map(|(_, origin)| origin.as_str()))
            .unwrap_or(wms_core::registers::ORIGIN_DEFAULT);
        if let Some(problem) = wms_core::registers::cert_valid_until_problem(
            row.date_of_test,
            row.valid_until,
            Some(origin),
        ) {
            return Err(ApiError::import_failed(
                "The certificate file was refused; fix the named rows and import again.",
                std::collections::BTreeMap::from([(row.source_row.to_string(), problem)]),
            ));
        }

        if let Some((id, _)) = &existing {
            let written = crate::db::query(
                "UPDATE certificate SET
                    discipline = $1, process = $2, \"position\" = $3,
                    base_metal = CASE WHEN $4 THEN $5 ELSE base_metal END,
                    od_range = CASE WHEN $6 THEN $7 ELSE od_range END,
                    thickness_range = CASE WHEN $8 THEN $9 ELSE thickness_range END,
                    backing = CASE WHEN $10 THEN $11 ELSE backing END,
                    consumable_range = CASE WHEN $12 THEN $13 ELSE consumable_range END,
                    date_of_test = $14, valid_until = $15,
                    expiry_date = CASE WHEN $16 THEN $17 ELSE expiry_date END,
                    issuer_cert_no = CASE WHEN $18 THEN $19 ELSE issuer_cert_no END,
                    wqt_ref = CASE WHEN $20 THEN $21 ELSE wqt_ref END,
                    issued_in_project = CASE WHEN $22 THEN $23 ELSE issued_in_project END,
                    origin = $24,
                    qualified_position = CASE WHEN $25 THEN $26 ELSE qualified_position END,
                    note = CASE WHEN $27 THEN $28 ELSE note END,
                    updated_at = now(), updated_by = $29, version = certificate.version + 1
                 WHERE id = $30 AND org_id = $31
                 RETURNING to_jsonb(certificate)::text AS doc",
            )
            .bind(&row.discipline)
            .bind(&row.process)
            .bind(&row.position)
            .bind(present.iter().any(|field| field == "baseMetal"))
            .bind(row.base_metal.as_deref())
            .bind(present.iter().any(|field| field == "odRange"))
            .bind(row.od_range.as_deref())
            .bind(present.iter().any(|field| field == "thicknessRange"))
            .bind(row.thickness_range.as_deref())
            .bind(present.iter().any(|field| field == "backing"))
            .bind(row.backing.as_deref())
            .bind(present.iter().any(|field| field == "consumableRange"))
            .bind(row.consumable_range.as_deref())
            .bind(row.date_of_test)
            .bind(row.valid_until)
            .bind(present.iter().any(|field| field == "expiryDate"))
            .bind(row.expiry_date)
            .bind(present.iter().any(|field| field == "issuerCertNo"))
            .bind(row.issuer_cert_no.as_deref())
            .bind(present.iter().any(|field| field == "wqtRef"))
            .bind(row.wqt_ref.as_deref())
            .bind(present.iter().any(|field| field == "issuedInProject"))
            .bind(row.issued_in_project.as_deref())
            .bind(origin)
            .bind(present.iter().any(|field| field == "qualifiedPosition"))
            .bind(row.qualified_position.as_deref())
            .bind(present.iter().any(|field| field == "note"))
            .bind(row.note.as_deref())
            .bind(user.id)
            .bind(id)
            .bind(user.org_id)
            .fetch_one(&mut *tx)
            .await?;
            let doc: Value = {
                let text: String = written.get("doc");
                serde_json::from_str(&text).map_err(|_| {
                    ApiError::new_internal("The written certificate could not be read for audit.")
                })?
            };
            audit_import(
                &mut tx,
                user.org_id,
                &id.to_string(),
                "update",
                &doc,
                user.id,
            )
            .await?;
            updated += 1;
            continue;
        }

        pending.push(PendingCertificate {
            welder_id,
            discipline: row.discipline.clone(),
            process: row.process.clone(),
            position: row.position.clone(),
            code: row.code.clone(),
            base_metal: row.base_metal.clone(),
            od_range: row.od_range.clone(),
            thickness_range: row.thickness_range.clone(),
            backing: row.backing.clone(),
            consumable_range: row.consumable_range.clone(),
            date_of_test: row.date_of_test,
            valid_until: row.valid_until,
            expiry_date: row.expiry_date,
            issuer_cert_no: row.issuer_cert_no.clone(),
            wqt_ref: row.wqt_ref.clone(),
            issued_in_project: row.issued_in_project.clone(),
            origin: origin.to_string(),
            qualified_position: row.qualified_position.clone(),
            note: row.note.clone(),
        });
    }

    // New certificates are plain inserts: one multi-row VALUES per 200 rows.
    for chunk in pending.chunks(200) {
        let mut sql = String::from(
            "INSERT INTO certificate (
                org_id, welder_id, discipline, process, \"position\", code, base_metal, od_range,
                thickness_range, backing, consumable_range, date_of_test, valid_until, expiry_date,
                issuer_cert_no, wqt_ref, issued_in_project, origin, qualified_position, note,
                created_by, updated_by) VALUES ",
        );
        for index in 0..chunk.len() {
            if index > 0 {
                sql.push_str(", ");
            }
            let base = index * 22 + 1;
            sql.push_str(&format!(
                "(${base}, ${}, ${}, ${}, ${}, ${}, ${}, ${}, ${}, ${}, ${}, ${}::date, ${}::date, ${}::date, ${}, ${}, ${}, ${}, ${}, ${}, ${}, ${})",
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
                base + 14,
                base + 15,
                base + 16,
                base + 17,
                base + 18,
                base + 19,
                base + 20,
                base + 21
            ));
        }
        sql.push_str(" RETURNING id, to_jsonb(certificate)::text AS doc");
        let mut query = crate::db::query(&sql);
        for item in chunk {
            query = query
                .bind(user.org_id)
                .bind(item.welder_id)
                .bind(&item.discipline)
                .bind(&item.process)
                .bind(&item.position)
                .bind(&item.code)
                .bind(item.base_metal.as_deref())
                .bind(item.od_range.as_deref())
                .bind(item.thickness_range.as_deref())
                .bind(item.backing.as_deref())
                .bind(item.consumable_range.as_deref())
                .bind(item.date_of_test)
                .bind(item.valid_until)
                .bind(item.expiry_date)
                .bind(item.issuer_cert_no.as_deref())
                .bind(item.wqt_ref.as_deref())
                .bind(item.issued_in_project.as_deref())
                .bind(&item.origin)
                .bind(item.qualified_position.as_deref())
                .bind(item.note.as_deref())
                .bind(user.id)
                .bind(user.id);
        }
        for row in query.fetch_all(&mut *tx).await? {
            let id: i64 = row.get("id");
            let doc: Value = {
                let text: String = row.get("doc");
                serde_json::from_str(&text).map_err(|_| {
                    ApiError::new_internal("The written certificate could not be read for audit.")
                })?
            };
            audit_import(
                &mut tx,
                user.org_id,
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

/// One new certificate waiting for the chunked insert.
struct PendingCertificate {
    welder_id: i64,
    discipline: String,
    process: String,
    position: String,
    code: String,
    base_metal: Option<String>,
    od_range: Option<String>,
    thickness_range: Option<String>,
    backing: Option<String>,
    consumable_range: Option<String>,
    date_of_test: chrono::NaiveDate,
    valid_until: chrono::NaiveDate,
    expiry_date: Option<chrono::NaiveDate>,
    issuer_cert_no: Option<String>,
    wqt_ref: Option<String>,
    issued_in_project: Option<String>,
    origin: String,
    qualified_position: Option<String>,
    note: Option<String>,
}
