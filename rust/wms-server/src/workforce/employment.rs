use super::*;

// -------------------------------------------------------------------- handlers

pub async fn list_employment_handler(
    State(state): State<crate::AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    NumericId(welder_id): NumericId,
) -> ApiResult<Json<Vec<EmploymentDto>>> {
    let user = require_user(user.map(axum::Extension))?;
    require_welder(&state.pool, welder_id, &user).await?;
    let today = wms_core::registers::today_local();
    let rows = list_employment(&state.pool, welder_id, user.org_id).await?;
    Ok(Json(
        rows.iter().map(|row| employment_dto(row, today)).collect(),
    ))
}

pub async fn create_employment_handler(
    State(state): State<crate::AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    NumericId(welder_id): NumericId,
    ApiJson(request): ApiJson<CreateEmploymentRequest>,
) -> ApiResult<(StatusCode, Json<MutationBody<EmploymentDto>>)> {
    let user = require_user(user.map(axum::Extension))?;
    require_child_welder(&state.pool, welder_id, request.welder_id, &user).await?;
    let period = EmploymentPeriod {
        id: None,
        welder_id: Some(request.welder_id),
        start: request.start_date,
        end: request.end_date,
        status: request.status.clone(),
        employment_type: request.employment_type.clone(),
        role: request.role.clone(),
        grade: request.grade.clone(),
        notes: request.notes.clone(),
    };
    let errors = validate_employment(&period);
    if !errors.is_empty() {
        return Err(ApiError::validation(employment_field_errors(errors)));
    }
    let mut timeline: Vec<_> = list_employment(&state.pool, welder_id, user.org_id)
        .await?
        .iter()
        .map(EmploymentPeriod::from_row)
        .collect();
    timeline.push(period);
    reject_employment_timeline(&timeline)?;

    let mut tx = state.pool.begin().await?;
    let row = crate::db::query(
        "INSERT INTO welder_employment
            (org_id, welder_id, start_date, end_date, status, employment_type,
             role, role_title, grade, notes, created_by, updated_by)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $11)
         RETURNING id, to_jsonb(welder_employment)::text AS doc",
    )
    .bind(user.org_id)
    .bind(welder_id)
    .bind(request.start_date)
    .bind(request.end_date)
    .bind(request.status.as_deref().unwrap_or("Active"))
    .bind(request.employment_type.as_deref().unwrap_or("Unspecified"))
    .bind(clean(request.role.as_deref()))
    .bind(clean(request.role_title.as_deref()))
    .bind(clean(request.grade.as_deref()))
    .bind(clean(request.notes.as_deref()))
    .bind(user.id)
    .fetch_one(&mut *tx)
    .await?;
    let id: i64 = row.get("id");
    let doc = audit_document(&row, "doc")?;
    record_audit(
        &mut tx,
        user.org_id,
        "welder_employment",
        "create",
        None,
        Some(&doc),
        user.id,
    )
    .await?;
    tx.commit().await?;
    let created = find_employment(&state.pool, id, user.org_id)
        .await?
        .ok_or_else(|| {
            ApiError::new_internal("The employment period vanished right after it was written.")
        })?;
    Ok((
        StatusCode::CREATED,
        Json(MutationBody::committed(
            new_operation_id(),
            employment_dto(&created, wms_core::registers::today_local()),
        )),
    ))
}

