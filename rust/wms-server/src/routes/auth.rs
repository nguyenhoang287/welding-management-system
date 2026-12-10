use super::*;

#[derive(Debug, Deserialize)]
pub(super) struct RefreshBody {
    #[serde(rename = "refreshToken", default)]
    refresh_token: String,
}

pub(super) async fn login(
    State(state): State<AppState>,
    ApiJson(request): ApiJson<SignInRequest>,
) -> ApiResult<Json<SessionTokens>> {
    let tokens = Sessions::new(&state.pool)
        .sign_in(
            &request.username,
            &request.password,
            request.device_label.as_deref(),
        )
        .await?;
    Ok(Json(tokens))
}

pub(super) async fn refresh(
    State(state): State<AppState>,
    ApiJson(body): ApiJson<RefreshBody>,
) -> ApiResult<Json<SessionTokens>> {
    let tokens = Sessions::new(&state.pool)
        .refresh(&body.refresh_token, None)
        .await?;
    Ok(Json(tokens))
}

pub(super) async fn logout(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> ApiResult<StatusCode> {
    if let Some(token) = bearer_token(&headers) {
        Sessions::new(&state.pool).logout(&token).await?;
    }
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Serialize)]
pub(super) struct MeBody {
    pub(super) id: i64,
    #[serde(rename = "orgId")]
    pub(super) org_id: i64,
    pub(super) username: String,
    #[serde(rename = "displayName")]
    pub(super) display_name: String,
    pub(super) role: String,
    #[serde(rename = "authenticationMethod")]
    pub(super) authentication_method: String,
    #[serde(rename = "projectCodes")]
    pub(super) project_codes: Vec<String>,
    #[serde(rename = "can")]
    pub(super) can: MeCapabilities,
}

#[derive(Debug, Serialize)]
pub(super) struct MeCapabilities {
    #[serde(rename = "manageUsers")]
    pub(super) manage_users: bool,
    #[serde(rename = "managePeople")]
    pub(super) manage_people: bool,
    #[serde(rename = "manageTasks")]
    pub(super) manage_tasks: bool,
    #[serde(rename = "exportSensitive")]
    pub(super) export_sensitive: bool,
    #[serde(rename = "restoreBackup")]
    pub(super) restore_backup: bool,
    #[serde(rename = "deleteProject")]
    pub(super) delete_project: bool,
    #[serde(rename = "clearData")]
    pub(super) clear_data: bool,
}

pub(super) async fn me(
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
) -> ApiResult<Json<MeBody>> {
    let user = require_user(user.map(axum::Extension))?;
    let can_manage = user.is_admin();
    Ok(Json(MeBody {
        id: user.id,
        org_id: user.org_id,
        username: user.username,
        display_name: user.display_name,
        role: user.role,
        authentication_method: "Password".into(),
        project_codes: user.project_codes,
        can: MeCapabilities {
            manage_users: can_manage,
            manage_people: can_manage,
            manage_tasks: can_manage,
            export_sensitive: can_manage,
            restore_backup: can_manage,
            delete_project: can_manage,
            clear_data: can_manage,
        },
    }))
}

pub(super) const PROJECT_LIST_QUERY: &str =
    "SELECT p.id, p.code, p.name, p.client, p.location, p.site,
                p.id_prefix, p.id_width, p.cert_no_prefix, p.cert_no_width, p.timezone, p.version
         FROM project p
         WHERE p.org_id = $3
           AND p.deleted_at IS NULL
           AND ($1 OR EXISTS (
                 SELECT 1 FROM project_member pm
                 WHERE pm.project_id = p.id AND pm.user_id = $2
                   AND pm.org_id = p.org_id))
         ORDER BY p.code, p.id";

pub(super) const PROJECT_GET_QUERY: &str = "SELECT id, code, name, client, location, site,
                id_prefix, id_width, cert_no_prefix, cert_no_width, timezone, version
         FROM project WHERE code = $1 AND org_id = $2 AND deleted_at IS NULL";

#[derive(Debug, Deserialize)]
pub(super) struct AuditQuery {
    #[serde(default)]
    entity: Option<String>,
    #[serde(rename = "entityId", default)]
    entity_id: Option<String>,
    #[serde(default)]
    action: Option<String>,
    #[serde(rename = "operationId", default)]
    operation_id: Option<String>,
    #[serde(rename = "actorId", default)]
    actor_id: Option<i64>,
    #[serde(default)]
    page: Option<i32>,
    #[serde(rename = "pageSize", default)]
    page_size: Option<i32>,
}

pub(super) async fn list_audit(
    State(state): State<AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    ApiQuery(query): ApiQuery<AuditQuery>,
) -> ApiResult<Json<PagedBody<crate::audit::AuditEntry>>> {
    let user = require_user(user.map(axum::Extension))?;
    crate::audit::ensure_admin(&user)?;
    let paging = PageQuery {
        page: query.page,
        page_size: query.page_size,
        q: None,
        status: None,
    };
    let (page, size) = paging.normalise();
    let filter = crate::audit::AuditFilter {
        entity: query.entity,
        entity_id: query.entity_id,
        action: query.action,
        operation_id: query.operation_id,
        actor_id: query.actor_id,
    };
    let (items, total) = crate::audit::list(&state.pool, user.org_id, &filter, page, size).await?;
    Ok(Json(PagedBody::new(items, total, page, size)))
}

pub(super) async fn get_audit(
    crate::http_errors::NumericId(id): crate::http_errors::NumericId,
    State(state): State<AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
) -> ApiResult<Json<crate::audit::AuditEntry>> {
    let user = require_user(user.map(axum::Extension))?;
    crate::audit::ensure_admin(&user)?;
    Ok(Json(crate::audit::get(&state.pool, id, user.org_id).await?))
}
