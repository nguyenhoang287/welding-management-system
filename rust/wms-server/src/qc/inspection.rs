use super::*;

/// List inspection attempts for one project, newest first (`quality.view`).
pub async fn list_inspections(
    pool: &PgPool,
    project: &ProjectRef,
    query: &QcListQuery,
    user: &CurrentUser,
    map: &PermissionMap,
) -> ApiResult<QcPaged<InspectionDto>> {
    gate_view(user, map, project)?;
    let (page, size) = query.window();
    let drawing = clean(query.drawing_no.as_deref());
    let joint = clean(query.joint_no.as_deref());
    let method = clean(query.method.as_deref());
    let result = clean(query.result.as_deref());
    // A contractor account sees its own attempts and the requests it issued;
    // QC engineers and managers keep the full project view.
    let scoped = is_ndt_contractor(pool, project.id, user.id).await?;
    let scope = scoped.then_some(user.id);

    let total: i64 = crate::db::query_scalar(
        "SELECT count(*) FROM qc_inspection i
         LEFT JOIN qc_inspection_effective_result r ON r.id = i.result_inspection_id
         WHERE i.project_id = $1
           AND ($2::citext IS NULL OR i.weld_map_drawing_no = $2::citext)
           AND ($3::citext IS NULL OR i.joint_no = $3::citext)
           AND ($4::text IS NULL OR i.method = $4)
           AND ($5::text IS NULL OR COALESCE(r.result, 'Pending') = $5)
           AND ($6::bigint IS NULL OR i.created_by = $6
                OR i.ndt_request_id IN (
                    SELECT q.id FROM qc_ndt_request q
                    WHERE q.project_id = $1 AND q.issued_to_user_id = $6))",
    )
    .bind(project.id)
    .bind(&drawing)
    .bind(&joint)
    .bind(&method)
    .bind(&result)
    .bind(scope)
    .fetch_one(pool)
    .await?;

    let rows = crate::db::query(&format!(
        "SELECT {INSPECTION_SELECT}
         WHERE i.project_id = $1
           AND ($2::citext IS NULL OR i.weld_map_drawing_no = $2::citext)
           AND ($3::citext IS NULL OR i.joint_no = $3::citext)
           AND ($4::text IS NULL OR i.method = $4)
           AND ($5::text IS NULL OR COALESCE(r.result, 'Pending') = $5)
           AND ($8::bigint IS NULL OR i.created_by = $8
                OR i.ndt_request_id IN (
                    SELECT q.id FROM qc_ndt_request q
                    WHERE q.project_id = $1 AND q.issued_to_user_id = $8))
         ORDER BY i.id DESC LIMIT $6 OFFSET $7"
    ))
    .bind(project.id)
    .bind(&drawing)
    .bind(&joint)
    .bind(&method)
    .bind(&result)
    .bind(size as i64)
    .bind(query.offset())
    .bind(scope)
    .fetch_all(pool)
    .await?;

    let mut items = Vec::with_capacity(rows.len());
    for row in rows {
        items.push(to_inspection_dto(&map_inspection(row))?);
    }
    Ok(QcPaged::new(items, total, page, size))
}

