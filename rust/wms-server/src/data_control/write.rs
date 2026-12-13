use super::*;

// ---------------------------------------------------------------------------
// Row patch
// ---------------------------------------------------------------------------

pub(crate) fn weld_column(key: &str) -> Option<&'static str> {
    Some(match key {
        "facility" => "facility_code",
        "weldType" => "weld_type",
        "weldCategory" => "structural_category",
        "revNo" => "wm_rev",
        "sheet" => "wm_sheet",
        "location" => "weld_location",
        "drawingLocation" => "drawing_location",
        "weldPosition" => "weld_position",
        "wpsNo" => "wps_no",
        "lamRate" => "utlam_percent",
        "utPercent" => "ut_percent",
        "pautPercent" => "paut_percent",
        "rtPercent" => "rt_percent",
        "mtPercent" => "mt_percent",
        "ptPercent" => "pt_percent",
        "pwhtPercent" => "pwht_percent",
        "size" => "size",
        "length" => "length_weld",
        "lengthNdt" => "length_ndt",
        "thick" => "thickness_weld",
        "lamThicknessMm" => "lam_thickness_mm",
        "consumableLotNo" => "consumable_lot_no",
        "isSubcontractor" => "is_subcontractor",
        "deck" => "deck",
        "subDeck" => "sub_deck",
        "pieceNo1" => "piece_mark_no",
        "pieceDescription1" => "piece_description",
        "pieceNo2" => "piece_mark_no02",
        "pieceDescription2" => "piece_description_no02",
        _ => return None,
    })
}

/// Cells that used to be writable through this endpoint but are not any more.
///
/// <para>QC request headers are append-only evidence (the database trigger rejects
/// any UPDATE), and an NDT request header is shared by every joint of that request —
/// editing it from one grid row silently changed all the other rows. Both are now
/// edited from their own screens, never from the per-joint grid.</para>
pub(super) fn frozen_field(key: &str) -> bool {
    matches!(
        key,
        "fitUpRequestNo"
            | "fitUpRequestDate"
            | "fitUpRemark"
            | "visualRequestNo"
            | "visualRequestDate"
            | "visualRemark"
            | "ndtRequestNo"
            | "ndtRequestDate"
            | "ndtRemark"
    )
}

pub(super) fn report_field(key: &str) -> Option<(&'static str, &'static str)> {
    Some(match key {
        "traceabilityReportNo" => ("Traceability", "report_no"),
        "summaryReportNo" => ("Summary", "report_no"),
        "summaryReportDate" => ("Summary", "report_date"),
        "summaryRemark" => ("Summary", "notes"),
        "irnReportNo" => ("IRN", "report_no"),
        "irnReportDate" => ("IRN", "report_date"),
        "hardnessReportNo" => ("Hardness", "report_no"),
        "laminationReportNo" => ("Lamination", "report_no"),
        "laminationReportDate" => ("Lamination", "report_date"),
        _ => return None,
    })
}

pub(super) fn report_key(kind: &str, field: &str) -> &'static str {
    match (kind, field) {
        ("Traceability", _) => "traceabilityReportNo",
        ("Summary", "report_no") => "summaryReportNo",
        ("Summary", "report_date") => "summaryReportDate",
        ("IRN", "report_no") => "irnReportNo",
        ("IRN", "report_date") => "irnReportDate",
        ("Hardness", _) => "hardnessReportNo",
        ("Lamination", "report_no") => "laminationReportNo",
        ("Lamination", _) => "laminationReportDate",
        _ => "values",
    }
}

pub(super) fn evidence_field(key: &str) -> bool {
    matches!(
        key,
        "fitUpReportNo"
            | "fitUpReportDate"
            | "fitUpResult"
            | "visualReportNo"
            | "visualReportDate"
            | "visualResult"
            | "visualInspector"
            | "weldingCompletedDate"
            | "qcVisualRemark"
            | "utReportNo"
            | "utResult"
            | "utReportDate"
            | "utEntryDate"
            | "pautReportNo"
            | "pautResult"
            | "pautReportDate"
            | "rtReportNo"
            | "rtResult"
            | "rtReportDate"
            | "mtReportNo"
            | "mtResult"
            | "mtReportDate"
            | "ptReportNo"
            | "ptResult"
            | "ptReportDate"
            | "mtagReportNo"
            | "mtagResult"
            | "mtagReportDate"
            | "defectId"
            | "defectLengthSize"
            | "defectLength"
            | "defectType"
            | "defectTypeLength"
            | "defectLocation"
    )
}

