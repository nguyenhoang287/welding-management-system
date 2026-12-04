use super::*;

/// The open holds that stop one joint: Set events without a Release, on the
/// joint itself or on the spool the joint belongs to (`extra_json.SpoolCode`
/// falling back to the piece mark). The count is what the summary and the
/// approval gate both read.
pub(crate) async fn joint_open_holds(
    executor: &mut PgConnection,
    project_id: i64,
    drawing_no: &str,
    joint_no: &str,
) -> ApiResult<i32> {
    let spool: Option<String> = crate::db::query(
        "SELECT COALESCE(NULLIF(extra_json->>'SpoolCode', ''), piece_mark_no::text) AS spool_code
         FROM weld_map_row
         WHERE project_id = $1 AND weld_map_drawing_no = $2::citext AND joint_no = $3::citext
         ORDER BY id DESC LIMIT 1",
    )
    .bind(project_id)
    .bind(drawing_no)
    .bind(joint_no)
    .fetch_optional(&mut *executor)
    .await?
    .and_then(|row| row.get("spool_code"));

    let holds: i64 = crate::db::query_scalar(
        "SELECT count(*)
         FROM qc_hold_event h
         LEFT JOIN qc_hold_event rel ON rel.hold_id = h.id AND rel.action = 'Release'
         WHERE h.project_id = $1 AND h.action = 'Set' AND rel.id IS NULL
           AND ((h.target_type = 'Joint' AND h.weld_map_drawing_no = $2::citext AND h.joint_no = $3::citext)
                OR (h.target_type = 'Spool' AND $4::citext IS NOT NULL AND h.spool_code = $4::citext))",
    )
    .bind(project_id)
    .bind(drawing_no)
    .bind(joint_no)
    .bind(spool)
    .fetch_one(&mut *executor)
    .await?;
    Ok(holds as i32)
}

/// Append a hold on a joint or spool (`quality.edit`, 201 on commit). The
/// database CHECKs enforce the target shape; the service also proves a Joint
/// hold names a joint the weld map actually carries.
pub async fn set_hold(
    pool: &PgPool,
    project: &ProjectRef,
    request: &SetHoldRequest,
    user: &CurrentUser,
    map: &PermissionMap,
) -> ApiResult<HoldDto> {
    gate_edit(user, map, project)?;
    let drawing = clean(request.weld_map_drawing_no.as_deref());
    let joint = clean(request.joint_no.as_deref());
    let errors = InspectionLifecycleRules::validate_hold(
        Some(&QcHoldInput {
            target_type: Some(request.target_type.clone()),
            spool_code: request.spool_code.clone(),
            weld_map_drawing_no: drawing.clone(),
            joint_no: joint.clone(),
            hold_id: None,
            reason: Some(request.reason.clone()),
        }),
        false,
    );
    if !errors.is_empty() {
        return Err(ApiError::validation(errors));
    }

    let mut tx = pool.begin().await?;
    if request.target_type == QcHoldTargets::JOINT {
        require_joint(
            &mut *tx,
            project.id,
            drawing.as_deref().unwrap_or_default(),
            joint.as_deref().unwrap_or_default(),
        )
        .await?;
    }
    let inserted = crate::db::query(
        "INSERT INTO qc_hold_event (project_id, target_type, spool_code, weld_map_drawing_no,
                joint_no, hold_id, action, reason, actor_id)
         VALUES ($1, $2, $3::citext, $4::citext, $5::citext, NULL, 'Set', $6, $7)
         RETURNING id",
    )
    .bind(project.id)
    .bind(&request.target_type)
    .bind(clean(request.spool_code.as_deref()))
    .bind(&drawing)
    .bind(&joint)
    .bind(request.reason.trim())
    .bind(user.id)
    .fetch_one(&mut *tx)
    .await?;
    let id: i64 = inserted.get("id");
    let after = read_hold(&mut *tx, project.id, id).await?;
    let operation_id = crate::materials::new_operation_id();
    audit(
        &mut tx,
        AuditWrite {
            org_id: project.org_id,
            actor_id: user.id,
            operation_id: &operation_id,
            entity: "qc_hold_event",
            action: "HoldSet",
            before: None,
            after: hold_document(&after),
        },
    )
    .await?;
    tx.commit().await?;
    Ok(to_hold_dto(&after))
}