/// Open one inspection attempt (`quality.edit`, 201 on commit). With
/// `reexamRepairId` the request becomes a repair's required re-examination:
/// the repair is locked, its joint and required method are matched, the
/// re-exam date may not precede the repair, and one repair can only ever have
/// one re-exam request (0017's unique index is the backstop).
pub async fn create_request(
    pool: &PgPool,
    project: &ProjectRef,
    request: &CreateInspectionRequest,
    user: &CurrentUser,
    map: &PermissionMap,
) -> ApiResult<InspectionDto> {
    gate_edit(user, map, project)?;
    let drawing = request.weld_map_drawing_no.trim().to_string();
    let joint = request.joint_no.trim().to_string();
    let input = InspectionRequestInput {
        weld_map_drawing_no: Some(drawing.clone()),
        joint_no: Some(joint.clone()),
        method: Some(method_label(request.method).to_string()),
        request_date: Some(request.request_date),
        request_no: request.request_no.clone(),
        inspector: request.inspector.clone(),
        coverage_percent: request.coverage_percent,
        notes: request.notes.clone(),
    };
    let errors = InspectionLifecycleRules::validate_request(Some(&input));
    if !errors.is_empty() {
        return Err(ApiError::validation(errors));
    }

    let mut tx = pool.begin().await?;
    let row = match request.reexam_repair_id {
        None => {
            require_joint(&mut *tx, project.id, &drawing, &joint).await?;
            insert_request(
                &mut *tx, project.id, &drawing, &joint, request, user.id, None, None,
            )
            .await?
        }
        Some(repair_id) => {
            if repair_id < 1 {
                return Err(ApiError::invalid(
                    "reexamRepairId",
                    "Re-exam repair is invalid.",
                ));
            }
            // The repair is the authority: the re-exam must name ITS joint,
            // ITS required method, and arrive not before its date.
            let repair = lock_repair(&mut *tx, project.id, repair_id).await?;
            if let Some(message) = InspectionLifecycleRules::can_record_reexam(
                request.request_date,
                repair.repair_date,
            )
            .into_iter()
            .next()
            {
                return Err(ApiError::rejected_by_rule(message));
            }
            if !repair
                .required_reexam_method
                .eq_ignore_ascii_case(method_label(request.method))
            {
                return Err(ApiError::rejected_by_rule(format!(
                    "The repair requires re-examination by {}.",
                    repair.required_reexam_method
                )));
            }
            if !repair.weld_map_drawing_no.eq_ignore_ascii_case(&drawing)
                || !repair.joint_no.eq_ignore_ascii_case(&joint)
            {
                return Err(ApiError::rejected_by_rule(
                    "The re-exam must name the same joint as the repair.",
                ));
            }
            if repair.reexam_inspection_id.is_some() {
                return Err(ApiError::rejected_by_rule(
                    "This repair already has a re-exam request.",
                ));
            }
            require_joint(
                &mut *tx,
                project.id,
                &repair.weld_map_drawing_no,
                &repair.joint_no,
            )
            .await?;
            insert_request(
                &mut *tx,
                project.id,
                &repair.weld_map_drawing_no,
                &repair.joint_no,
                request,
                user.id,
                Some(repair.id),
                None,
            )
            .await?
        }
    };
    let after = read_inspection(&mut *tx, project.id, row).await?;
    let (entity, action) = match request.reexam_repair_id {
        None => ("qc_inspection", "Created"),
        Some(_) => ("qc_inspection", "ReexamRequested"),
    };
    let operation_id = crate::materials::new_operation_id();
    audit(
        &mut tx,
        AuditWrite {
            org_id: project.org_id,
            actor_id: user.id,
            operation_id: &operation_id,
            entity,
            action,
            before: None,
            after: inspection_document(&after),
        },
    )
    .await?;
    tx.commit().await?;
    to_inspection_dto(&after)
}

// The extra id is the NDT request header this attempt belongs to; callers
// already pass the other six values individually.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn insert_request(
    tx: &mut PgConnection,
    project_id: i64,
    drawing_no: &str,
    joint_no: &str,
    request: &CreateInspectionRequest,
    actor_id: i64,
    repair_id: Option<i64>,
    ndt_request_id: Option<i64>,
) -> ApiResult<i64> {
    let method = method_label(request.method);
    // One sequence per joint x method. The unique index is the backstop for a
    // concurrent insert; the service maps that to a 422, never a 500.
    let attempt_no: i32 = crate::db::query_scalar(
        "SELECT COALESCE(max(attempt_no), 0) + 1
         FROM qc_inspection
         WHERE project_id = $1 AND weld_map_drawing_no = $2::citext
           AND joint_no = $3::citext AND method = $4",
    )
    .bind(project_id)
    .bind(drawing_no)
    .bind(joint_no)
    .bind(method)
    .fetch_one(&mut *tx)
    .await?;
    let row = crate::db::query(
        "INSERT INTO qc_inspection (request_id, project_id, weld_map_drawing_no, joint_no,
                method, request_date, request_no, inspector, inspector_user_id,
                coverage_percent, repair_id, notes, ndt_request_id, attempt_no, created_by)
         VALUES ($1, $2, $3::citext, $4::citext, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15)
         RETURNING id",
    )
    .bind(new_request_id())
    .bind(project_id)
    .bind(drawing_no)
    .bind(joint_no)
    .bind(method)
    .bind(request.request_date)
    .bind(clean(request.request_no.as_deref()))
    .bind(clean(request.inspector.as_deref()))
    // The account that opened the attempt is the inspector of record; the text
    // column above stays only as a legacy display snapshot.
    .bind(actor_id)
    .bind(request.coverage_percent)
    .bind(repair_id)
    .bind(clean(request.notes.as_deref()))
    .bind(ndt_request_id)
    .bind(attempt_no)
    .bind(actor_id)
    .fetch_one(&mut *tx)
    .await?;
    Ok(row.get("id"))
}

