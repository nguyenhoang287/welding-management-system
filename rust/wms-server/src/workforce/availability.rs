use super::*;

pub async fn get_availability_handler(
    State(state): State<crate::AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    NumericId(welder_id): NumericId,
    ApiQuery(query): ApiQuery<AvailabilityQuery>,
) -> ApiResult<Json<AvailabilityResultDto>> {
    let user = require_user(user.map(axum::Extension))?;
    require_welder(&state.pool, welder_id, &user).await?;
    let on = parse_day(query.on.as_deref())?;
    let rows = list_availability(&state.pool, welder_id, user.org_id).await?;
    let blocks: Vec<_> = rows.iter().map(block_from_row).collect();
    let (status, reasons) = resolve_availability(&blocks, on);
    Ok(Json(AvailabilityResultDto {
        welder_id,
        on,
        status: status.clone(),
        reasons,
        blocks: rows
            .iter()
            .map(|row| availability_dto(row, &status))
            .collect(),
    }))
}

pub async fn list_availability_blocks_handler(
    State(state): State<crate::AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    NumericId(welder_id): NumericId,
) -> ApiResult<Json<Vec<AvailabilityDto>>> {
    let user = require_user(user.map(axum::Extension))?;
    require_welder(&state.pool, welder_id, &user).await?;
    let rows = list_availability(&state.pool, welder_id, user.org_id).await?;
    let blocks: Vec<_> = rows.iter().map(block_from_row).collect();
    let (status, _) = resolve_availability(&blocks, wms_core::registers::today_local());
    Ok(Json(
        rows.iter()
            .map(|row| availability_dto(row, &status))
            .collect(),
    ))
}

pub async fn create_availability_handler(
    State(state): State<crate::AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    NumericId(welder_id): NumericId,
    ApiJson(request): ApiJson<CreateAvailabilityRequest>,
) -> ApiResult<(StatusCode, Json<MutationBody<AvailabilityDto>>)> {
    let user = require_user(user.map(axum::Extension))?;
    require_child_welder(&state.pool, welder_id, request.welder_id, &user).await?;
    let block = AvailabilityBlockRuleInput {
        start: request.start_date,
        end: request.end_date,
        status: request.status.clone(),
        kind: request.kind.clone().unwrap_or_else(|| "Unavailable".into()),
        reason: request.reason.clone().unwrap_or_default(),
    };
    let mut errors = validate_availability(&block);
    if request.welder_id <= 0 {
        errors.push("Welder must be a positive integer.".into());
    }
    if !errors.is_empty() {
        return Err(ApiError::validation(availability_field_errors(errors)));
    }
    reject_overlapping_availability(&state, welder_id, &user, &block, None).await?;

    let mut tx = state.pool.begin().await?;
    let row = crate::db::query(
        "INSERT INTO availability_block
            (org_id, welder_id, start_date, end_date, kind, status, reason, notes, created_by, updated_by)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $9)
         RETURNING id, to_jsonb(availability_block)::text AS doc",
    )
    .bind(user.org_id)
    .bind(welder_id)
    .bind(request.start_date)
    .bind(request.end_date)
    .bind(request.kind.as_deref().unwrap_or("Unavailable"))
    .bind(clean(request.status.as_deref()))
    .bind(request.reason.as_deref().unwrap_or_default().trim())
    .bind(clean(request.notes.as_deref()))
    .bind(user.id)
    .fetch_one(&mut *tx)
    .await
    .map_err(|error| availability_unique_error(&error).unwrap_or_else(|| ApiError::from(error)))?;
    let id: i64 = row.get("id");
    let doc = audit_document(&row, "doc")?;
    record_audit(
        &mut tx,
        user.org_id,
        "availability_block",
        "create",
        None,
        Some(&doc),
        user.id,
    )
    .await?;
    tx.commit().await?;
    let created = find_availability(&state.pool, id, user.org_id)
        .await?
        .ok_or_else(|| {
            ApiError::new_internal("The availability block vanished right after it was written.")
        })?;
    Ok((
        StatusCode::CREATED,
        Json(MutationBody::committed(
            new_operation_id(),
            availability_dto(&created, "Available"),
        )),
    ))
}

