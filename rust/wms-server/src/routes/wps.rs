use super::*;

pub(super) async fn resolve_wps_review(
    State(state): State<AppState>,
    ApiPath(code): ApiPath<String>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    ApiJson(request): ApiJson<wms_contract::wps::ResolveWpsReviewRequest>,
) -> ApiResult<Json<serde_json::Value>> {
    let user = require_user(user.map(axum::Extension))?;
    let (operation_id, updated) =
        crate::registers_write::resolve_review(&state.pool, &code, &request, &user).await?;
    Ok(Json(committed(
        operation_id,
        serde_json::json!({ "updated": updated }),
        Vec::new(),
    )))
}

pub(super) async fn create_wps(
    State(state): State<AppState>,
    ApiPath(code): ApiPath<String>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    ApiJson(request): ApiJson<wms_contract::wps::CreateWpsDocumentRequest>,
) -> ApiResult<Response> {
    let user = require_user(user.map(axum::Extension))?;
    let (operation_id, data) =
        crate::registers_write::create_wps(&state.pool, &code, &request, &user).await?;
    Ok((
        StatusCode::CREATED,
        Json(committed(operation_id, data, Vec::new())),
    )
        .into_response())
}

pub(super) async fn update_wps(
    State(state): State<AppState>,
    NumericId(id): NumericId,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    ApiJson(request): ApiJson<wms_contract::wps::UpdateWpsDocumentRequest>,
) -> ApiResult<Json<serde_json::Value>> {
    let user = require_user(user.map(axum::Extension))?;
    let (operation_id, data) =
        crate::registers_write::update_wps(&state.pool, id, &request, &user).await?;
    Ok(Json(committed(operation_id, data, Vec::new())))
}

pub(super) async fn delete_wps(
    State(state): State<AppState>,
    NumericId(id): NumericId,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    ApiJson(request): ApiJson<crate::registers_write::DeleteRegisterRowRequest>,
) -> ApiResult<StatusCode> {
    let user = require_user(user.map(axum::Extension))?;
    crate::registers_write::delete_wps(&state.pool, id, request.version, &user).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn create_wps_revision(
    State(state): State<AppState>,
    NumericId(id): NumericId,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    ApiJson(request): ApiJson<wms_contract::wps::CreateWpsRevisionRequest>,
) -> ApiResult<Response> {
    let user = require_user(user.map(axum::Extension))?;
    let (operation_id, data) =
        crate::registers_write::create_revision(&state.pool, id, &request, &user).await?;
    Ok((
        StatusCode::CREATED,
        Json(committed(operation_id, data, Vec::new())),
    )
        .into_response())
}

pub(super) async fn update_wps_revision(
    State(state): State<AppState>,
    NumericId(id): NumericId,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    ApiJson(request): ApiJson<wms_contract::wps::UpdateWpsRevisionRequest>,
) -> ApiResult<Json<serde_json::Value>> {
    let user = require_user(user.map(axum::Extension))?;
    let (operation_id, data) =
        crate::registers_write::update_revision(&state.pool, id, &request, &user).await?;
    Ok(Json(committed(operation_id, data, Vec::new())))
}

pub(super) async fn delete_wps_revision(
    State(state): State<AppState>,
    NumericId(id): NumericId,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    ApiJson(request): ApiJson<crate::registers_write::DeleteRegisterRowRequest>,
) -> ApiResult<StatusCode> {
    let user = require_user(user.map(axum::Extension))?;
    crate::registers_write::delete_revision(&state.pool, id, request.version, &user).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `POST /api/v1/wps/revisions/{id}:approve` and `:obsolete`.
///
/// <para>One handler for both verbs because the router captures the whole
/// segment as `{id}`; the action is the suffix after the colon, exactly like
/// the task actions.</para>
pub(super) async fn wps_revision_action(
    State(state): State<AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    ApiPath(tail): ApiPath<String>,
    ApiJson(body): ApiJson<serde_json::Value>,
) -> ApiResult<Json<serde_json::Value>> {
    let user = require_user(user.map(axum::Extension))?;
    let (raw_id, action) = tail
        .split_once(':')
        .ok_or_else(|| ApiError::not_found("No such WPS revision action."))?;
    let id: i64 = raw_id
        .parse()
        .map_err(|_| ApiError::not_found("No such WPS revision."))?;
    let request: wms_contract::wps::WpsRevisionActionRequest = serde_json::from_value(body)
        .map_err(|error| ApiError::malformed_request(error.to_string()))?;
    let (operation_id, data) = match action {
        "approve" => {
            crate::registers_write::approve_revision(&state.pool, id, &request, &user).await?
        }
        "obsolete" => {
            crate::registers_write::obsolete_revision(&state.pool, id, &request, &user).await?
        }
        _ => return Err(ApiError::not_found("No such WPS revision action.")),
    };
    Ok(Json(committed(operation_id, data, Vec::new())))
}