/// Append the outcome of an open attempt (`quality.edit`, 201 on commit).
/// Accept must carry its report number, standard and clause; every other
/// verdict leaves the evidence open. The report number is unique per project
/// — compared the way the 0020 index keys it, and enforced by the index for
/// the race the pre-check cannot cover. Linking is the ONLY mutation: a
/// NULL → fact-id transition inside this transaction, which the append-only
/// triggers accept and nothing else does.
pub async fn record_result(
    pool: &PgPool,
    project: &ProjectRef,
    request: &RecordInspectionResultRequest,
    user: &CurrentUser,
    map: &PermissionMap,
) -> ApiResult<InspectionDto> {
    gate_edit(user, map, project)?;
    let input = InspectionResultInput {
        inspection_id: Some(request.inspection_id),
        inspection_date: Some(request.inspection_date),
        report_no: request.report_no.clone(),
        acceptance_standard: request.acceptance_standard.clone(),
        acceptance_clause: request.acceptance_clause.clone(),
        result: Some(result_label(request.result).to_string()),
        inspector: request.inspector.clone(),
        notes: request.notes.clone(),
    };
    let errors = InspectionLifecycleRules::validate_result(Some(&input));
    if !errors.is_empty() {
        return Err(ApiError::validation(errors));
    }

    let mut tx = pool.begin().await?;
    let inspection = lock_inspection(&mut *tx, project.id, request.inspection_id).await?;
    if let Some(message) = InspectionLifecycleRules::can_record_result(
        &input,
        inspection.request_date,
        inspection.result_inspection_id.is_some(),
    )
    .into_iter()
    .next()
    {
        return Err(ApiError::rejected_by_rule(message));
    }

    // A re-exam closes a repair: the repair's own once-guard and chronology
    // apply again here, because the request was opened before the result
    // arrived and could name a repair that has since been closed elsewhere.
    if let Some(repair_id) = inspection.repair_id {
        let repair = lock_repair(&mut *tx, project.id, repair_id).await?;
        if repair.reexam_inspection_id.is_some() {
            return Err(ApiError::rejected_by_rule(
                "This repair already has a re-exam result.",
            ));
        }
        if let Some(message) =
            InspectionLifecycleRules::can_record_reexam(request.inspection_date, repair.repair_date)
                .into_iter()
                .next()
        {
            return Err(ApiError::rejected_by_rule(message));
        }
        if !repair
            .required_reexam_method
            .eq_ignore_ascii_case(&inspection.method)
        {
            return Err(ApiError::rejected_by_rule(format!(
                "The repair requires re-examination by {}.",
                repair.required_reexam_method
            )));
        }
    }

    let report_no = InspectionLifecycleRules::normalize_report_no(request.report_no.as_deref())
        .map(str::to_string);
    if let Some(report_no) = report_no.as_deref()
        && let Some(owner) = find_report_owner(&mut *tx, project.id, report_no).await?
    {
        return Err(ApiError::unique_violation(
            Some("reportNo"),
            format!("Report number '{report_no}' already belongs to inspection {owner}."),
        ));
    }

    let result_row = crate::db::query(
        "INSERT INTO qc_inspection_result (inspection_id, project_id, weld_map_drawing_no,
                joint_no, inspection_date, report_no, acceptance_standard, acceptance_clause,
                result, inspector, inspector_user_id, notes, reexamines_repair_id, created_by)
         VALUES ($1, $2, $3::citext, $4::citext, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14)
         RETURNING id",
    )
    .bind(inspection.id)
    .bind(project.id)
    .bind(&inspection.weld_map_drawing_no)
    .bind(&inspection.joint_no)
    .bind(request.inspection_date)
    .bind(&report_no)
    .bind(clean(request.acceptance_standard.as_deref()))
    .bind(clean(request.acceptance_clause.as_deref()))
    .bind(result_label(request.result))
    .bind(clean(request.inspector.as_deref()))
    // Same rule as the request row: the operating account is the inspector FK.
    .bind(user.id)
    .bind(clean(request.notes.as_deref()))
    .bind(inspection.repair_id)
    .bind(user.id)
    .fetch_one(&mut *tx)
    .await
    .map_err(|error| map_qc_write_error(error, report_no.as_deref()))?;
    let result_id: i64 = result_row.get("id");

    let linked = crate::db::query(
        "UPDATE qc_inspection SET result_inspection_id = $1
         WHERE id = $2 AND result_inspection_id IS NULL",
    )
    .bind(result_id)
    .bind(inspection.id)
    .execute(&mut *tx)
    .await?;
    if linked.rows_affected() != 1 {
        return Err(ApiError::new_internal(
            "The inspection result link could not be recorded.",
        ));
    }
    if let Some(repair_id) = inspection.repair_id {
        let linked = crate::db::query(
            "UPDATE qc_repair SET reexam_inspection_id = $1
             WHERE id = $2 AND reexam_inspection_id IS NULL",
        )
        .bind(inspection.id)
        .bind(repair_id)
        .execute(&mut *tx)
        .await?;
        if linked.rows_affected() != 1 {
            return Err(ApiError::new_internal(
                "The repair re-exam link could not be recorded.",
            ));
        }
    }

    let after = read_inspection(&mut *tx, project.id, inspection.id).await?;
    let operation_id = crate::materials::new_operation_id();
    audit(
        &mut tx,
        AuditWrite {
            org_id: project.org_id,
            actor_id: user.id,
            operation_id: &operation_id,
            entity: "qc_inspection_result",
            action: "Created",
            before: None,
            after: inspection_document(&after),
        },
    )
    .await?;
    tx.commit().await?;
    to_inspection_dto(&after)
}