pub(crate) fn parse_date(text: &str) -> Option<NaiveDate> {
    let text = text.trim();
    NaiveDate::parse_from_str(text, "%d/%m/%Y")
        .ok()
        .or_else(|| NaiveDate::parse_from_str(text, "%Y-%m-%d").ok())
}

/// Apply a Data Control row patch.
///
/// <para>Only weld-map metadata and report-document numbers/dates/remarks are
/// updated in place, with a version/audit trail. QC request headers are frozen,
/// NDT request headers are edited from the Request NDT screen, and QC
/// verdict/result cells are append-only: the grid opens the QC dialog, which
/// records evidence through the normal QC endpoint.</para>
pub async fn update(
    pool: &PgPool,
    project: &ProjectRef,
    user: &CurrentUser,
    map: &PermissionMap,
    patch: &DataControlPatch,
) -> ApiResult<DataControlRowDto> {
    let mut tx = pool.begin().await?;
    apply(&mut tx, project, user, map, patch).await?;
    tx.commit().await?;
    // The handler reloads the read model for its response; drop the cache
    // BEFORE that load, because the request middleware only invalidates after
    // the response has been produced.
    crate::qc_data::invalidate_all();

    let facts = crate::qc_data::load(pool, project.id).await?;
    let joint = facts
        .get(&(patch.drawing_no.clone(), patch.joint_no.clone()))
        .ok_or_else(|| ApiError::not_found("Joint disappeared after the update."))?;
    Ok(row(joint, project.timezone))
}

/// Apply many row patches in ONE transaction and rebuild the read model ONCE.
/// This is the path the desktop paste uses; a 200-row paste must not trigger
/// 200 full-project loads.
pub async fn update_batch(
    pool: &PgPool,
    project: &ProjectRef,
    user: &CurrentUser,
    map: &PermissionMap,
    patches: &[DataControlPatch],
) -> ApiResult<Vec<DataControlRowDto>> {
    if patches.is_empty() {
        return Err(ApiError::invalid("rows", "No rows to update."));
    }
    let mut tx = pool.begin().await?;
    for patch in patches {
        apply(&mut tx, project, user, map, patch).await?;
    }
    tx.commit().await?;
    crate::qc_data::invalidate_all();

    let facts = crate::qc_data::load(pool, project.id).await?;
    patches
        .iter()
        .map(|patch| {
            facts
                .get(&(patch.drawing_no.clone(), patch.joint_no.clone()))
                .map(|joint| row(joint, project.timezone))
                .ok_or_else(|| ApiError::not_found("Joint disappeared after the update."))
        })
        .collect()
}

