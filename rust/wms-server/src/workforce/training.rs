use super::*;

pub async fn list_training_handler(
    State(state): State<crate::AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    NumericId(welder_id): NumericId,
) -> ApiResult<Json<Vec<TrainingDto>>> {
    let user = require_user(user.map(axum::Extension))?;
    require_welder(&state.pool, welder_id, &user).await?;
    let rows = list_training(&state.pool, welder_id, user.org_id).await?;
    let today = wms_core::registers::today_local();
    Ok(Json(
        rows.iter().map(|row| training_dto(row, today)).collect(),
    ))
}

pub async fn create_training_handler(
    State(state): State<crate::AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    NumericId(welder_id): NumericId,
    ApiJson(request): ApiJson<CreateTrainingRequest>,
) -> ApiResult<(StatusCode, Json<MutationBody<TrainingDto>>)> {
    let user = require_user(user.map(axum::Extension))?;
    require_child_welder(&state.pool, welder_id, request.welder_id, &user).await?;
    let errors = validate_training(
        request.welder_id,
        request.training_type.as_deref(),
        request.provider.as_deref(),
        request.completed_date,
        request.valid_until,
        request.certificate_ref.as_deref(),
        request.notes.as_deref(),
    );
    if !errors.is_empty() {
        return Err(ApiError::validation(training_field_errors(errors)));
    }
    let training_type = request
        .training_type
        .as_deref()
        .unwrap_or_default()
        .trim()
        .to_string();
    let mut tx = state.pool.begin().await?;
    let row = crate::db::query(
        "INSERT INTO training_record
            (org_id, welder_id, training_type, provider, completed_date, valid_until,
             certificate_ref, notes, created_by, updated_by)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $9)
         RETURNING id, to_jsonb(training_record)::text AS doc",
    )
    .bind(user.org_id)
    .bind(welder_id)
    .bind(&training_type)
    .bind(clean(request.provider.as_deref()))
    .bind(request.completed_date)
    .bind(request.valid_until)
    .bind(clean(request.certificate_ref.as_deref()))
    .bind(clean(request.notes.as_deref()))
    .bind(user.id)
    .fetch_one(&mut *tx)
    .await
    .map_err(|error| training_unique_error(&error).unwrap_or_else(|| ApiError::from(error)))?;
    let id: i64 = row.get("id");
    let doc = audit_document(&row, "doc")?;
    record_audit(
        &mut tx,
        user.org_id,
        "training_record",
        "create",
        None,
        Some(&doc),
        user.id,
    )
    .await?;
    tx.commit().await?;
    let created = find_training(&state.pool, id, user.org_id)
        .await?
        .ok_or_else(|| {
            ApiError::new_internal("The training record vanished right after it was written.")
        })?;
    Ok((
        StatusCode::CREATED,
        Json(MutationBody::committed(
            new_operation_id(),
            training_dto(&created, wms_core::registers::today_local()),
        )),
    ))
}

pub async fn update_training_handler(
    State(state): State<crate::AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    NumericIdPair(welder_id, training_id): NumericIdPair,
    ApiJson(request): ApiJson<UpdateTrainingRequest>,
) -> ApiResult<Json<MutationBody<TrainingDto>>> {
    let user = require_user(user.map(axum::Extension))?;
    require_welder(&state.pool, welder_id, &user).await?;
    let current = find_training(&state.pool, training_id, user.org_id)
        .await?
        .filter(|row| row.welder_id == welder_id)
        .ok_or_else(|| ApiError::not_found("No such training record."))?;
    let training_type = request
        .training_type
        .clone()
        .unwrap_or_else(|| current.training_type.clone());
    let provider = request
        .provider
        .clone()
        .or_else(|| current.provider.clone());
    let completed = request.completed_date.unwrap_or(current.completed_date);
    let valid_until = request.valid_until.or(current.valid_until);
    let certificate_ref = request
        .certificate_ref
        .clone()
        .or_else(|| current.certificate_ref.clone());
    let notes = request.notes.clone().or_else(|| current.notes.clone());
    let errors = validate_training(
        current.welder_id,
        Some(&training_type),
        provider.as_deref(),
        Some(completed),
        valid_until,
        certificate_ref.as_deref(),
        notes.as_deref(),
    );
    if !errors.is_empty() {
        return Err(ApiError::validation(training_field_errors(errors)));
    }
    let mut tx = state.pool.begin().await?;
    let row = crate::db::query(
        "WITH snapshot AS MATERIALIZED (
             SELECT to_jsonb(t)::text AS doc FROM training_record t
             WHERE t.id = $1 AND t.org_id = $2 AND t.welder_id = $3 AND t.deleted_at IS NULL
         )
         UPDATE training_record AS t
         SET training_type = $4, provider = $5, completed_date = $6, valid_until = $7,
             certificate_ref = $8, notes = $9,
             updated_at = now(), updated_by = $10, version = t.version + 1
         FROM snapshot
         WHERE t.id = $1 AND t.org_id = $2 AND t.welder_id = $3 AND t.deleted_at IS NULL
           AND t.version = $11
         RETURNING snapshot.doc AS before_doc, to_jsonb(t)::text AS after_doc",
    )
    .bind(training_id)
    .bind(user.org_id)
    .bind(welder_id)
    .bind(training_type.trim())
    .bind(merged(
        request.provider.as_deref(),
        current.provider.as_deref(),
    ))
    .bind(completed)
    .bind(valid_until)
    .bind(merged(
        request.certificate_ref.as_deref(),
        current.certificate_ref.as_deref(),
    ))
    .bind(merged(request.notes.as_deref(), current.notes.as_deref()))
    .bind(user.id)
    .bind(request.version)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|error| training_unique_error(&error).unwrap_or_else(|| ApiError::from(error)))?;
    let Some(row) = row else {
        tx.rollback().await.ok();
        return Err(training_conflict(&state, &current, request.version, welder_id).await?);
    };
    let before_doc = audit_document(&row, "before_doc")?;
    let after_doc = audit_document(&row, "after_doc")?;
    record_audit(
        &mut tx,
        user.org_id,
        "training_record",
        "update",
        Some(&before_doc),
        Some(&after_doc),
        user.id,
    )
    .await?;
    tx.commit().await?;
    let updated = find_training(&state.pool, training_id, user.org_id)
        .await?
        .ok_or_else(|| {
            ApiError::new_internal("The training record vanished right after it was updated.")
        })?;
    Ok(Json(MutationBody::committed(
        new_operation_id(),
        training_dto(&updated, wms_core::registers::today_local()),
    )))
}