/// Record one NDT report for a joint in one call. The open attempt for that
/// method is reused when it exists; otherwise a request is opened first. A
/// report number already stored for the same joint/method is replayed so a
/// retried save cannot create a second result; the same number on another
/// joint/method is the normal 422 unique violation. Defects are appended to
/// the result and deduplicated by their full shape, which makes the retry
/// after a partial failure safe.
pub async fn record_report(
    pool: &PgPool,
    project: &ProjectRef,
    request: &RecordInspectionReportRequest,
    user: &CurrentUser,
    map: &PermissionMap,
) -> ApiResult<InspectionDto> {
    gate_edit(user, map, project)?;
    let drawing = request.weld_map_drawing_no.trim().to_string();
    let joint = request.joint_no.trim().to_string();
    if drawing.is_empty() {
        return Err(ApiError::invalid(
            "weldMapDrawingNo",
            "Drawing is required.",
        ));
    }
    if joint.is_empty() {
        return Err(ApiError::invalid("jointNo", "Joint is required."));
    }
    if !matches!(
        request.method,
        InspectionMethod::UT
            | InspectionMethod::PAUT
            | InspectionMethod::RT
            | InspectionMethod::MT
            | InspectionMethod::PT
            | InspectionMethod::MTAG
    ) {
        return Err(ApiError::invalid(
            "method",
            "NDT reports use UT, PAUT, RT, MT, PT or MTAG.",
        ));
    }
    let input = InspectionResultInput {
        inspection_id: None,
        inspection_date: Some(request.inspection_date),
        report_no: request.report_no.clone(),
        acceptance_standard: request.acceptance_standard.clone(),
        acceptance_clause: request.acceptance_clause.clone(),
        result: Some(result_label(request.result).to_string()),
        inspector: request.inspector.clone(),
        notes: request.notes.clone(),
    };
    let errors = InspectionLifecycleRules::validate_result(Some(&input));
    if !errors.is_empty() {
        return Err(ApiError::validation(errors));
    }
    for defect in &request.defects {
        let errors = InspectionLifecycleRules::validate_defect(Some(&InspectionDefectInput {
            inspection_id: None,
            defect_type: Some(defect.defect_type.clone()),
            location: Some(defect.location.clone()),
            size: defect.size.map(decimal_of),
            length: defect.length.map(decimal_of),
            unit: defect.unit.clone(),
            notes: defect.notes.clone(),
        }));
        if !errors.is_empty() {
            return Err(ApiError::validation(errors));
        }
    }

    if let Some(report_no) =
        InspectionLifecycleRules::normalize_report_no(request.report_no.as_deref())
        && let Some(existing) = read_inspection_by_report(pool, project.id, report_no).await?
    {
        if !existing.weld_map_drawing_no.eq_ignore_ascii_case(&drawing)
            || !existing.joint_no.eq_ignore_ascii_case(&joint)
            || !existing
                .method
                .eq_ignore_ascii_case(method_label(request.method))
        {
            return Err(ApiError::unique_violation(
                Some("reportNo"),
                format!(
                    "Report number '{report_no}' already belongs to inspection {}.",
                    existing.id
                ),
            ));
        }
        super::defect::append_report_defects(
            pool,
            project,
            existing.id,
            existing.result_inspection_id,
            &request.defects,
            user,
            map,
        )
        .await?;
        return to_inspection_dto(&existing);
    }

    let pending: Option<i64> = crate::db::query_scalar(
        "SELECT id FROM qc_inspection
         WHERE project_id = $1 AND weld_map_drawing_no = $2::citext
           AND joint_no = $3::citext AND method = $4
           AND result_inspection_id IS NULL
         ORDER BY id DESC LIMIT 1",
    )
    .bind(project.id)
    .bind(&drawing)
    .bind(&joint)
    .bind(method_label(request.method))
    .fetch_optional(pool)
    .await?;
    let inspection_id = match pending {
        Some(id) => id,
        None => {
            let create = CreateInspectionRequest {
                weld_map_drawing_no: drawing,
                joint_no: joint,
                method: request.method,
                request_date: request.request_date.unwrap_or(request.inspection_date),
                request_no: request.request_no.clone(),
                inspector: request.inspector.clone(),
                coverage_percent: request.coverage_percent,
                reexam_repair_id: None,
                notes: None,
            };
            create_request(pool, project, &create, user, map).await?.id
        }
    };

    let result = record_result(
        pool,
        project,
        &RecordInspectionResultRequest {
            inspection_id,
            inspection_date: request.inspection_date,
            report_no: request.report_no.clone(),
            acceptance_standard: request.acceptance_standard.clone(),
            acceptance_clause: request.acceptance_clause.clone(),
            result: request.result,
            inspector: request.inspector.clone(),
            notes: request.notes.clone(),
        },
        user,
        map,
    )
    .await?;
    super::defect::append_report_defects(
        pool,
        project,
        result.id,
        result.result_inspection_id,
        &request.defects,
        user,
        map,
    )
    .await?;
    Ok(result)
}