pub(super) async fn apply(
    tx: &mut crate::db::PgConnection,
    project: &ProjectRef,
    user: &CurrentUser,
    map: &PermissionMap,
    patch: &DataControlPatch,
) -> ApiResult<()> {
    if patch.values.is_empty() {
        return Err(ApiError::invalid("values", "No changed cells."));
    }
    let mut weld: BTreeMap<String, Option<String>> = BTreeMap::new();
    let mut reports: BTreeMap<String, BTreeMap<String, Option<String>>> = BTreeMap::new();

    for (key, value) in &patch.values {
        if let Some(column) = weld_column(key) {
            weld.insert(column.to_string(), value.clone());
            continue;
        }
        if frozen_field(key) {
            return Err(ApiError::invalid(
                key,
                "This cell is read-only. Edit it from the QC request or the NDT request screen.",
            ));
        }
        if let Some((kind, field)) = report_field(key) {
            reports
                .entry(kind.to_string())
                .or_default()
                .insert(field.to_string(), value.clone());
            continue;
        }
        if evidence_field(key) {
            return Err(ApiError::invalid(
                key,
                "Open the QC result dialog to append this evidence; the ledger is append-only.",
            ));
        }
        return Err(ApiError::invalid(
            key,
            "This column is derived; edit its source instead.",
        ));
    }

    let needs_weld = !weld.is_empty();
    let needs_quality = !reports.is_empty();
    if !needs_weld && !needs_quality {
        return Err(ApiError::invalid("values", "No editable cells."));
    }
    if needs_weld {
        crate::permission_gate::ensure(user, map, &project.code, crate::permissions::WELDMAP_EDIT)?;
    }
    if needs_quality {
        crate::permission_gate::ensure(user, map, &project.code, crate::permissions::QUALITY_EDIT)?;
    }

    let weld_row = crate::db::query(
        "SELECT id, version
         FROM weld_map_row
         WHERE project_id = $1 AND weld_map_drawing_no = $2::citext AND joint_no = $3::citext
         ORDER BY id DESC LIMIT 1",
    )
    .bind(project.id)
    .bind(&patch.drawing_no)
    .bind(&patch.joint_no)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(weld_row) = weld_row else {
        return Err(ApiError::not_found("Joint not found in the weld map."));
    };
    let weld_map_id: i64 = weld_row.get("id");
    let current_version: i32 = weld_row.get("version");
    if needs_weld && current_version != patch.version {
        return Err(ApiError::conflict(
            "This row was changed by somebody else while you were editing it.",
            ConflictBody {
                resource: "data_control".into(),
                id: weld_map_id,
                expected_version: patch.version,
                current_version,
                changed_by: None,
                changed_at: None,
                changed_fields: weld.keys().cloned().collect(),
                current: None,
            },
        ));
    }

    let before_doc: Option<serde_json::Value> = if needs_weld {
        crate::db::query("SELECT to_jsonb(m) AS doc FROM weld_map_row m WHERE id = $1")
            .bind(weld_map_id)
            .fetch_optional(&mut *tx)
            .await?
            .map(|row| row.get::<serde_json::Value, _>("doc"))
    } else {
        None
    };
    if needs_weld {
        let updated =
            update_weld_map(tx, project.id, weld_map_id, current_version, &weld, user).await?;
        if !updated {
            return Err(ApiError::conflict(
                "This row was changed by somebody else while you were editing it.",
                ConflictBody {
                    resource: "data_control".into(),
                    id: weld_map_id,
                    expected_version: patch.version,
                    current_version,
                    changed_by: None,
                    changed_at: None,
                    changed_fields: weld.keys().cloned().collect(),
                    current: None,
                },
            ));
        }
    }
    for (kind, fields) in &reports {
        upsert_report(
            tx,
            project.id,
            &patch.drawing_no,
            &patch.joint_no,
            kind,
            fields,
            user,
        )
        .await?;
    }

    let after = serde_json::json!({
        "drawingNo": patch.drawing_no,
        "jointNo": patch.joint_no,
        "values": patch.values,
    });
    let entity_id = format!("{}/{}", patch.drawing_no, patch.joint_no);
    // One operation id ties the before/after document to the replay-safe batch
    // the desktop sent, so two audit rows from one paste can be grouped.
    let operation_id = crate::materials::new_operation_id();
    crate::audit::record(
        tx,
        crate::audit::AuditRecord {
            org_id: user.org_id,
            project_id: Some(project.id),
            operation_id: Some(&operation_id),
            entity: "data_control",
            entity_id: Some(&entity_id),
            action: "Update",
            before: before_doc.clone(),
            after: Some(after.clone()),
            diff: serde_json::json!({ "before": before_doc, "after": after }),
            actor_id: Some(user.id),
        },
    )
    .await?;
    Ok(())
}
pub(super) async fn update_weld_map(
    tx: &mut crate::db::PgConnection,
    project_id: i64,
    id: i64,
    version: i32,
    fields: &BTreeMap<String, Option<String>>,
    user: &CurrentUser,
) -> ApiResult<bool> {
    let mut assignments = Vec::new();
    let mut values: Vec<Option<String>> = Vec::new();
    let mut index = 1;
    for (column, value) in fields {
        assignments.push(format!("{column} = ${index}"));
        values.push(value.clone());
        index += 1;
    }
    assignments.push("version = version + 1".to_string());
    assignments.push("updated_at = now()".to_string());
    assignments.push(format!("updated_by = ${index}"));
    let id_index = index + 1;
    let version_index = index + 2;
    let project_index = index + 3;
    let sql = format!(
        "UPDATE weld_map_row SET {} WHERE id = ${id_index} AND version = ${version_index} AND project_id = ${project_index} RETURNING id",
        assignments.join(", ")
    );
    let mut query = crate::db::query(&sql);
    for value in values {
        query = query.bind(value);
    }
    let updated = query
        .bind(user.id)
        .bind(id)
        .bind(version)
        .bind(project_id)
        .fetch_optional(&mut *tx)
        .await?;
    Ok(updated.is_some())
}