pub async fn update_employment_handler(
    State(state): State<crate::AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    NumericIdPair(welder_id, period_id): NumericIdPair,
    ApiJson(request): ApiJson<UpdateEmploymentRequest>,
) -> ApiResult<Json<MutationBody<EmploymentDto>>> {
    let user = require_user(user.map(axum::Extension))?;
    require_welder(&state.pool, welder_id, &user).await?;
    let current = find_employment(&state.pool, period_id, user.org_id)
        .await?
        .filter(|row| row.welder_id == welder_id)
        .ok_or_else(|| ApiError::not_found("No such employment period."))?;
    let start = request.start_date.unwrap_or(current.start_date);
    let end = request.end_date.or(current.end_date);
    let period = EmploymentPeriod {
        id: Some(current.id),
        welder_id: Some(current.welder_id),
        start: Some(start),
        end,
        status: request
            .status
            .clone()
            .or_else(|| Some(current.status.clone())),
        employment_type: request
            .employment_type
            .clone()
            .or_else(|| Some(current.employment_type.clone())),
        role: request.role.clone().or_else(|| current.role.clone()),
        grade: request.grade.clone().or_else(|| current.grade.clone()),
        notes: request.notes.clone().or_else(|| current.notes.clone()),
    };
    let errors = validate_employment(&period);
    if !errors.is_empty() {
        return Err(ApiError::validation(employment_field_errors(errors)));
    }
    let mut timeline: Vec<_> = list_employment(&state.pool, welder_id, user.org_id)
        .await?
        .iter()
        .filter(|row| row.id != current.id)
        .map(EmploymentPeriod::from_row)
        .collect();
    timeline.push(period);
    reject_employment_timeline(&timeline)?;

    let mut tx = state.pool.begin().await?;
    let row = crate::db::query(
        "WITH snapshot AS MATERIALIZED (
             SELECT to_jsonb(e)::text AS doc FROM welder_employment e
             WHERE e.id = $1 AND e.org_id = $2 AND e.welder_id = $3 AND e.deleted_at IS NULL
         )
         UPDATE welder_employment AS e
         SET start_date = $4, end_date = $5, status = $6, employment_type = $7,
             role = $8, role_title = $9, grade = $10, notes = $11,
             updated_at = now(), updated_by = $12, version = e.version + 1
         FROM snapshot
         WHERE e.id = $1 AND e.org_id = $2 AND e.welder_id = $3 AND e.deleted_at IS NULL
           AND e.version = $13
         RETURNING snapshot.doc AS before_doc, to_jsonb(e)::text AS after_doc",
    )
    .bind(period_id)
    .bind(user.org_id)
    .bind(welder_id)
    .bind(start)
    .bind(end)
    .bind(request.status.as_deref().unwrap_or(&current.status))
    .bind(
        request
            .employment_type
            .as_deref()
            .unwrap_or(&current.employment_type),
    )
    .bind(merged(request.role.as_deref(), current.role.as_deref()))
    .bind(merged(
        request.role_title.as_deref(),
        current.role_title.as_deref(),
    ))
    .bind(merged(request.grade.as_deref(), current.grade.as_deref()))
    .bind(merged(request.notes.as_deref(), current.notes.as_deref()))
    .bind(user.id)
    .bind(request.version)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(row) = row else {
        tx.rollback().await.ok();
        return Err(employment_conflict(&state, &current, request.version, welder_id).await?);
    };
    let before_doc = audit_document(&row, "before_doc")?;
    let after_doc = audit_document(&row, "after_doc")?;
    record_audit(
        &mut tx,
        user.org_id,
        "welder_employment",
        "update",
        Some(&before_doc),
        Some(&after_doc),
        user.id,
    )
    .await?;
    tx.commit().await?;
    let updated = find_employment(&state.pool, period_id, user.org_id)
        .await?
        .ok_or_else(|| {
            ApiError::new_internal("The employment period vanished right after it was updated.")
        })?;
    Ok(Json(MutationBody::committed(
        new_operation_id(),
        employment_dto(&updated, wms_core::registers::today_local()),
    )))
}

pub async fn delete_employment_handler(
    State(state): State<crate::AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    NumericIdPair(welder_id, period_id): NumericIdPair,
    ApiJson(request): ApiJson<DeleteWorkforceRequest>,
) -> ApiResult<StatusCode> {
    let user = require_user(user.map(axum::Extension))?;
    require_welder(&state.pool, welder_id, &user).await?;
    let current = find_employment(&state.pool, period_id, user.org_id)
        .await?
        .filter(|row| row.welder_id == welder_id)
        .ok_or_else(|| ApiError::not_found("No such employment period."))?;
    let mut tx = state.pool.begin().await?;
    let row = crate::db::query(
        "WITH snapshot AS MATERIALIZED (
             SELECT to_jsonb(e)::text AS doc FROM welder_employment e
             WHERE e.id = $1 AND e.org_id = $2 AND e.welder_id = $3 AND e.deleted_at IS NULL
         )
         UPDATE welder_employment AS e
         SET deleted_at = now(), deleted_by = $4, updated_at = now(), updated_by = $4,
             version = e.version + 1
         FROM snapshot
         WHERE e.id = $1 AND e.org_id = $2 AND e.welder_id = $3 AND e.deleted_at IS NULL
           AND e.version = $5
         RETURNING snapshot.doc AS before_doc, to_jsonb(e)::text AS after_doc",
    )
    .bind(period_id)
    .bind(user.org_id)
    .bind(welder_id)
    .bind(user.id)
    .bind(request.version)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(row) = row else {
        tx.rollback().await.ok();
        return Err(employment_conflict(&state, &current, request.version, welder_id).await?);
    };
    let before_doc = audit_document(&row, "before_doc")?;
    let after_doc = audit_document(&row, "after_doc")?;
    record_audit(
        &mut tx,
        user.org_id,
        "welder_employment",
        "delete",
        Some(&before_doc),
        Some(&after_doc),
        user.id,
    )
    .await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}
