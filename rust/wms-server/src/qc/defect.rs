use super::*;

pub(crate) async fn append_report_defects(
    pool: &PgPool,
    project: &ProjectRef,
    inspection_id: i64,
    result_id: Option<i64>,
    defects: &[NewInspectionDefect],
    user: &CurrentUser,
    map: &PermissionMap,
) -> ApiResult<()> {
    if defects.is_empty() {
        return Ok(());
    }
    let Some(result_id) = result_id else {
        return Err(ApiError::rejected_by_rule(
            "The report has no result to attach defects to.",
        ));
    };
    for defect in defects {
        let exists: i64 = crate::db::query_scalar(
            "SELECT count(*) FROM qc_inspection_defect
             WHERE result_id = $1 AND defect_type = $2 AND location = $3
               AND size IS NOT DISTINCT FROM $4
               AND length IS NOT DISTINCT FROM $5
               AND unit IS NOT DISTINCT FROM $6
               AND notes IS NOT DISTINCT FROM $7",
        )
        .bind(result_id)
        .bind(defect.defect_type.trim())
        .bind(defect.location.trim())
        .bind(defect.size.map(decimal_of))
        .bind(defect.length.map(decimal_of))
        .bind(clean(defect.unit.as_deref()))
        .bind(clean(defect.notes.as_deref()))
        .fetch_one(pool)
        .await?;
        if exists > 0 {
            continue;
        }
        add_defect(
            pool,
            project,
            &AddDefectRequest {
                inspection_id,
                defect_type: defect.defect_type.clone(),
                location: defect.location.clone(),
                size: defect.size,
                length: defect.length,
                unit: defect.unit.clone(),
                notes: defect.notes.clone(),
            },
            user,
            map,
        )
        .await?;
    }
    Ok(())
}

/// Defects of one attempt — empty for a request without a result yet
/// (`quality.view`).
pub async fn list_defects(
    pool: &PgPool,
    project: &ProjectRef,
    inspection_id: i64,
    user: &CurrentUser,
    map: &PermissionMap,
) -> ApiResult<Vec<DefectDto>> {
    gate_view(user, map, project)?;
    let mut conn = pool.acquire().await?;
    let inspection = read_inspection(&mut conn, project.id, inspection_id).await?;
    let rows = crate::db::query(
        "SELECT d.id, d.result_id AS inspection_id, d.defect_type, d.location, d.size, d.length,
                d.unit, d.notes, d.created_at, d.created_by, u.display_name AS created_by_name
         FROM qc_inspection_defect d
         LEFT JOIN app_user u ON u.id = d.created_by
         WHERE d.project_id = $1 AND d.result_id = $2
         ORDER BY d.id",
    )
    .bind(project.id)
    // Defects hang off the RESULT fact, not the request: a pending attempt
    // has none, and the count a client computes here matches the summary.
    .bind(inspection.result_inspection_id.unwrap_or(0))
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| to_defect_dto(&map_defect(row)))
        .collect())
}

/// Append one defect to a result-bearing attempt (`quality.edit`, 201 on
/// commit). Several defects per result are normal; the natural key they ride
/// on is inherited from the result row, which the 0015 guard re-checks.
pub async fn add_defect(
    pool: &PgPool,
    project: &ProjectRef,
    request: &AddDefectRequest,
    user: &CurrentUser,
    map: &PermissionMap,
) -> ApiResult<DefectDto> {
    gate_edit(user, map, project)?;
    let errors = InspectionLifecycleRules::validate_defect(Some(&InspectionDefectInput {
        inspection_id: Some(request.inspection_id),
        defect_type: Some(request.defect_type.clone()),
        location: Some(request.location.clone()),
        size: request.size.map(decimal_of),
        length: request.length.map(decimal_of),
        unit: request.unit.clone(),
        notes: request.notes.clone(),
    }));
    if !errors.is_empty() {
        return Err(ApiError::validation(errors));
    }

    let mut tx = pool.begin().await?;
    let inspection = lock_inspection(&mut *tx, project.id, request.inspection_id).await?;
    let Some(result_id) = inspection.result_inspection_id else {
        return Err(ApiError::rejected_by_rule(
            "A defect can only be added to a result-bearing inspection.",
        ));
    };
    let inserted = crate::db::query(
        "INSERT INTO qc_inspection_defect (result_id, project_id, defect_type, location,
                size, length, unit, notes, created_by)
         SELECT $2, r.project_id, $3, $4, $5, $6, $7, $8, $9
         FROM qc_inspection_result r WHERE r.id = $2
         RETURNING id",
    )
    .bind(project.id)
    .bind(result_id)
    .bind(request.defect_type.trim())
    .bind(request.location.trim())
    .bind(request.size.map(decimal_of))
    .bind(request.length.map(decimal_of))
    .bind(clean(request.unit.as_deref()))
    .bind(clean(request.notes.as_deref()))
    .bind(user.id)
    .fetch_one(&mut *tx)
    .await?;
    let id: i64 = inserted.get("id");

    let after = crate::db::query(
        "SELECT d.id, d.result_id AS inspection_id, d.defect_type, d.location, d.size, d.length,
                d.unit, d.notes, d.created_at, d.created_by, u.display_name AS created_by_name
         FROM qc_inspection_defect d
         LEFT JOIN app_user u ON u.id = d.created_by
         WHERE d.id = $1",
    )
    .bind(id)
    .fetch_one(&mut *tx)
    .await?;
    let defect = map_defect(after);
    let operation_id = crate::materials::new_operation_id();
    audit(
        &mut tx,
        AuditWrite {
            org_id: project.org_id,
            actor_id: user.id,
            operation_id: &operation_id,
            entity: "qc_inspection_defect",
            action: "Created",
            before: None,
            after: serde_json::json!({
                "id": defect.id,
                "inspection_id": defect.inspection_id,
                "project_id": project.id,
                "defect_type": defect.defect_type,
                "location": defect.location,
                "size": defect.size.map(|value| value.to_string()),
                "length": defect.length.map(|value| value.to_string()),
                "unit": defect.unit,
                "notes": defect.notes,
                "created_by": defect.created_by,
                "created_at": iso_utc(defect.created_at),
            }),
        },
    )
    .await?;
    tx.commit().await?;
    Ok(to_defect_dto(&defect))
}