pub(crate) async fn upsert_report(
    tx: &mut crate::db::PgConnection,
    project_id: i64,
    drawing: &str,
    joint: &str,
    kind: &str,
    fields: &BTreeMap<String, Option<String>>,
    user: &CurrentUser,
) -> ApiResult<()> {
    // Read the current link BEFORE touching it. A patch carrying only a date or a
    // remark must not silently drop the report document this joint is linked to.
    let current = crate::db::query(
        "SELECT d.report_no
         FROM report_document_joint l
         JOIN report_document d ON d.id = l.report_id
         WHERE l.project_id = $1 AND l.weld_map_drawing_no = $2::citext
           AND l.joint_no = $3::citext AND d.kind = $4
         ORDER BY d.id DESC LIMIT 1",
    )
    .bind(project_id)
    .bind(drawing)
    .bind(joint)
    .bind(kind)
    .fetch_optional(&mut *tx)
    .await?;

    let carried_no = fields.get("report_no");
    let report_no = match carried_no {
        Some(Some(text)) if !text.trim().is_empty() => Some(text.trim().to_string()),
        Some(_) => None, // an explicit blank clears the cell
        None => current
            .as_ref()
            .map(|row| row.get::<String, _>("report_no")),
    };
    let Some(report_no) = report_no else {
        if carried_no.is_some() {
            crate::db::query(
                "DELETE FROM report_document_joint l
                 USING report_document d
                 WHERE l.report_id = d.id AND l.project_id = $1
                   AND l.weld_map_drawing_no = $2::citext AND l.joint_no = $3::citext
                   AND d.kind = $4",
            )
            .bind(project_id)
            .bind(drawing)
            .bind(joint)
            .bind(kind)
            .execute(&mut *tx)
            .await?;
        }
        return Ok(());
    };

    let report_date = match fields.get("report_date") {
        None => None,
        Some(Some(text)) if text.trim().is_empty() => None,
        Some(Some(text)) => Some(parse_date(text).ok_or_else(|| {
            ApiError::invalid(report_key(kind, "report_date"), "Use dd/MM/yyyy.")
        })?),
        Some(None) => None,
    };
    let notes = fields.get("notes").cloned().flatten();
    let has_date = fields.contains_key("report_date");
    let has_notes = fields.contains_key("notes");

    let id = crate::db::query(
        "INSERT INTO report_document
             (project_id, kind, report_no, report_date, notes, created_by, updated_by)
         VALUES ($1, $2, $3, $4, $5, $6, $6)
         ON CONFLICT (project_id, kind, report_no)
         DO UPDATE SET report_date = CASE WHEN $7 THEN EXCLUDED.report_date ELSE report_document.report_date END,
                       notes = CASE WHEN $8 THEN EXCLUDED.notes ELSE report_document.notes END,
                       updated_at = now(), updated_by = EXCLUDED.updated_by,
                       version = report_document.version + 1
         WHERE ($7 AND report_document.report_date IS DISTINCT FROM EXCLUDED.report_date)
            OR ($8 AND report_document.notes IS DISTINCT FROM EXCLUDED.notes)
         RETURNING id",
    )
    .bind(project_id)
    .bind(kind)
    .bind(&report_no)
    .bind(report_date)
    .bind(notes)
    .bind(user.id)
    .bind(has_date)
    .bind(has_notes)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|error| crate::qc::map_qc_write_error_shared(error, Some(&report_no)))?;
    // ON CONFLICT can skip an unchanged document. Resolve its id in a new
    // statement so read-committed also sees a concurrent committed insert.
    let id: i64 = match id {
        Some(row) => row.get("id"),
        None => crate::db::query_scalar(
            "SELECT id FROM report_document WHERE project_id = $1 AND kind = $2 AND report_no = $3",
        )
        .bind(project_id)
        .bind(kind)
        .bind(&report_no)
        .fetch_one(&mut *tx)
        .await?,
    };
    crate::db::query(
        "INSERT INTO report_document_joint
             (project_id, report_id, weld_map_drawing_no, joint_no, created_by)
         VALUES ($1, $2, $3::citext, $4::citext, $5)
         ON CONFLICT (report_id, weld_map_drawing_no, joint_no) DO NOTHING",
    )
    .bind(project_id)
    .bind(id)
    .bind(drawing)
    .bind(joint)
    .bind(user.id)
    .execute(&mut *tx)
    .await?;

    // Only now remove the superseded links: the joint always keeps at least one.
    crate::db::query(
        "DELETE FROM report_document_joint l
         USING report_document d
         WHERE l.report_id = d.id AND l.project_id = $1
           AND l.weld_map_drawing_no = $2::citext AND l.joint_no = $3::citext
           AND d.kind = $4 AND l.report_id <> $5",
    )
    .bind(project_id)
    .bind(drawing)
    .bind(joint)
    .bind(kind)
    .bind(id)
    .execute(&mut *tx)
    .await?;
    Ok(())
}
