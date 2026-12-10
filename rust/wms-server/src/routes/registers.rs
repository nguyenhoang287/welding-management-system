use super::*;

pub(super) async fn list_materials(
    State(state): State<AppState>,
    ApiPath(code): ApiPath<String>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<crate::permission_gate::PermissionMap>,
    ApiQuery(query): ApiQuery<PageQuery>,
) -> ApiResult<Json<PagedBody<crate::materials::MaterialDto>>> {
    let user = require_user(user.map(axum::Extension))?;
    let project = crate::materials::find_project_by_code(&state.pool, &code, user.org_id).await?;
    crate::permission_gate::ensure(
        &user,
        &map,
        &project.code,
        crate::permissions::MATERIAL_VIEW,
    )?;
    let (page, size) = query.normalise();
    let project_id = project.id;

    let total: i64 = crate::db::query_scalar(
        "SELECT count(*) FROM material_item WHERE project_id = $1 AND deleted_at IS NULL",
    )
    .bind(project_id)
    .fetch_one(&state.pool)
    .await?;

    let rows = crate::db::query(
        "SELECT id, heat_no, mtc_no, description, grade, spec, size, qty, unit,
                received_date, location, extra_json AS extra, version
         FROM material_item
         WHERE project_id = $1 AND deleted_at IS NULL
         ORDER BY heat_no
         LIMIT $2 OFFSET $3",
    )
    .bind(project_id)
    .bind(size as i64)
    .bind(query.offset())
    .fetch_all(&state.pool)
    .await?;

    let items: Vec<crate::materials::MaterialDto> = rows
        .into_iter()
        .map(|row| crate::materials::MaterialRow {
            id: row.get("id"),
            project_id,
            heat_no: row.get("heat_no"),
            mtc_no: row.get("mtc_no"),
            description: row.get("description"),
            grade: row.get("grade"),
            spec: row.get("spec"),
            size: row.get("size"),
            qty: row.get("qty"),
            unit: row.get("unit"),
            received_date: row.get("received_date"),
            location: row.get("location"),
            extra_json: row.get("extra"),
            updated_at: chrono::DateTime::<chrono::Utc>::UNIX_EPOCH,
            updated_by: None,
            version: row.get("version"),
        })
        .map(|row| crate::materials::to_dto(&row))
        .collect();

    Ok(Json(PagedBody::new(items, total, page, size)))
}

pub(super) async fn create_material(
    State(state): State<AppState>,
    ApiPath(code): ApiPath<String>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    ApiJson(request): ApiJson<crate::materials::CreateMaterialRequest>,
) -> ApiResult<Response> {
    let user = require_user(user.map(axum::Extension))?;
    let project = crate::materials::find_project_by_code(&state.pool, &code, user.org_id).await?;
    crate::materials::ensure_write_permission(&state.pool, &user, &project.code).await?;
    let data = crate::materials::create(&state.pool, &project, &request, &user).await?;
    let body =
        crate::materials::MutationBody::committed(crate::materials::new_operation_id(), data);
    Ok((StatusCode::CREATED, Json(body)).into_response())
}

pub(super) async fn update_material(
    State(state): State<AppState>,
    NumericId(id): NumericId,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    ApiJson(request): ApiJson<crate::materials::UpdateMaterialRequest>,
) -> ApiResult<Json<crate::materials::MutationBody<crate::materials::MaterialDto>>> {
    let user = require_user(user.map(axum::Extension))?;
    let data = crate::materials::update(&state.pool, id, &request, &user).await?;
    Ok(Json(crate::materials::MutationBody::committed(
        crate::materials::new_operation_id(),
        data,
    )))
}