async fn read_inspection_by_report(
    pool: &PgPool,
    project_id: i64,
    report_no: &str,
) -> ApiResult<Option<InspectionRow>> {
    let id: Option<i64> = crate::db::query_scalar(
        "SELECT i.id
         FROM qc_inspection_result r
         JOIN qc_inspection i ON i.id = r.inspection_id
         WHERE r.project_id = $1
           AND r.report_no IS NOT NULL AND btrim(r.report_no) <> ''
           AND lower(btrim(r.report_no)) = lower(btrim($2::text))
         ORDER BY r.id LIMIT 1",
    )
    .bind(project_id)
    .bind(report_no)
    .fetch_optional(pool)
    .await?;
    let Some(id) = id else {
        return Ok(None);
    };
    let mut conn = pool.acquire().await?;
    read_inspection(&mut conn, project_id, id).await.map(Some)
}

/// True when the caller holds the contractor role on this project.
async fn is_ndt_contractor(pool: &PgPool, project_id: i64, user_id: i64) -> ApiResult<bool> {
    let value: bool = crate::db::query_scalar(
        "SELECT EXISTS (
             SELECT 1 FROM project_member pm
             JOIN app_role r ON r.id = pm.role_id
             WHERE pm.project_id = $1 AND pm.user_id = $2 AND r.key = 'ndt-contractor'
         )",
    )
    .bind(project_id)
    .bind(user_id)
    .fetch_one(pool)
    .await?;
    Ok(value)
}