/// Release an open hold (`quality.approve`, 201 on commit). Maker-checker:
/// the person who set a hold cannot release it, and only the hold's own Set
/// event can be closed — once, guarded by the unique release index and the
/// 0011 trigger both.
pub async fn release_hold(
    pool: &PgPool,
    project: &ProjectRef,
    request: &ReleaseHoldRequest,
    user: &CurrentUser,
    map: &PermissionMap,
) -> ApiResult<HoldDto> {
    gate_approve(user, map, project)?;
    let errors = InspectionLifecycleRules::validate_hold(
        Some(&QcHoldInput {
            target_type: None,
            spool_code: None,
            weld_map_drawing_no: None,
            joint_no: None,
            hold_id: Some(request.hold_id),
            reason: request.reason.clone(),
        }),
        true,
    );
    if !errors.is_empty() {
        return Err(ApiError::validation(errors));
    }

    let mut tx = pool.begin().await?;
    let held = lock_hold(&mut *tx, project.id, request.hold_id).await?;
    if held.action != "Set" {
        return Err(ApiError::rejected_by_rule(
            "Only a Set hold can be released.",
        ));
    }
    if held.actor_id == Some(user.id) {
        return Err(ApiError::rejected_by_rule(
            "The person who set a hold cannot release it.",
        ));
    }
    let reason =
        clean(request.reason.as_deref()).unwrap_or_else(|| format!("Released hold {}.", held.id));
    let inserted = crate::db::query(
        "INSERT INTO qc_hold_event (project_id, target_type, spool_code, weld_map_drawing_no,
                joint_no, hold_id, action, reason, actor_id)
         VALUES ($1, $2, NULL, NULL, NULL, $3, 'Release', $4, $5)
         RETURNING id",
    )
    .bind(project.id)
    .bind(&held.target_type)
    .bind(held.id)
    .bind(reason)
    .bind(user.id)
    .fetch_one(&mut *tx)
    .await
    .map_err(|error| {
        // A double release is a broken rule about an append-only history,
        // not a duplicate key a caller can retry differently: 422
        // rejected_by_rule, exactly the conversion .NET applies.
        if let crate::db::Error::Database(ref database_error) = error
            && database_error.is_unique_violation()
            && database_error.constraint() == Some("idx_qc_hold_one_release")
        {
            return ApiError::rejected_by_rule("This hold has already been released.");
        }
        ApiError::from(error)
    })?;
    let id: i64 = inserted.get("id");
    let after = read_hold(&mut *tx, project.id, id).await?;
    let operation_id = crate::materials::new_operation_id();
    audit(
        &mut tx,
        AuditWrite {
            org_id: project.org_id,
            actor_id: user.id,
            operation_id: &operation_id,
            entity: "qc_hold_event",
            action: "HoldReleased",
            before: Some(hold_document(&held)),
            after: hold_document(&after),
        },
    )
    .await?;
    tx.commit().await?;
    Ok(to_hold_dto(&after))
}

/// Hold/release events, newest first (`quality.view`).
pub async fn list_holds(
    pool: &PgPool,
    project: &ProjectRef,
    query: &HoldListQuery,
    user: &CurrentUser,
    map: &PermissionMap,
) -> ApiResult<QcPaged<HoldDto>> {
    gate_view(user, map, project)?;
    let (page, size) = page_window(query.page, query.page_size);
    let drawing = clean(query.drawing_no.as_deref());
    let joint = clean(query.joint_no.as_deref());
    let spool = clean(query.spool_code.as_deref());

    let total: i64 = crate::db::query_scalar(
        "SELECT count(*) FROM qc_hold_event h
         WHERE h.project_id = $1
           AND ($2::citext IS NULL OR h.weld_map_drawing_no = $2::citext)
           AND ($3::citext IS NULL OR h.joint_no = $3::citext)
           AND ($4::citext IS NULL OR h.spool_code = $4::citext)",
    )
    .bind(project.id)
    .bind(&drawing)
    .bind(&joint)
    .bind(&spool)
    .fetch_one(pool)
    .await?;

    let rows = crate::db::query(&format!(
        "SELECT {HOLD_SELECT}
         WHERE h.project_id = $1
           AND ($2::citext IS NULL OR h.weld_map_drawing_no = $2::citext)
           AND ($3::citext IS NULL OR h.joint_no = $3::citext)
           AND ($4::citext IS NULL OR h.spool_code = $4::citext)
         ORDER BY h.id DESC LIMIT $5 OFFSET $6"
    ))
    .bind(project.id)
    .bind(&drawing)
    .bind(&joint)
    .bind(&spool)
    .bind(size as i64)
    .bind(query.offset())
    .fetch_all(pool)
    .await?;
    let items = rows
        .into_iter()
        .map(|row| to_hold_dto(&map_hold(row)))
        .collect();
    Ok(QcPaged::new(items, total, page, size))
}

/// The derived QC summary of one joint (`quality.view`): required-method
/// completion, unresolved reject/repair, and the hold count across the joint
/// and its spool. Derived EVERY time from the facts — nothing here stores a
/// status.
pub async fn joint_summary(
    pool: &PgPool,
    project: &ProjectRef,
    drawing_no: &str,
    joint_no: &str,
    user: &CurrentUser,
    map: &PermissionMap,
) -> ApiResult<JointQcSummaryDto> {
    gate_view(user, map, project)?;
    let drawing = drawing_no.trim();
    let joint = joint_no.trim();
    let mut tx = pool.begin().await?;
    require_joint(&mut *tx, project.id, drawing, joint).await?;
    let evidence = joint_evidence(&mut *tx, project.id, drawing, joint).await?;
    tx.rollback().await.ok();
    let summary = InspectionLifecycleRules::summarize(Some(&evidence));
    summary_dto(drawing, joint, summary)
}