pub(super) async fn delete_material(
    State(state): State<AppState>,
    NumericId(id): NumericId,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    ApiJson(request): ApiJson<crate::materials::DeleteMaterialRequest>,
) -> ApiResult<StatusCode> {
    let user = require_user(user.map(axum::Extension))?;
    crate::materials::soft_delete(&state.pool, id, request.version, &user).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn get_material(
    State(state): State<AppState>,
    NumericId(id): NumericId,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
) -> ApiResult<Json<crate::materials::MaterialDto>> {
    let user = require_user(user.map(axum::Extension))?;
    let row = crate::materials::find_row(&state.pool, id)
        .await?
        .ok_or_else(|| ApiError::not_found("No such material."))?;
    let project =
        crate::materials::find_project_by_id(&state.pool, row.project_id, user.org_id).await?;
    crate::materials::ensure_view_permission(&state.pool, &user, &project.code).await?;
    Ok(Json(crate::materials::to_dto(&row)))
}

/// One drawing by id, with its supersede chain entry. The org fence runs
/// from the row BEFORE the DrawingView permission gate, so a drawing of
/// another organisation is indistinguishable from a missing one.
pub(super) async fn get_drawing(
    State(state): State<AppState>,
    NumericId(id): NumericId,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
) -> ApiResult<Json<crate::registers_write::DrawingDto>> {
    let user = require_user(user.map(axum::Extension))?;
    let row = crate::registers_write::find_drawing(&state.pool, id)
        .await?
        .ok_or_else(|| ApiError::not_found("No such drawing."))?;
    let project =
        crate::materials::find_project_by_id(&state.pool, row.project_id, user.org_id).await?;
    let map = crate::materials::load_permission_map(&state.pool, &user, &project.code).await?;
    crate::permission_gate::ensure(&user, &map, &project.code, crate::permissions::DRAWING_VIEW)?;
    Ok(Json(crate::registers_write::to_drawing_dto(&row)))
}

// ------------------------------------------------------- register writes
//
// Thin handlers: the gates, the transaction and the envelopes live in
// `registers_write`, one copy of each rule per register. The response shapes
// are the .NET ones — 201 for a create, 200 for a PATCH, 204 for a DELETE,
// and every success wrapped in the MutationResult envelope with `warnings`
// carried through (the CCCD and expiry suggestions never block a write but
// must reach the form that produced it).

pub(super) async fn create_welder(
    State(state): State<AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    ApiJson(request): ApiJson<crate::registers_write::CreateWelderRequest>,
) -> ApiResult<Response> {
    let user = require_user(user.map(axum::Extension))?;
    let (operation_id, data, warnings) =
        crate::registers_write::create_welder(&state.pool, &request, &user).await?;
    Ok((
        StatusCode::CREATED,
        Json(committed(operation_id, data, warnings)),
    )
        .into_response())
}

pub(super) async fn update_welder(
    State(state): State<AppState>,
    NumericId(id): NumericId,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    ApiJson(request): ApiJson<crate::registers_write::UpdateWelderRequest>,
) -> ApiResult<Json<serde_json::Value>> {
    let user = require_user(user.map(axum::Extension))?;
    let (operation_id, data, warnings) =
        crate::registers_write::update_welder(&state.pool, id, &request, &user).await?;
    Ok(Json(committed(operation_id, data, warnings)))
}

pub(super) async fn delete_welder(
    State(state): State<AppState>,
    NumericId(id): NumericId,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    ApiJson(request): ApiJson<crate::registers_write::DeleteRegisterRowRequest>,
) -> ApiResult<StatusCode> {
    let user = require_user(user.map(axum::Extension))?;
    crate::registers_write::delete_welder(&state.pool, id, request.version, &user).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// The nested create the contract actually defines (api-contract §3.1): a
/// certificate hangs under its welder. `NumericId` reads the welder from the
/// single `{id}` path segment — the same name the .NET `{id:long}` route uses,
/// so the matcher never meets two names for one position.
pub(super) async fn create_welder_certificate(
    State(state): State<AppState>,
    NumericId(welder_id): NumericId,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    ApiJson(request): ApiJson<crate::registers_write::CreateCertificateRequest>,
) -> ApiResult<Response> {
    let user = require_user(user.map(axum::Extension))?;
    let (operation_id, data, warnings) =
        crate::registers_write::create_certificate(&state.pool, welder_id, &request, &user).await?;
    Ok((
        StatusCode::CREATED,
        Json(committed(operation_id, data, warnings)),
    )
        .into_response())
}

pub(super) async fn update_certificate(
    State(state): State<AppState>,
    NumericId(id): NumericId,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    ApiJson(request): ApiJson<crate::registers_write::UpdateCertificateRequest>,
) -> ApiResult<Json<serde_json::Value>> {
    let user = require_user(user.map(axum::Extension))?;
    let (operation_id, data, warnings) =
        crate::registers_write::update_certificate(&state.pool, id, &request, &user).await?;
    Ok(Json(committed(operation_id, data, warnings)))
}

pub(super) async fn delete_certificate(
    State(state): State<AppState>,
    NumericId(id): NumericId,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    ApiJson(request): ApiJson<crate::registers_write::DeleteRegisterRowRequest>,
) -> ApiResult<StatusCode> {
    let user = require_user(user.map(axum::Extension))?;
    crate::registers_write::delete_certificate(&state.pool, id, request.version, &user).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn create_drawing(
    State(state): State<AppState>,
    ApiPath(code): ApiPath<String>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    ApiJson(request): ApiJson<crate::registers_write::CreateDrawingRequest>,
) -> ApiResult<Response> {
    let user = require_user(user.map(axum::Extension))?;
    let (operation_id, data) =
        crate::registers_write::create_drawing(&state.pool, &code, &request, &user).await?;
    Ok((
        StatusCode::CREATED,
        Json(committed(operation_id, data, Vec::new())),
    )
        .into_response())
}

pub(super) async fn update_drawing(
    State(state): State<AppState>,
    NumericId(id): NumericId,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    ApiJson(request): ApiJson<crate::registers_write::UpdateDrawingRequest>,
) -> ApiResult<Json<serde_json::Value>> {
    let user = require_user(user.map(axum::Extension))?;
    let (operation_id, data) =
        crate::registers_write::update_drawing(&state.pool, id, &request, &user).await?;
    Ok(Json(committed(operation_id, data, Vec::new())))
}

pub(super) async fn delete_drawing(
    State(state): State<AppState>,
    NumericId(id): NumericId,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    ApiJson(request): ApiJson<crate::registers_write::DeleteRegisterRowRequest>,
) -> ApiResult<StatusCode> {
    let user = require_user(user.map(axum::Extension))?;
    crate::registers_write::delete_drawing(&state.pool, id, request.version, &user).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn create_project(
    State(state): State<AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    ApiJson(request): ApiJson<crate::registers_write::CreateProjectRequest>,
) -> ApiResult<Response> {
    let user = require_user(user.map(axum::Extension))?;
    let (operation_id, data) =
        crate::registers_write::create_project(&state.pool, &request, &user).await?;
    Ok((
        StatusCode::CREATED,
        Json(committed(operation_id, data, Vec::new())),
    )
        .into_response())
}

pub(super) async fn update_project(
    State(state): State<AppState>,
    ApiPath(code): ApiPath<String>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    ApiJson(request): ApiJson<crate::registers_write::UpdateProjectRequest>,
) -> ApiResult<Json<serde_json::Value>> {
    let user = require_user(user.map(axum::Extension))?;
    let (operation_id, data) =
        crate::registers_write::update_project(&state.pool, &code, &request, &user).await?;
    Ok(Json(committed(operation_id, data, Vec::new())))
}

pub(super) async fn list_drawings(
    State(state): State<AppState>,
    ApiPath(code): ApiPath<String>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<crate::permission_gate::PermissionMap>,
    ApiQuery(query): ApiQuery<PageQuery>,
) -> ApiResult<Json<PagedBody<serde_json::Value>>> {
    let user = require_user(user.map(axum::Extension))?;
    let project = crate::materials::find_project_by_code(&state.pool, &code, user.org_id).await?;
    crate::permission_gate::ensure(&user, &map, &project.code, crate::permissions::DRAWING_VIEW)?;
    let (page, size) = query.normalise();
    let project_id = project.id;

    let total: i64 = crate::db::query_scalar(
        "SELECT count(*) FROM drawing WHERE project_id = $1 AND deleted_at IS NULL",
    )
    .bind(project_id)
    .fetch_one(&state.pool)
    .await?;

    let rows = crate::db::query(
        "SELECT id, number, revision, title, discipline, status, issue_date, received_date,
                supersedes_id, file_rel, file_blob_sha256, file_bytes, notes, extra_json AS extra, version
         FROM drawing
         WHERE project_id = $1 AND deleted_at IS NULL
         ORDER BY number, revision
         LIMIT $2 OFFSET $3",
    )
    .bind(project_id)
    .bind(size as i64)
    .bind(query.offset())
    .fetch_all(&state.pool)
    .await?;

    let items: Vec<serde_json::Value> = rows
        .into_iter()
        .map(|row| {
            serde_json::json!({
                "id": row.get::<i64, _>("id"),
                "number": row.get::<String, _>("number"),
                "revision": row.get::<String, _>("revision"),
                "title": row.get::<Option<String>, _>("title"),
                "discipline": row.get::<Option<String>, _>("discipline"),
                "status": row.get::<String, _>("status"),
                "issueDate": row.get::<Option<chrono::NaiveDate>, _>("issue_date"),
                "receivedDate": row.get::<Option<chrono::NaiveDate>, _>("received_date"),
                "supersedesId": row.get::<Option<i64>, _>("supersedes_id"),
                "fileRel": row.get::<Option<String>, _>("file_rel"),
                "fileBlobSha256": row.get::<Option<String>, _>("file_blob_sha256"),
                "fileBytes": row.get::<Option<i32>, _>("file_bytes"),
                "notes": row.get::<Option<String>, _>("notes"),
                "extra": row.get::<Option<serde_json::Value>, _>("extra"),
                "version": row.get::<i32, _>("version"),
            })
        })
        .collect();

    Ok(Json(PagedBody::new(items, total, page, size)))
}

/// The welder roster: COMPANY-wide, so it names no project and needs only a session.
pub(super) async fn list_welders(
    State(state): State<AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    ApiQuery(query): ApiQuery<PageQuery>,
) -> ApiResult<Json<PagedBody<serde_json::Value>>> {
    let user = require_user(user.map(axum::Extension))?;
    let (page, size) = query.normalise();

    // Search both name and identity number, like PeopleService. A LIKE wildcard in
    // user input is literal, so `%` and `_` cannot widen the roster unexpectedly.
    let filter = query.q.as_deref().map(|text| {
        let escaped = text
            .trim()
            .replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_");
        format!("%{escaped}%")
    });
    let statuses = query
        .status
        .as_deref()
        .map(|value| {
            value
                .split(',')
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .filter(|values| !values.is_empty());

    let total: i64 = crate::db::query_scalar(
        "SELECT count(*) FROM welder
         WHERE org_id = $3 AND deleted_at IS NULL
           AND ($1::text IS NULL OR name::text ILIKE $1 ESCAPE E'\\\\'
                OR id_number ILIKE $1 ESCAPE E'\\\\')
           AND (COALESCE(cardinality($2::text[]), 0) = 0 OR status = ANY($2))",
    )
    .bind(&filter)
    .bind(&statuses)
    .bind(user.org_id)
    .fetch_one(&state.pool)
    .await?;

    let rows = crate::db::query(
        "SELECT id, name, dob, id_number, phone, photo_rel, notes, status,
                created_at, created_by, updated_at, updated_by, version
         FROM welder
         WHERE org_id = $5 AND deleted_at IS NULL
           AND ($1::text IS NULL OR name::text ILIKE $1 ESCAPE E'\\\\'
                OR id_number ILIKE $1 ESCAPE E'\\\\')
           AND (COALESCE(cardinality($2::text[]), 0) = 0 OR status = ANY($2))
         ORDER BY name, id
         LIMIT $3 OFFSET $4",
    )
    .bind(&filter)
    .bind(&statuses)
    .bind(size as i64)
    .bind(query.offset())
    .bind(user.org_id)
    .fetch_all(&state.pool)
    .await?;

    let items: Vec<serde_json::Value> = rows
        .into_iter()
        .map(|row| {
            serde_json::json!({
                "id": row.get::<i64, _>("id"),
                "name": row.get::<String, _>("name"),
                "dob": row.get::<Option<chrono::NaiveDate>, _>("dob"),
                "idNumber": row.get::<Option<String>, _>("id_number"),
                "phone": row.get::<Option<String>, _>("phone"),
                "photoRel": row.get::<Option<String>, _>("photo_rel"),
                "notes": row.get::<Option<String>, _>("notes"),
                "status": row.get::<String, _>("status"),
                "createdAt": dotnet_utc_json(row.get::<chrono::DateTime<chrono::Utc>, _>("created_at")),
                "createdBy": row.get::<Option<i64>, _>("created_by"),
                "updatedAt": dotnet_utc_json(row.get::<chrono::DateTime<chrono::Utc>, _>("updated_at")),
                "updatedBy": row.get::<Option<i64>, _>("updated_by"),
                "version": row.get::<i32, _>("version"),
            })
        })
        .collect();

    Ok(Json(PagedBody::new(items, total, page, size)))
}

pub(super) async fn list_certificates(
    State(state): State<AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    ApiQuery(query): ApiQuery<PageQuery>,
) -> ApiResult<Json<PagedBody<serde_json::Value>>> {
    let user = require_user(user.map(axum::Extension))?;
    let (page, size) = query.normalise();

    let total: i64 = crate::db::query_scalar(
        "SELECT count(*) FROM certificate WHERE org_id = $1 AND deleted_at IS NULL",
    )
    .bind(user.org_id)
    .fetch_one(&state.pool)
    .await?;

    // Certificates are company-wide; the org has no timezone column yet, so
    // the due bucket uses UTC rather than the server's local clock.
    let today = chrono::Utc::now().date_naive();
    let soon = 30;
    let rows = crate::db::query(
        "SELECT id, welder_id, discipline, process, position, code, base_metal, od_range,
                thickness_range, backing, consumable_range, date_of_test, valid_until,
                expiry_date, issuer_cert_no, wqt_ref, issued_in_project, origin,
                qualified_position, note, superseded_by,
                CASE
                    WHEN superseded_by IS NOT NULL THEN 'Superseded'
                    WHEN valid_until < $3 THEN 'Expired'
                    WHEN valid_until <= $3 + $4 THEN 'Expiring Soon'
                    ELSE 'Active'
                END AS status,
                created_at, created_by, updated_at, updated_by, version
         FROM certificate
         WHERE org_id = $5 AND deleted_at IS NULL
         ORDER BY valid_until, id
         LIMIT $1 OFFSET $2",
    )
    .bind(size as i64)
    .bind(query.offset())
    .bind(today)
    .bind(soon)
    .bind(user.org_id)
    .fetch_all(&state.pool)
    .await?;

    let items: Vec<serde_json::Value> = rows
        .into_iter()
        .map(|row| {
            serde_json::json!({
                "id": row.get::<i64, _>("id"),
                "welderId": row.get::<i64, _>("welder_id"),
                "discipline": row.get::<String, _>("discipline"),
                "process": row.get::<String, _>("process"),
                "position": row.get::<String, _>("position"),
                "code": row.get::<String, _>("code"),
                "baseMetal": row.get::<Option<String>, _>("base_metal"),
                "odRange": row.get::<Option<String>, _>("od_range"),
                "thicknessRange": row.get::<Option<String>, _>("thickness_range"),
                "backing": row.get::<Option<String>, _>("backing"),
                "consumableRange": row.get::<Option<String>, _>("consumable_range"),
                "dateOfTest": row.get::<chrono::NaiveDate, _>("date_of_test"),
                "validUntil": row.get::<chrono::NaiveDate, _>("valid_until"),
                "expiryDate": row.get::<Option<chrono::NaiveDate>, _>("expiry_date"),
                "issuerCertNo": row.get::<Option<String>, _>("issuer_cert_no"),
                "wqtRef": row.get::<Option<String>, _>("wqt_ref"),
                "issuedInProject": row.get::<Option<String>, _>("issued_in_project"),
                "origin": row.get::<String, _>("origin"),
                "qualifiedPosition": row.get::<Option<String>, _>("qualified_position"),
                "note": row.get::<Option<String>, _>("note"),
                "supersededBy": row.get::<Option<i64>, _>("superseded_by"),
                "status": row.get::<String, _>("status"),
                "createdAt": dotnet_utc_json(row.get::<chrono::DateTime<chrono::Utc>, _>("created_at")),
                "createdBy": row.get::<Option<i64>, _>("created_by"),
                "updatedAt": dotnet_utc_json(row.get::<chrono::DateTime<chrono::Utc>, _>("updated_at")),
                "updatedBy": row.get::<Option<i64>, _>("updated_by"),
                "version": row.get::<i32, _>("version"),
            })
        })
        .collect();

    Ok(Json(PagedBody::new(items, total, page, size)))
}