pub async fn delete_training_handler(
    State(state): State<crate::AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    NumericIdPair(welder_id, training_id): NumericIdPair,
    ApiJson(request): ApiJson<DeleteWorkforceRequest>,
) -> ApiResult<StatusCode> {
    let user = require_user(user.map(axum::Extension))?;
    require_welder(&state.pool, welder_id, &user).await?;
    let current = find_training(&state.pool, training_id, user.org_id)
        .await?
        .filter(|row| row.welder_id == welder_id)
        .ok_or_else(|| ApiError::not_found("No such training record."))?;
    let mut tx = state.pool.begin().await?;
    let row = crate::db::query(
        "WITH snapshot AS MATERIALIZED (
             SELECT to_jsonb(t)::text AS doc FROM training_record t
             WHERE t.id = $1 AND t.org_id = $2 AND t.welder_id = $3 AND t.deleted_at IS NULL
         )
         UPDATE training_record AS t
         SET deleted_at = now(), deleted_by = $4, updated_at = now(), updated_by = $4,
             version = t.version + 1
         FROM snapshot
         WHERE t.id = $1 AND t.org_id = $2 AND t.welder_id = $3 AND t.deleted_at IS NULL
           AND t.version = $5
         RETURNING snapshot.doc AS before_doc, to_jsonb(t)::text AS after_doc",
    )
    .bind(training_id)
    .bind(user.org_id)
    .bind(welder_id)
    .bind(user.id)
    .bind(request.version)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(row) = row else {
        tx.rollback().await.ok();
        return Err(training_conflict(&state, &current, request.version, welder_id).await?);
    };
    let before_doc = audit_document(&row, "before_doc")?;
    let after_doc = audit_document(&row, "after_doc")?;
    record_audit(
        &mut tx,
        user.org_id,
        "training_record",
        "delete",
        Some(&before_doc),
        Some(&after_doc),
        user.id,
    )
    .await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn get_readiness_handler(
    State(state): State<crate::AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    NumericId(welder_id): NumericId,
    ApiQuery(query): ApiQuery<ReadinessQuery>,
) -> ApiResult<Json<ReadinessDto>> {
    let user = require_user(user.map(axum::Extension))?;
    let welder = require_welder(&state.pool, welder_id, &user).await?;
    let on = parse_day(query.on.as_deref())?;
    let employment = list_employment(&state.pool, welder_id, user.org_id).await?;
    let availability = list_availability(&state.pool, welder_id, user.org_id).await?;
    let certificates = crate::db::query(
        "SELECT valid_until, superseded_by FROM certificate
         WHERE welder_id = $1 AND org_id = $2 AND deleted_at IS NULL
         ORDER BY valid_until, id",
    )
    .bind(welder_id)
    .bind(user.org_id)
    .fetch_all(&state.pool)
    .await?
    .into_iter()
    .map(|row| {
        let valid_until: NaiveDate = row.get("valid_until");
        let superseded_by: Option<i64> = row.get("superseded_by");
        // Reuse the shared historical standing rule; no second SQL CASE is allowed.
        wms_core::registers::cert_computed_status(valid_until, superseded_by, on).to_string()
    })
    .collect::<Vec<String>>();
    let periods: Vec<_> = employment.iter().map(EmploymentPeriod::from_row).collect();
    let blocks: Vec<_> = availability.iter().map(block_from_row).collect();
    let (status, reasons, warnings) = assess_readiness(
        on,
        &welder.status,
        &periods,
        &blocks,
        &certificates,
        query.require_qualification.unwrap_or(true),
    );
    Ok(Json(ReadinessDto {
        welder_id,
        name: welder.name,
        on,
        status,
        reasons,
        warnings,
    }))
}
