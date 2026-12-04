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

        let existing: Option<i64> = crate::db::query_scalar(
            "SELECT id FROM certificate WHERE org_id = $1 AND welder_id = $2
               AND code = $3 AND deleted_at IS NULL LIMIT 1",
        )
        .bind(user.org_id)
        .bind(welder_id)
        .bind(&row.code)
        .fetch_optional(&mut *tx)
        .await?;

        let action = if existing.is_some() {
            "update"
        } else {
            "create"
        };
        let written = if let Some(id) = existing {
            crate::db::query(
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
            .bind(&row.origin)
            .bind(present.iter().any(|field| field == "qualifiedPosition"))
            .bind(row.qualified_position.as_deref())
            .bind(present.iter().any(|field| field == "note"))
            .bind(row.note.as_deref())
            .bind(user.id)
            .bind(id)
            .bind(user.org_id)
            .fetch_one(&mut *tx)
            .await?
        } else {
            crate::db::query(
                "INSERT INTO certificate (
                    org_id, welder_id, discipline, process, \"position\", code, base_metal, od_range,
                    thickness_range, backing, consumable_range, date_of_test, valid_until, expiry_date,
                    issuer_cert_no, wqt_ref, issued_in_project, origin, qualified_position, note,
                    created_by, updated_by)
                 VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19,$20,$21,$21)
                 RETURNING id, to_jsonb(certificate)::text AS doc",
            )
            .bind(user.org_id)
            .bind(welder_id)
            .bind(&row.discipline)
            .bind(&row.process)
            .bind(&row.position)
            .bind(&row.code)
            .bind(row.base_metal.as_deref())
            .bind(row.od_range.as_deref())
            .bind(row.thickness_range.as_deref())
            .bind(row.backing.as_deref())
            .bind(row.consumable_range.as_deref())
            .bind(row.date_of_test)
            .bind(row.valid_until)
            .bind(row.expiry_date)
            .bind(row.issuer_cert_no.as_deref())
            .bind(row.wqt_ref.as_deref())
            .bind(row.issued_in_project.as_deref())
            .bind(&row.origin)
            .bind(row.qualified_position.as_deref())
            .bind(row.note.as_deref())
            .bind(user.id)
            .fetch_one(&mut *tx)
            .await?
        };
        let id: i64 = written.get("id");
        let doc: Value = {
            let text: String = written.get("doc");
            serde_json::from_str(&text).map_err(|_| {
                ApiError::new_internal("The written certificate could not be read for audit.")
            })?
        };
        audit_import(&mut tx, user.org_id, &id.to_string(), action, &doc, user.id).await?;
        if action == "create" {
            created += 1;
        } else {
            updated += 1;
        }
    }
    tx.commit().await?;
    Ok(import_report(created, updated, result.warnings))
}