pub async fn update_availability_handler(
    State(state): State<crate::AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    NumericIdPair(welder_id, block_id): NumericIdPair,
    ApiJson(request): ApiJson<UpdateAvailabilityRequest>,
) -> ApiResult<Json<MutationBody<AvailabilityDto>>> {
    let user = require_user(user.map(axum::Extension))?;
    require_welder(&state.pool, welder_id, &user).await?;
    let current = find_availability(&state.pool, block_id, user.org_id)
        .await?
        .filter(|row| row.welder_id == welder_id)
        .ok_or_else(|| ApiError::not_found("No such availability block."))?;
    let block = AvailabilityBlockRuleInput {
        start: Some(request.start_date.unwrap_or(current.start_date)),
        end: request.end_date.or(current.end_date),
        status: request.status.clone().or_else(|| current.status.clone()),
        kind: request.kind.clone().unwrap_or_else(|| current.kind.clone()),
        reason: request
            .reason
            .clone()
            .unwrap_or_else(|| current.reason.clone()),
    };
    let errors = validate_availability(&block);
    if !errors.is_empty() {
        return Err(ApiError::validation(availability_field_errors(errors)));
    }
    reject_overlapping_availability(&state, welder_id, &user, &block, Some(current.id)).await?;

    let mut tx = state.pool.begin().await?;
    let row = crate::db::query(
        "WITH snapshot AS MATERIALIZED (
             SELECT to_jsonb(a)::text AS doc FROM availability_block a
             WHERE a.id = $1 AND a.org_id = $2 AND a.welder_id = $3 AND a.deleted_at IS NULL
         )
         UPDATE availability_block AS a
         SET start_date = $4, end_date = $5, kind = $6, status = $7, reason = $8, notes = $9,
             updated_at = now(), updated_by = $10, version = a.version + 1
         FROM snapshot
         WHERE a.id = $1 AND a.org_id = $2 AND a.welder_id = $3 AND a.deleted_at IS NULL
           AND a.version = $11
         RETURNING snapshot.doc AS before_doc, to_jsonb(a)::text AS after_doc",
    )
    .bind(block_id)
    .bind(user.org_id)
    .bind(welder_id)
    .bind(block.start)
    .bind(block.end)
    .bind(&block.kind)
    .bind(request.status.as_deref().or(current.status.as_deref()))
    .bind(&block.reason)
    .bind(merged(request.notes.as_deref(), current.notes.as_deref()))
    .bind(user.id)
    .bind(request.version)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|error| availability_unique_error(&error).unwrap_or_else(|| ApiError::from(error)))?;
    let Some(row) = row else {
        tx.rollback().await.ok();
        return Err(availability_conflict(&state, &current, request.version, welder_id).await?);
    };
    let before_doc = audit_document(&row, "before_doc")?;
    let after_doc = audit_document(&row, "after_doc")?;
    record_audit(
        &mut tx,
        user.org_id,
        "availability_block",
        "update",
        Some(&before_doc),
        Some(&after_doc),
        user.id,
    )
    .await?;
    tx.commit().await?;
    let updated = find_availability(&state.pool, block_id, user.org_id)
        .await?
        .ok_or_else(|| {
            ApiError::new_internal("The availability block vanished right after it was updated.")
        })?;
    Ok(Json(MutationBody::committed(
        new_operation_id(),
        availability_dto(&updated, "Available"),
    )))
}

pub async fn delete_availability_handler(
    State(state): State<crate::AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    NumericIdPair(welder_id, block_id): NumericIdPair,
    ApiJson(request): ApiJson<DeleteWorkforceRequest>,
) -> ApiResult<StatusCode> {
    let user = require_user(user.map(axum::Extension))?;
    require_welder(&state.pool, welder_id, &user).await?;
    let current = find_availability(&state.pool, block_id, user.org_id)
        .await?
        .filter(|row| row.welder_id == welder_id)
        .ok_or_else(|| ApiError::not_found("No such availability block."))?;
    let mut tx = state.pool.begin().await?;
    let row = crate::db::query(
        "WITH snapshot AS MATERIALIZED (
             SELECT to_jsonb(a)::text AS doc FROM availability_block a
             WHERE a.id = $1 AND a.org_id = $2 AND a.welder_id = $3 AND a.deleted_at IS NULL
         )
         UPDATE availability_block AS a
         SET deleted_at = now(), deleted_by = $4, updated_at = now(), updated_by = $4,
             version = a.version + 1
         FROM snapshot
         WHERE a.id = $1 AND a.org_id = $2 AND a.welder_id = $3 AND a.deleted_at IS NULL
           AND a.version = $5
         RETURNING snapshot.doc AS before_doc, to_jsonb(a)::text AS after_doc",
    )
    .bind(block_id)
    .bind(user.org_id)
    .bind(welder_id)
    .bind(user.id)
    .bind(request.version)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(row) = row else {
        tx.rollback().await.ok();
        return Err(availability_conflict(&state, &current, request.version, welder_id).await?);
    };
    let before_doc = audit_document(&row, "before_doc")?;
    let after_doc = audit_document(&row, "after_doc")?;
    record_audit(
        &mut tx,
        user.org_id,
        "availability_block",
        "delete",
        Some(&before_doc),
        Some(&after_doc),
        user.id,
    )
    .await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}
