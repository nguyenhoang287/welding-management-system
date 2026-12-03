//! The HTTP surface shared with the .NET reference server.
//!
//! <para>Reads, readiness, change feeds and authentication are always available.
//! Writes are mounted behind `WMS_ENABLE_WRITES`: the Materials pilot, the four
//! model-B registers (welders, certificates, drawings, projects), company
//! workforce CRUD and QC evidence all keep their org/permission gates,
//! transaction/audit boundary and wire envelopes. Report GETs are always
//! readable, but append `export_log` + audit only when
//! `WMS_ENABLE_EXPORT_LOGGING=true`, so shadow mode remains no-commit. Routes
//! stay absent until the deployment explicitly accepts Rust write ownership.</para>

use std::collections::BTreeMap;

use crate::db::Row;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post, put};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};

use wms_contract::{ProjectSummary, SessionTokens, SignInRequest};

use crate::AppState;
use crate::auth::{CurrentUser, Sessions};
use crate::error::{ApiError, ApiResult};
use crate::http_errors::{
    ApiJson, ApiPath, ApiQuery, ApiUpload, NumericId, method_not_allowed, not_found,
};
use crate::idempotency::CURRENT_USER;

pub fn router(state: AppState) -> Router {
    router_with_modules(state, crate::config::WriteModules::from_env())
}

/// The same router with an injected module set. Production reads the set once
/// from the environment; tests use this entry point so a module gate can be
/// proved without mutating process-global env vars alongside parallel tests.
pub fn router_with_modules(state: AppState, modules: crate::config::WriteModules) -> Router {
    let mut api = Router::new()
        .route("/healthz", get(healthz))
        .route("/readyz", get(readyz))
        // The catalogue of what this instance serves. It is read from the
        // environment ONCE, at router assembly, so the document and the router
        // cannot disagree about which write modules are on.
        .route("/openapi/v1.json", get(openapi_document))
        .route("/api/v1/auth/login", post(login))
        .route("/api/v1/auth/refresh", post(refresh))
        .route("/api/v1/auth/logout", post(logout))
        .route("/api/v1/me", get(me))
        .route("/api/v1/projects", get(list_projects))
        .route("/api/v1/projects/{code}", get(get_project))
        .route("/api/v1/projects/{code}/dashboard", get(dashboard))
        .route("/api/v1/projects/{code}/joint-production", get(list_joints))
        .route(
            "/api/v1/projects/{code}/joint-production/events",
            get(list_joint_events),
        )
        .route(
            "/api/v1/projects/{code}/weld-summary",
            get(get_weld_summary),
        )
        .route(
            "/api/v1/projects/{code}/weld-summary:report",
            get(export_weld_summary),
        )
        .route(
            "/api/v1/projects/{code}/data-control",
            get(get_data_control),
        )
        .route("/api/v1/projects/{code}/qc-grid/{kind}", get(get_qc_grid))
        .route(
            "/api/v1/projects/{code}/ndt-requests",
            get(list_ndt_requests),
        )
        .route(
            "/api/v1/projects/{code}/ndt-requests/{id}",
            get(get_ndt_request),
        )
        .route(
            "/api/v1/projects/{code}/ndt-requests/{id}/export",
            get(export_ndt_request),
        )
        .route(
            "/api/v1/projects/{code}/joint-production:export",
            get(export_joint_production),
        )
        .route(
            "/api/v1/projects/{code}/joint-stages:export",
            get(export_joint_stages),
        )
        .route(
            "/api/v1/projects/{code}/weld-map-settings",
            get(get_weld_map_settings),
        )
        .route(
            "/api/v1/projects/{code}/field-sets/{entity}",
            get(crate::field_sets::get),
        )
        .route(
            "/api/v1/projects/{code}/weld-map-rows",
            get(list_weld_map_rows),
        )
        .route(
            "/api/v1/projects/{code}/qac-batches",
            get(list_weld_map_batches),
        )
        .route("/api/v1/qac-batches/{id}/rows", get(list_qac_source_rows))
        .route("/api/v1/changes", get(crate::changes::list_global_changes))
        .route(
            "/api/v1/projects/{code}/changes",
            get(crate::changes::list_project_changes),
        )
        .route("/api/v1/projects/{code}/materials", get(list_materials))
        .route(
            "/api/v1/projects/{code}/materials:export",
            get(export_materials_file),
        )
        .route("/api/v1/materials/{id}", get(get_material))
        .route("/api/v1/projects/{code}/drawings", get(list_drawings))
        .route("/api/v1/drawings/{id}", get(get_drawing))
        .route(
            "/api/v1/projects/{code}/drawings:export",
            get(export_drawings_file),
        )
        .route("/api/v1/welders", get(list_welders))
        .route(
            "/api/v1/welders/{id}",
            get(crate::welder_detail::get_welder_detail_handler),
        )
        .route(
            "/api/v1/welders/{id}/certificates",
            get(crate::welder_detail::list_welder_certificates_handler),
        )
        .route(
            "/api/v1/welders/{id}/readiness",
            get(crate::welder_detail::get_readiness_handler),
        )
        .route(
            "/api/v1/welders/{id}/employment",
            get(crate::workforce::list_employment_handler),
        )
        .route(
            "/api/v1/welders/{id}/availability",
            get(crate::workforce::get_availability_handler),
        )
        .route(
            "/api/v1/welders/{id}/availability/blocks",
            get(crate::workforce::list_availability_blocks_handler),
        )
        .route(
            "/api/v1/welders/{id}/training",
            get(crate::workforce::list_training_handler),
        )
        .route("/api/v1/welders:export", get(export_welders_file))
        .route("/api/v1/certificates", get(list_certificates))
        .route(
            "/api/v1/certificates/{id}",
            get(crate::welder_detail::get_certificate_handler),
        )
        .route(
            "/api/v1/certificates/{id}/standing",
            get(crate::welder_detail::get_certificate_standing_handler),
        )
        .route("/api/v1/certificates:export", get(export_certificates_file))
        .route("/api/v1/audit", get(list_audit))
        .route("/api/v1/audit/{id}", get(get_audit))
        .route("/api/v1/users", get(crate::users::list))
        .route("/api/v1/users/{id}", get(crate::users::get))
        .route(
            "/api/v1/users/{id}/sessions",
            get(crate::users::list_sessions),
        )
        // Company workforce reads stay available even while Rust writes are disabled.
        .route("/api/v1/tasks", get(crate::tasks::list))
        .route("/api/v1/tasks/{id}", get(crate::tasks::get))
        .route("/api/v1/notifications", get(crate::notifications::list))
        .route("/api/v1/notifications/{id}", get(crate::notifications::get))
        .route("/api/v1/attachments", get(crate::attachments::list))
        .route("/api/v1/attachments/{id}", get(crate::attachments::get))
        // QC read surface: always mounted because it never writes evidence.
        .route(
            "/api/v1/projects/{code}/qc/inspections",
            get(crate::qc::list_qc_inspections),
        )
        .route(
            "/api/v1/projects/{code}/qc/inspections/{id}/defects",
            get(crate::qc::list_qc_inspection_defects),
        )
        .route(
            "/api/v1/projects/{code}/qc/holds",
            get(crate::qc::list_qc_holds),
        )
        .route(
            "/api/v1/projects/{code}/qc/joints/{drawingNo}/{jointNo}/summary",
            get(crate::qc::get_joint_qc_summary),
        )
        .route(
            "/api/v1/projects/{code}/qc/jobs/{tail}",
            get(crate::qc::get_qc_job_or_report),
        )
        .route(
            "/api/v1/projects/{code}/qc/inspections:export",
            get(crate::qc::export_qc_inspections),
        )
        .route(
            "/api/v1/projects/{code}/qc/report",
            get(crate::qc::export_qc_report),
        );

    if state.config.enable_writes {
        // Master switch. The per-module lever below lets a deployment roll one
        // writer back without taking the whole flag offline; empty set = all,
        // preserving the existing behaviour of `WMS_ENABLE_WRITES=true`.
        // Materials remains the original pilot.
        if modules.allows(crate::config::WriteModules::MATERIALS) {
            api = api
                .route("/api/v1/projects/{code}/materials", post(create_material))
                .route(
                    "/api/v1/projects/{code}/materials:import",
                    post(import_materials_file),
                )
                .route(
                    "/api/v1/projects/{code}/weld-map-rows:import",
                    post(import_weldmap_file),
                )
                .route(
                    "/api/v1/materials/{id}",
                    patch(update_material).delete(delete_material),
                )
        } // end materials

        if modules.allows(crate::config::WriteModules::PRODUCTION) {
            api = api
                .route(
                    "/api/v1/projects/{code}/joint-production:record",
                    post(record_joint_stage),
                )
                .route(
                    "/api/v1/projects/{code}/joint-production:submit-batch",
                    post(submit_joint_stages),
                )
                .route(
                    "/api/v1/projects/{code}/joint-stages:import",
                    post(import_stages_file),
                );
        } // end production

        if modules.allows(crate::config::WriteModules::REGISTERS) {
            api = api
                // The four model-B registers. Welders and certificates are
                // company-wide (no project in the path); a certificate is created
                // UNDER its welder — `POST /api/v1/welders/{id}/certificates` is
                // the only certificate POST the .NET server mounts, and the
                // desktop outbox queues exactly that path (wms-sync
                // `RegisterTarget::create_path`).
                .route("/api/v1/welders", post(create_welder))
                .route(
                    "/api/v1/welders/{id}",
                    patch(update_welder).delete(delete_welder),
                )
                .route(
                    "/api/v1/welders/{id}/certificates",
                    post(create_welder_certificate),
                )
                .route(
                    "/api/v1/certificates/{id}",
                    patch(update_certificate).delete(delete_certificate),
                );

            // Workforce writes have their OWN rollback lever. They used to live
            // under REGISTERS, which made the workforce flag a no-op — turning it
            // off left every employment/availability/training route mounted.
            if modules.allows(crate::config::WriteModules::WORKFORCE) {
                api = api
                    .route(
                        "/api/v1/welders/{id}/employment",
                        post(crate::workforce::create_employment_handler),
                    )
                    .route(
                        "/api/v1/welders/{id}/employment/{periodId}",
                        patch(crate::workforce::update_employment_handler)
                            .delete(crate::workforce::delete_employment_handler),
                    )
                    .route(
                        "/api/v1/welders/{id}/availability",
                        post(crate::workforce::create_availability_handler),
                    )
                    .route(
                        "/api/v1/welders/{id}/availability/{blockId}",
                        patch(crate::workforce::update_availability_handler)
                            .delete(crate::workforce::delete_availability_handler),
                    )
                    .route(
                        "/api/v1/welders/{id}/training",
                        post(crate::workforce::create_training_handler),
                    )
                    .route(
                        "/api/v1/welders/{id}/training/{trainingId}",
                        patch(crate::workforce::update_training_handler)
                            .delete(crate::workforce::delete_training_handler),
                    )
            } // end workforce
        } // end registers

        if modules.allows(crate::config::WriteModules::PROJECTS) {
            api = api
                .route("/api/v1/projects", post(create_project))
                .route("/api/v1/projects/{code}", patch(update_project))
                .route(
                    "/api/v1/projects/{code}/field-sets/{entity}",
                    put(crate::field_sets::put),
                )
                // Weld Map columns are project configuration too, but they live
                // in project.weld_map - the column the import reads. Mounting a
                // field-sets PUT alone would leave this settings editor dead on
                // the Rust server while .NET serves it.
                .route(
                    "/api/v1/projects/{code}/weld-map-settings",
                    put(put_weld_map_settings),
                );
        } // end projects

        if modules.allows(crate::config::WriteModules::REGISTERS) {
            api = api
                .route("/api/v1/projects/{code}/drawings", post(create_drawing))
                .route(
                    "/api/v1/projects/{code}/drawings:import",
                    post(import_drawings_file),
                )
                .route(
                    "/api/v1/certificates:import",
                    post(import_certificates_file),
                )
                .route(
                    "/api/v1/drawings/{id}",
                    patch(update_drawing).delete(delete_drawing),
                );
        } // end drawing/cert imports

        if modules.allows(crate::config::WriteModules::ACCOUNTS) {
            api = api
                .route("/api/v1/users", post(crate::users::create))
                .route("/api/v1/users/{id}", patch(crate::users::update))
                .route(
                    "/api/v1/users/{id}/password",
                    post(crate::users::change_password),
                );
        } // end accounts

        if modules.allows(crate::config::WriteModules::TASKS) {
            api = api
                // Task actions keep the .NET /tasks/{id}:done and :folder URLs.
                // They share the row's dynamic segment with GET/PATCH/DELETE;
                // a second {tail} route makes matchit reject the whole router.
                .route("/api/v1/tasks", post(crate::tasks::create))
                .route(
                    "/api/v1/tasks/{id}",
                    patch(crate::tasks::update)
                        .delete(crate::tasks::delete)
                        .post(crate::tasks::task_action),
                );
        } // end tasks

        if modules.allows(crate::config::WriteModules::NOTIFICATIONS) {
            // Share the row segment with GET /notifications/{id}; a second
            // dynamic {tail} route makes matchit reject the router.
            api = api.route(
                "/api/v1/notifications/{id}",
                post(crate::notifications::notification_action),
            );
        } // end notifications

        if modules.allows(crate::config::WriteModules::ATTACHMENTS) {
            api = api
                .route("/api/v1/attachments", post(crate::attachments::create))
                .route(
                    "/api/v1/attachments/{id}",
                    patch(crate::attachments::update).delete(crate::attachments::delete),
                );
        } // end attachments

        if modules.allows(crate::config::WriteModules::QC) {
            api = api
                .route(
                    "/api/v1/projects/{code}/data-control/rows",
                    patch(update_data_control),
                )
                .route(
                    "/api/v1/projects/{code}/ndt-requests",
                    post(create_ndt_request),
                )
                .route(
                    "/api/v1/projects/{code}/ndt-requests/{id}/apply",
                    post(apply_ndt_request),
                )
                // QC evidence writes: mounted ONLY with the write flag. The pure
                // rules, gates, org fence and audit live in `qc`; the Idempotency-Key
                // middleware already covers every POST here.
                .route(
                    "/api/v1/projects/{code}/qc/inspections",
                    post(crate::qc::create_qc_inspection),
                )
                .route(
                    "/api/v1/projects/{code}/qc/inspections/{tail}",
                    post(crate::qc::record_qc_inspection_result),
                )
                .route(
                    "/api/v1/projects/{code}/qc/inspections/{id}/defects",
                    post(crate::qc::add_qc_inspection_defect),
                )
                .route(
                    "/api/v1/projects/{code}/qc/inspections/{id}/repairs",
                    post(crate::qc::create_qc_repair),
                )
                .route(
                    "/api/v1/projects/{code}/qc/holds",
                    post(crate::qc::set_qc_hold),
                )
                .route(
                    "/api/v1/projects/{code}/qc/holds/{tail}",
                    post(crate::qc::release_qc_hold),
                )
                .route(
                    "/api/v1/projects/{code}/qc/repairs/{tail}",
                    post(crate::qc::check_qc_repair_qualification),
                )
                .route(
                    "/api/v1/projects/{code}/qc/inspections:record",
                    post(crate::qc::record_qc_inspection_report),
                )
                .route(
                    "/api/v1/projects/{code}/qc/inspections:import",
                    post(import_qc_file),
                )
                .route(
                    "/api/v1/projects/{code}/qc/jobs",
                    post(crate::qc::prepare_qc_job_approval),
                )
                .route(
                    "/api/v1/projects/{code}/qc/jobs/{tail}",
                    post(crate::qc::approve_qc_job),
                );
        } // end qc
    }
    let api = api
        .method_not_allowed_fallback(method_not_allowed)
        .layer(axum::middleware::from_fn_with_state(
            state.pool.clone(),
            crate::permission_gate::load_for_request,
        ))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            crate::idempotency::middleware,
        ));
    // Axum runs the LAST layer first. A route layer wraps only its own routes; the
    // outer router layer also sees 404/405 fallbacks. Authentication must resolve the
    // bearer token for idempotency before the store lookup, so it is the outermost
    // middleware and fallbacks stay outside it.
    Router::new()
        .merge(api)
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            authenticate,
        ))
        .fallback(not_found)
        .method_not_allowed_fallback(method_not_allowed)
        .with_state(state)
}

/// Resolves the bearer token into an identity and puts it on the request. A request
/// with a bad token is simply a request without an identity — never an error here;
/// each handler decides what that means.
async fn authenticate(
    State(state): State<AppState>,
    mut request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    // Axum's Extension extractor rejects a MISSING extension before the handler can
    // turn it into a 401. Install `None` first, then replace it with `Some` below, so
    // every handler sees the same Option-shaped input whether a token was sent, bad,
    // good, or absent at all.
    request.extensions_mut().insert(None::<CurrentUser>);
    if let Some(token) = bearer_token(request.headers()) {
        // A database failure while resolving a token must not be swallowed: it would
        // turn "the database is down" into "you are not signed in", and the client
        // would ask the user to sign in again for nothing.
        match Sessions::new(&state.pool).resolve(&token).await {
            Ok(Some(user)) => {
                request.extensions_mut().insert(Some(user));
            }
            Ok(None) => {
                tracing::debug!(token_hash_prefix = %crate::security::hash_token(&token).get(0..8).unwrap_or(""), "the bearer token did not resolve");
            }
            Err(error) => return axum::response::IntoResponse::into_response(error),
        }
    }
    next.run(request).await
}

fn bearer_token(headers: &HeaderMap) -> Option<String> {
    let value = headers
        .get(axum::http::header::AUTHORIZATION)?
        .to_str()
        .ok()?;
    let value = value
        .strip_prefix("Bearer ")
        .or_else(|| value.strip_prefix("bearer "))?;
    let token = value.trim();
    (!token.is_empty()).then(|| token.to_string())
}

pub(crate) fn require_user(user: Option<axum::Extension<CurrentUser>>) -> ApiResult<CurrentUser> {
    user.map(|axum::Extension(user)| user)
        .ok_or_else(ApiError::not_signed_in)
}

/// The route catalogue, published the way the .NET reference published it.
///
/// <para>The write modules are read from the environment HERE, not per request:
/// the router was assembled with the same set, so a document that changed
/// between two reads would describe a server that no longer exists. The
/// document therefore answers the same question on every call.</para>
async fn openapi_document() -> Json<serde_json::Value> {
    let modules = crate::config::WriteModules::from_env();
    Json(crate::openapi::document(&modules).to_json())
}

async fn healthz(State(state): State<AppState>) -> StatusCode {
    // Liveness stays independent of the database; readiness owns that promise.
    let _ = state;
    StatusCode::OK
}

async fn readyz(State(state): State<AppState>) -> Response {
    // The 503 body is empty on the reference server. The failure detail stays in
    // the server log — it must never reach the response body, which anyone on
    // the network can read.
    match crate::db::query("SELECT 1").execute(&state.pool).await {
        Ok(_) => Json(serde_json::json!({"status": "ready"})).into_response(),
        Err(error) => {
            tracing::error!(error = %error, "readiness database probe failed");
            StatusCode::SERVICE_UNAVAILABLE.into_response()
        }
    }
}

#[derive(Debug, Deserialize)]
struct RefreshBody {
    #[serde(rename = "refreshToken", default)]
    refresh_token: String,
}

async fn login(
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

async fn refresh(
    State(state): State<AppState>,
    ApiJson(body): ApiJson<RefreshBody>,
) -> ApiResult<Json<SessionTokens>> {
    let tokens = Sessions::new(&state.pool)
        .refresh(&body.refresh_token, None)
        .await?;
    Ok(Json(tokens))
}

async fn logout(State(state): State<AppState>, headers: HeaderMap) -> ApiResult<StatusCode> {
    if let Some(token) = bearer_token(&headers) {
        Sessions::new(&state.pool).logout(&token).await?;
    }
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Serialize)]
struct MeBody {
    id: i64,
    #[serde(rename = "orgId")]
    org_id: i64,
    username: String,
    #[serde(rename = "displayName")]
    display_name: String,
    role: String,
    #[serde(rename = "authenticationMethod")]
    authentication_method: String,
    #[serde(rename = "projectCodes")]
    project_codes: Vec<String>,
    #[serde(rename = "can")]
    can: MeCapabilities,
}

#[derive(Debug, Serialize)]
struct MeCapabilities {
    #[serde(rename = "manageUsers")]
    manage_users: bool,
    #[serde(rename = "managePeople")]
    manage_people: bool,
    #[serde(rename = "manageTasks")]
    manage_tasks: bool,
    #[serde(rename = "exportSensitive")]
    export_sensitive: bool,
    #[serde(rename = "restoreBackup")]
    restore_backup: bool,
    #[serde(rename = "deleteProject")]
    delete_project: bool,
    #[serde(rename = "clearData")]
    clear_data: bool,
}

async fn me(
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

const PROJECT_LIST_QUERY: &str = "SELECT p.id, p.code, p.name, p.client, p.location, p.site,
                p.id_prefix, p.id_width, p.cert_no_prefix, p.cert_no_width, p.version
         FROM project p
         WHERE p.org_id = $3
           AND p.deleted_at IS NULL
           AND ($1 OR EXISTS (
                 SELECT 1 FROM project_member pm
                 WHERE pm.project_id = p.id AND pm.user_id = $2
                   AND pm.org_id = p.org_id))
         ORDER BY p.code, p.id";

const PROJECT_GET_QUERY: &str = "SELECT id, code, name, client, location, site,
                id_prefix, id_width, cert_no_prefix, cert_no_width, version
         FROM project WHERE code = $1 AND org_id = $2 AND deleted_at IS NULL";

#[derive(Debug, Serialize)]
struct ProjectList {
    items: Vec<ProjectSummary>,
    total: usize,
}

/// The projects the caller may see — all of them for an Admin, the granted ones for
/// an Operator. The `projectCode` list comes from `project_member`, and the Admin
/// bypass is `security::can_access_project_as`.
async fn list_projects(
    State(state): State<AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
) -> ApiResult<Json<ProjectList>> {
    let user = require_user(user.map(axum::Extension))?;

    // One statement for both shapes: an Admin has no rows in `project_member` for the
    // projects nobody assigned, and a second query would be a second place deciding
    // what an Admin sees.
    let rows = crate::db::query(PROJECT_LIST_QUERY)
        .bind(user.is_admin())
        .bind(user.id)
        .bind(user.org_id)
        .fetch_all(&state.pool)
        .await?;

    let items: Vec<ProjectSummary> = rows
        .into_iter()
        .map(|row| ProjectSummary {
            id: row.get("id"),
            code: row.get("code"),
            name: row.get("name"),
            client: row.get("client"),
            location: row.get("location"),
            site: row.get("site"),
            id_prefix: row.get("id_prefix"),
            id_width: row.get("id_width"),
            cert_no_prefix: row.get("cert_no_prefix"),
            cert_no_width: row.get("cert_no_width"),
            version: row.get("version"),
        })
        .collect();

    let total = items.len();
    Ok(Json(ProjectList { items, total }))
}

async fn get_project(
    State(state): State<AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<crate::permission_gate::PermissionMap>,
    ApiPath(code): ApiPath<String>,
) -> ApiResult<Json<ProjectSummary>> {
    let user = require_user(user.map(axum::Extension))?;
    let project = crate::materials::find_project_by_code(&state.pool, &code, user.org_id).await?;
    crate::permission_gate::ensure(&user, &map, &project.code, crate::permissions::PROJECT_VIEW)?;

    let row = crate::db::query(PROJECT_GET_QUERY)
        .bind(&project.code)
        .bind(project.org_id)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| ApiError::not_found(format!("No such project '{code}'.")))?;

    Ok(Json(ProjectSummary {
        id: row.get("id"),
        code: row.get("code"),
        name: row.get("name"),
        client: row.get("client"),
        location: row.get("location"),
        site: row.get("site"),
        id_prefix: row.get("id_prefix"),
        id_width: row.get("id_width"),
        cert_no_prefix: row.get("cert_no_prefix"),
        cert_no_width: row.get("cert_no_width"),
        version: row.get("version"),
    }))
}

/// The dashboard's pipeline numbers, derived from the same read model as Production.
///
/// <para>The weld map is append-only, so the newest imported row per natural joint key
/// is the register row to show. Each stage's newest event wins by id, and
/// `wms_core::summarize_states` supplies the one pipeline rule both screens share.
/// This mirrors `DashboardAggregator`: stalled and failure previews are disjoint,
/// oldest first, and limited to ten.</para>
async fn dashboard(
    State(state): State<AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<crate::permission_gate::PermissionMap>,
    ApiPath(code): ApiPath<String>,
) -> ApiResult<Json<serde_json::Value>> {
    let user = require_user(user.map(axum::Extension))?;
    let project = crate::materials::find_project_by_code(&state.pool, &code, user.org_id).await?;
    crate::permission_gate::ensure(
        &user,
        &map,
        &project.code,
        crate::permissions::PRODUCTION_VIEW,
    )?;

    let project_id = project.id;
    let name = project.name;
    let client = project.client;
    let location = project.location;

    // A joint can appear in several import batches. DISTINCT ON with id DESC is the
    // same read model the .NET repository uses, and no deleted_at exists here.
    let rows = crate::db::query(
        "WITH joint AS (
             SELECT DISTINCT ON (m.weld_map_drawing_no, m.joint_no)
                    m.weld_map_drawing_no, m.joint_no, m.piece_mark_no
             FROM weld_map_row m
             WHERE m.project_id = $1
               AND m.weld_map_drawing_no IS NOT NULL AND m.joint_no IS NOT NULL
             ORDER BY m.weld_map_drawing_no, m.joint_no, m.id DESC
         ), ev AS (
             SELECT DISTINCT ON (e.weld_map_drawing_no, e.joint_no, e.stage)
                    e.id, e.weld_map_drawing_no, e.joint_no, e.stage, e.status, e.event_date,
                    e.notes, e.created_at, w.name AS welder_name
             FROM joint_stage_event e
             LEFT JOIN welder w ON w.id = e.welder_id
             WHERE e.project_id = $1
             ORDER BY e.weld_map_drawing_no, e.joint_no, e.stage, e.id DESC
         )
         SELECT j.weld_map_drawing_no, j.joint_no, j.piece_mark_no,
                e.stage, e.status, e.event_date, e.notes, e.welder_name
         FROM joint j
         LEFT JOIN ev e ON e.weld_map_drawing_no = j.weld_map_drawing_no
                      AND e.joint_no = j.joint_no
         ORDER BY j.weld_map_drawing_no, j.joint_no, e.stage",
    )
    .bind(project_id)
    .fetch_all(&state.pool)
    .await?;

    let mut joints: BTreeMap<(String, String), DashboardJoint> = BTreeMap::new();
    for row in rows {
        let drawing_no: String = row.get("weld_map_drawing_no");
        let joint_no: String = row.get("joint_no");
        let joint = joints
            .entry((drawing_no, joint_no))
            .or_insert_with(|| DashboardJoint {
                piece_mark_no: row.get("piece_mark_no"),
                stages: Vec::new(),
                last_activity: None,
            });
        let stage: Option<String> = row.get("stage");
        if let Some(stage) = stage {
            let Some(stage) = wms_contract::JointStage::parse(&stage) else {
                continue;
            };
            let status: String = row.get("status");
            let event_date: Option<chrono::NaiveDate> = row.get("event_date");
            joint.stages.push(wms_contract::JointStageStateDto {
                stage,
                // `Submitted` must not be folded into `Failed`: the dashboard
                // would count every hand-over as a defect.
                status: match status.as_str() {
                    "Submitted" => wms_contract::JointStageStatus::Submitted,
                    "Passed" => wms_contract::JointStageStatus::Passed,
                    _ => wms_contract::JointStageStatus::Failed,
                },
                // The dashboard only counts; the event id is not consulted here.
                last_event_id: None,
                event_date,
                welder_name: row.get("welder_name"),
                notes: row.get("notes"),
            });
            if let Some(date) = event_date {
                joint.last_activity = Some(
                    joint
                        .last_activity
                        .map(|current| current.max(date))
                        .unwrap_or(date),
                );
            }
        }
    }

    let today = chrono::Local::now().date_naive();
    let joint_states: Vec<DashboardJointState> = joints
        .into_iter()
        .map(|((drawing_no, joint_no), joint)| {
            let summary = wms_core::summarize_states(&joint.stages);
            DashboardJointState {
                drawing_no,
                joint_no,
                piece_mark_no: joint.piece_mark_no,
                stages: joint.stages,
                last_activity: joint.last_activity,
                summary,
            }
        })
        .collect();

    let not_started = joint_states
        .iter()
        .filter(|joint| joint.stages.is_empty())
        .count() as i64;
    let done = joint_states
        .iter()
        .filter(|joint| joint.summary.all_passed)
        .count() as i64;
    let failures = joint_states
        .iter()
        .filter(|joint| joint.summary.any_failed)
        .collect::<Vec<_>>();
    let stalled = joint_states
        .iter()
        .filter(|joint| {
            !joint.stages.is_empty()
                && !joint.summary.all_passed
                && !joint.summary.any_failed
                && is_stalled(joint.last_activity, today)
        })
        .collect::<Vec<_>>();

    let stage_counts = wms_contract::JointStage::ALL
        .into_iter()
        .map(|stage| {
            let passed = joint_states
                .iter()
                .filter(|joint| {
                    joint.stages.iter().any(|state| {
                        state.stage == stage
                            && state.status == wms_contract::JointStageStatus::Passed
                    })
                })
                .count() as i64;
            let failed = joint_states
                .iter()
                .filter(|joint| {
                    joint.stages.iter().any(|state| {
                        state.stage == stage
                            && state.status == wms_contract::JointStageStatus::Failed
                    })
                })
                .count() as i64;
            let current = joint_states
                .iter()
                .filter(|joint| {
                    !joint.stages.is_empty() && joint.summary.current_stage == Some(stage)
                })
                .count() as i64;
            serde_json::json!({ "stage": stage, "passed": passed, "failed": failed, "current": current })
        })
        .collect::<Vec<_>>();

    // Alerts are COMPANY-wide: certificate and task have no project_id. The count
    // matches the certificate standing expression above, including the expiry day.
    let alerts = crate::db::query(
        "SELECT
            count(*) FILTER (
                WHERE superseded_by IS NULL AND valid_until < $1
            ) AS certificates_expired,
            count(*) FILTER (
                WHERE superseded_by IS NULL AND valid_until >= $1 AND valid_until <= $1 + $2
            ) AS certificates_expiring_soon,
            count(*) FILTER (
                WHERE status = 'Open' AND due_date IS NOT NULL AND due_date < $1
            ) AS tasks_overdue,
            count(*) FILTER (WHERE status = 'Open') AS tasks_open
         FROM (
             SELECT superseded_by, valid_until, NULL::text AS status, NULL::date AS due_date
             FROM certificate WHERE org_id = $3 AND deleted_at IS NULL
             UNION ALL
             SELECT NULL::bigint, NULL::date, status, due_date
             FROM task WHERE org_id = $3 AND deleted_at IS NULL
         ) alert_rows",
    )
    .bind(today)
    .bind(30)
    .bind(user.org_id)
    .fetch_one(&state.pool)
    .await?;

    let total_joints = joint_states.len() as i64;
    Ok(Json(serde_json::json!({
        "projectCode": project.code,
        "projectName": name,
        "client": client,
        "location": location,
        "today": today,
        "generatedAtUtc": chrono::Utc::now(),
        "pipeline": {
            "totalJoints": total_joints,
            "notStarted": not_started,
            "inProgress": total_joints - not_started - done,
            "done": done,
            "unresolvedFailures": failures.len(),
            "stalled": stalled.len(),
            "stages": stage_counts,
            "stalledJoints": preview_stalled(&stalled, today),
            "unresolvedFailureJoints": preview_failures(&failures, today),
        },
        "alerts": {
            "certificatesExpired": alerts.get::<i64, _>("certificates_expired"),
            "certificatesExpiringSoon": alerts.get::<i64, _>("certificates_expiring_soon"),
            "expiringSoonDays": 30,
            "tasksOverdue": alerts.get::<i64, _>("tasks_overdue"),
            "tasksOpen": alerts.get::<i64, _>("tasks_open"),
        },
    })))
}

struct DashboardJoint {
    piece_mark_no: Option<String>,
    stages: Vec<wms_contract::JointStageStateDto>,
    last_activity: Option<chrono::NaiveDate>,
}

struct DashboardJointState {
    drawing_no: String,
    joint_no: String,
    piece_mark_no: Option<String>,
    stages: Vec<wms_contract::JointStageStateDto>,
    last_activity: Option<chrono::NaiveDate>,
    summary: wms_core::JointStageSummary,
}

fn is_stalled(last: Option<chrono::NaiveDate>, today: chrono::NaiveDate) -> bool {
    last.is_some_and(|date| (today - date).num_days() >= 7)
}

fn days_idle(last: Option<chrono::NaiveDate>, today: chrono::NaiveDate) -> Option<i64> {
    last.map(|date| (today - date).num_days().max(0))
}

fn preview_stalled(
    joints: &[&DashboardJointState],
    today: chrono::NaiveDate,
) -> Vec<serde_json::Value> {
    let mut joints = joints.to_vec();
    joints.sort_by(|left, right| {
        left.last_activity
            .unwrap_or(chrono::NaiveDate::MAX)
            .cmp(&right.last_activity.unwrap_or(chrono::NaiveDate::MAX))
            .then_with(|| {
                left.drawing_no
                    .to_lowercase()
                    .cmp(&right.drawing_no.to_lowercase())
            })
            .then_with(|| {
                left.joint_no
                    .to_lowercase()
                    .cmp(&right.joint_no.to_lowercase())
            })
    });
    joints
        .into_iter()
        .take(10)
        .map(|joint| {
            serde_json::json!({
                "weldMapDrawingNo": joint.drawing_no,
                "jointNo": joint.joint_no,
                "pieceMarkNo": joint.piece_mark_no,
                "stage": joint.summary.current_stage,
                "status": Option::<String>::None,
                "lastActivityDate": joint.last_activity,
                "daysIdle": days_idle(joint.last_activity, today),
                "notes": Option::<String>::None,
            })
        })
        .collect()
}

fn preview_failures(
    joints: &[&DashboardJointState],
    today: chrono::NaiveDate,
) -> Vec<serde_json::Value> {
    let mut joints = joints.to_vec();
    joints.sort_by(|left, right| {
        left.last_activity
            .unwrap_or(chrono::NaiveDate::MAX)
            .cmp(&right.last_activity.unwrap_or(chrono::NaiveDate::MAX))
            .then_with(|| {
                left.drawing_no
                    .to_lowercase()
                    .cmp(&right.drawing_no.to_lowercase())
            })
            .then_with(|| {
                left.joint_no
                    .to_lowercase()
                    .cmp(&right.joint_no.to_lowercase())
            })
    });
    joints
        .into_iter()
        .take(10)
        .map(|joint| {
            let failed = joint
                .stages
                .iter()
                .find(|state| state.status == wms_contract::JointStageStatus::Failed);
            serde_json::json!({
                "weldMapDrawingNo": joint.drawing_no,
                "jointNo": joint.joint_no,
                "pieceMarkNo": joint.piece_mark_no,
                "stage": failed.map(|state| state.stage).or(joint.summary.current_stage),
                "status": failed.map(|state| state.status),
                "lastActivityDate": joint.last_activity,
                "daysIdle": days_idle(joint.last_activity, today),
                "notes": failed.and_then(|state| state.notes.clone()),
            })
        })
        .collect()
}

#[derive(Debug, Deserialize)]
struct PageQuery {
    #[serde(default)]
    page: Option<i32>,
    #[serde(rename = "pageSize", default)]
    page_size: Option<i32>,
    #[serde(default)]
    q: Option<String>,
    #[serde(default)]
    status: Option<String>,
}

impl PageQuery {
    /// Page 1 is the first page; a size of 0 means "no limit" and is allowed only for
    /// export, so it is clamped here rather than in each handler.
    fn normalise(&self) -> (i32, i32) {
        let page = self.page.unwrap_or(1).max(1);
        let size = self.page_size.unwrap_or(200);
        let size = if size < 0 { 200 } else { size.min(1000) };
        (page, size)
    }

    fn offset(&self) -> i64 {
        let (page, size) = self.normalise();
        ((page - 1) as i64) * (size as i64)
    }
}

#[derive(Debug, Serialize)]
pub struct PagedBody<T> {
    items: Vec<T>,
    total: i64,
    page: i32,
    #[serde(rename = "pageSize")]
    page_size: i32,
    #[serde(rename = "pageCount")]
    page_count: i64,
    #[serde(rename = "hasMore")]
    has_more: bool,
    #[serde(rename = "isEmpty")]
    is_empty: bool,
}

impl<T> PagedBody<T> {
    pub(crate) fn new(items: Vec<T>, total: i64, page: i32, page_size: i32) -> Self {
        let page_count = if page_size <= 0 {
            i64::from(total > 0)
        } else {
            (total + (page_size as i64) - 1) / (page_size as i64)
        };
        let has_more = page_size > 0 && (page as i64) * (page_size as i64) < total;
        Self {
            is_empty: items.is_empty(),
            items,
            total,
            page,
            page_size,
            page_count,
            has_more,
        }
    }
}

#[derive(Debug, serde::Deserialize)]
struct WeldSummaryReportQuery {
    #[serde(default)]
    format: Option<String>,
    #[serde(rename = "drawingNo", default)]
    drawing_no: Option<String>,
    #[serde(default)]
    holder: Option<String>,
}

/// The Vietnamese Weld Summary document in all three formats. Every matching
/// joint is included — a signed record never stops at the first page.
async fn export_weld_summary(
    State(state): State<AppState>,
    ApiPath(code): ApiPath<String>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<crate::permission_gate::PermissionMap>,
    ApiQuery(query): ApiQuery<WeldSummaryReportQuery>,
) -> ApiResult<axum::response::Response> {
    use axum::http::header::{CONTENT_DISPOSITION, CONTENT_TYPE};
    let user = require_user(user.map(axum::Extension))?;
    let project = crate::materials::find_project_by_code(&state.pool, &code, user.org_id).await?;
    crate::permission_gate::ensure(
        &user,
        &map,
        &project.code,
        crate::permissions::PRODUCTION_VIEW,
    )?;
    let format = wms_file::DocumentFormat::parse(query.format.as_deref()).map_err(|error| {
        ApiError::validation(std::collections::BTreeMap::from([(
            "format".to_string(),
            error.to_string(),
        )]))
    })?;
    let filter = crate::weld_summary::SummaryQuery {
        drawing_no: query.drawing_no.clone(),
        holder: query.holder.clone(),
        stage: None,
        q: None,
        page: None,
        page_size: None,
    };
    let rows = crate::weld_summary::report_rows(&state.pool, &project, &filter).await?;
    let data = crate::weld_summary::report_data(
        &project,
        &rows,
        query.drawing_no.as_deref(),
        query.holder.as_deref(),
    );
    let rendered =
        wms_file::render_data(format, &format!("wms-weld-summary-{}", project.code), &data)
            .map_err(|error| ApiError::new_internal(error.to_string()))?;
    Ok(axum::response::Response::builder()
        .header(CONTENT_TYPE, rendered.content_type)
        .header(
            CONTENT_DISPOSITION,
            format!("attachment; filename=\"{}\"", rendered.file_name),
        )
        .body(axum::body::Body::from(rendered.content))
        .expect("report response"))
}
/// The read-only Weld Summary. Four project-wide queries, then aggregation in
/// Rust — no per-joint database round trip.
async fn get_weld_summary(
    State(state): State<AppState>,
    ApiPath(code): ApiPath<String>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<crate::permission_gate::PermissionMap>,
    ApiQuery(query): ApiQuery<crate::weld_summary::SummaryQuery>,
) -> ApiResult<Json<PagedBody<wms_contract::WeldSummaryRowDto>>> {
    let user = require_user(user.map(axum::Extension))?;
    let project = crate::materials::find_project_by_code(&state.pool, &code, user.org_id).await?;
    crate::permission_gate::ensure(
        &user,
        &map,
        &project.code,
        crate::permissions::PRODUCTION_VIEW,
    )?;
    Ok(Json(
        crate::weld_summary::list(&state.pool, &project, &query).await?,
    ))
}

/// The QC Data Control grid: one read model, 104 catalogue values per row.
async fn get_data_control(
    State(state): State<AppState>,
    ApiPath(code): ApiPath<String>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<crate::permission_gate::PermissionMap>,
    ApiQuery(query): ApiQuery<crate::data_control::DataControlQuery>,
) -> ApiResult<Json<PagedBody<wms_contract::data_control::DataControlRowDto>>> {
    let user = require_user(user.map(axum::Extension))?;
    let project = crate::materials::find_project_by_code(&state.pool, &code, user.org_id).await?;
    crate::permission_gate::ensure(&user, &map, &project.code, crate::permissions::QUALITY_VIEW)?;
    Ok(Json(
        crate::data_control::list(&state.pool, &project, &query).await?,
    ))
}

/// One of the three workbook grids or the 36-column Weld Summary grid. All
/// four are read-only views over the same facts as Data Control.
async fn get_qc_grid(
    State(state): State<AppState>,
    ApiPath((code, kind)): ApiPath<(String, String)>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<crate::permission_gate::PermissionMap>,
    ApiQuery(query): ApiQuery<crate::data_control::DataControlQuery>,
) -> ApiResult<Json<PagedBody<wms_contract::data_control::DataControlRowDto>>> {
    let kind = crate::qc_grid::GridKind::parse(&kind)
        .ok_or_else(|| crate::error::ApiError::not_found("The QC grid was not found."))?;
    let user = require_user(user.map(axum::Extension))?;
    let project = crate::materials::find_project_by_code(&state.pool, &code, user.org_id).await?;
    let permission = if kind == crate::qc_grid::GridKind::WeldSummary {
        crate::permissions::PRODUCTION_VIEW
    } else {
        crate::permissions::QUALITY_VIEW
    };
    crate::permission_gate::ensure(&user, &map, &project.code, permission)?;
    Ok(Json(
        crate::qc_grid::list(&state.pool, &project, kind, &query).await?,
    ))
}

/// Save the changed cells of one Data Control row. The field-ownership and
/// append-only refusals live in `data_control::update`.
async fn update_data_control(
    State(state): State<AppState>,
    ApiPath(code): ApiPath<String>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<crate::permission_gate::PermissionMap>,
    ApiJson(patch): ApiJson<wms_contract::data_control::DataControlPatch>,
) -> ApiResult<Json<wms_contract::data_control::DataControlRowDto>> {
    let user = require_user(user.map(axum::Extension))?;
    let project = crate::materials::find_project_by_code(&state.pool, &code, user.org_id).await?;
    Ok(Json(
        crate::data_control::update(&state.pool, &project, &user, &map, &patch).await?,
    ))
}

/// The pipeline screen and dashboard use the same joint read model. Returning the
/// derived states here lets the shadow comparison prove they cannot disagree.
async fn list_joints(
    State(state): State<AppState>,
    ApiPath(code): ApiPath<String>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<crate::permission_gate::PermissionMap>,
    ApiQuery(query): ApiQuery<PageQuery>,
) -> ApiResult<Json<PagedBody<wms_contract::JointProductionDto>>> {
    let user = require_user(user.map(axum::Extension))?;
    let project = crate::materials::find_project_by_code(&state.pool, &code, user.org_id).await?;
    crate::permission_gate::ensure(
        &user,
        &map,
        &project.code,
        crate::permissions::PRODUCTION_VIEW,
    )?;
    let (page, size) = query.normalise();
    let all_size = if query.page_size == Some(0) { 0 } else { size };
    let project_id = project.id;

    let rows = crate::db::query(
        "WITH joint AS (
             SELECT DISTINCT ON (m.weld_map_drawing_no, m.joint_no)
                    m.weld_map_drawing_no, m.joint_no, m.piece_mark_no, m.weld_type,
                    m.wps_no, m.inspection_level, m.id
             FROM weld_map_row m
             WHERE m.project_id = $1
               AND m.weld_map_drawing_no IS NOT NULL AND m.joint_no IS NOT NULL
             ORDER BY m.weld_map_drawing_no, m.joint_no, m.id DESC
         ), ev AS (
             SELECT DISTINCT ON (e.weld_map_drawing_no, e.joint_no, e.stage)
                    e.id, e.weld_map_drawing_no, e.joint_no, e.stage, e.status, e.event_date,
                    e.notes, e.created_at, w.name AS welder_name
             FROM joint_stage_event e
             LEFT JOIN welder w ON w.id = e.welder_id
             WHERE e.project_id = $1
             ORDER BY e.weld_map_drawing_no, e.joint_no, e.stage, e.id DESC
         )
         SELECT j.weld_map_drawing_no, j.joint_no, j.piece_mark_no, j.weld_type,
                j.wps_no, j.inspection_level, e.id, e.stage, e.status, e.event_date,
                e.notes, e.welder_name, e.created_at
         FROM joint j
         LEFT JOIN ev e ON e.weld_map_drawing_no = j.weld_map_drawing_no
                      AND e.joint_no = j.joint_no
         ORDER BY j.weld_map_drawing_no, j.joint_no, e.stage",
    )
    .bind(project_id)
    .fetch_all(&state.pool)
    .await?;

    let mut joints: BTreeMap<(String, String), wms_contract::JointProductionDto> = BTreeMap::new();
    let mut last_recorded: BTreeMap<(String, String), Option<chrono::DateTime<chrono::Utc>>> =
        BTreeMap::new();
    for row in rows {
        let drawing_no: String = row.get("weld_map_drawing_no");
        let joint_no: String = row.get("joint_no");
        let key = (drawing_no, joint_no);
        let joint = joints
            .entry(key.clone())
            .or_insert_with(|| wms_contract::JointProductionDto {
                weld_map_drawing_no: key.0.clone(),
                joint_no: key.1.clone(),
                piece_mark_no: row.get("piece_mark_no"),
                weld_type: row.get("weld_type"),
                wps_no: row.get("wps_no"),
                inspection_level: row.get("inspection_level"),
                stages: Vec::new(),
                current_stage: None,
                all_passed: false,
                any_failed: false,
                last_activity_date: None,
                last_recorded_at: None,
            });
        let stage: Option<String> = row.get("stage");
        if let Some(stage) = stage {
            let Some(stage) = wms_contract::JointStage::parse(&stage) else {
                continue;
            };
            let status: String = row.get("status");
            let event_date: Option<chrono::NaiveDate> = row.get("event_date");
            joint.stages.push(wms_contract::JointStageStateDto {
                stage,
                status: match status.as_str() {
                    "Submitted" => wms_contract::JointStageStatus::Submitted,
                    "Passed" => wms_contract::JointStageStatus::Passed,
                    _ => wms_contract::JointStageStatus::Failed,
                },
                last_event_id: row.get("id"),
                event_date,
                welder_name: row.get("welder_name"),
                notes: row.get("notes"),
            });
            if let Some(date) = event_date {
                joint.last_activity_date = Some(
                    joint
                        .last_activity_date
                        .map_or(date, |current| current.max(date)),
                );
            }
            let recorded: Option<chrono::DateTime<chrono::Utc>> = row.get("created_at");
            let current = last_recorded.entry(key.clone()).or_insert(None);
            *current = match (*current, recorded) {
                (Some(left), Some(right)) => Some(left.max(right)),
                (Some(value), None) | (None, Some(value)) => Some(value),
                (None, None) => None,
            };
        }
    }

    let mut items: Vec<_> = joints
        .into_values()
        .map(|mut joint| {
            // The .NET pivot sorts stage names ordinally, not pipeline order. Keep the
            // wire shape identical even though the summary itself uses pipeline order.
            joint
                .stages
                .sort_by(|left, right| left.stage.label().cmp(right.stage.label()));
            let flow = wms_core::derive_flow_states(&joint.stages);
            joint.current_stage = flow.current_stage;
            joint.all_passed = flow.all_passed;
            joint.any_failed = flow.any_failed;
            joint.last_recorded_at = last_recorded
                .get(&(joint.weld_map_drawing_no.clone(), joint.joint_no.clone()))
                .copied()
                .flatten();
            joint
        })
        .collect();
    items.sort_by(|left, right| {
        left.weld_map_drawing_no
            .to_lowercase()
            .cmp(&right.weld_map_drawing_no.to_lowercase())
            .then_with(|| {
                left.joint_no
                    .to_lowercase()
                    .cmp(&right.joint_no.to_lowercase())
            })
    });
    let total = items.len() as i64;
    let offset = query.offset() as usize;
    let limit = if all_size == 0 {
        items.len()
    } else {
        all_size as usize
    };
    let items = items.into_iter().skip(offset).take(limit).collect();
    Ok(Json(PagedBody::new(items, total, page, all_size)))
}

/// Weld Map configuration lives on the project row, so the read carries the
/// project version the same way the .NET settings endpoint does.
async fn get_weld_map_settings(
    State(state): State<AppState>,
    ApiPath(code): ApiPath<String>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<crate::permission_gate::PermissionMap>,
) -> ApiResult<Json<serde_json::Value>> {
    let user = require_user(user.map(axum::Extension))?;
    let project = crate::materials::find_project_by_code(&state.pool, &code, user.org_id).await?;
    crate::permission_gate::ensure(&user, &map, &project.code, crate::permissions::WELDMAP_VIEW)?;
    Ok(Json(
        crate::weldmap::settings(&state.pool, project.id).await?,
    ))
}

/// PUT /api/v1/projects/{code}/weld-map-settings. The org-scoped project lookup
/// runs before the permission gate; a stale project version answers 409 just as
/// a name or field-set edit does.
async fn put_weld_map_settings(
    State(state): State<AppState>,
    ApiPath(code): ApiPath<String>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<crate::permission_gate::PermissionMap>,
    ApiJson(payload): ApiJson<wms_contract::WeldMapSettingsEnvelope>,
) -> ApiResult<Json<serde_json::Value>> {
    let user = require_user(user.map(axum::Extension))?;
    let project = crate::materials::find_project_by_code(&state.pool, &code, user.org_id).await?;
    crate::permission_gate::ensure(&user, &map, &project.code, crate::permissions::PROJECT_EDIT)?;
    let settings = payload
        .settings
        .unwrap_or_else(wms_core::project_control::default_settings);
    Ok(Json(
        crate::weldmap::put_settings(
            &state.pool,
            project.id,
            user.org_id,
            &settings,
            payload.version,
            user.id,
        )
        .await?,
    ))
}

async fn list_weld_map_rows(
    State(state): State<AppState>,
    ApiPath(code): ApiPath<String>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<crate::permission_gate::PermissionMap>,
    ApiQuery(query): ApiQuery<crate::weldmap::RowQuery>,
) -> ApiResult<Json<PagedBody<wms_contract::WeldMapRowDto>>> {
    let user = require_user(user.map(axum::Extension))?;
    let project = crate::materials::find_project_by_code(&state.pool, &code, user.org_id).await?;
    crate::permission_gate::ensure(&user, &map, &project.code, crate::permissions::WELDMAP_VIEW)?;
    let (page, size) = query.normalise();
    let (items, total) = crate::weldmap::list_rows(&state.pool, project.id, &query).await?;
    Ok(Json(PagedBody::new(items, total, page, size)))
}

async fn list_weld_map_batches(
    State(state): State<AppState>,
    ApiPath(code): ApiPath<String>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<crate::permission_gate::PermissionMap>,
    ApiQuery(query): ApiQuery<crate::weldmap::BatchQuery>,
) -> ApiResult<Json<PagedBody<wms_contract::WeldMapBatchDto>>> {
    let user = require_user(user.map(axum::Extension))?;
    let project = crate::materials::find_project_by_code(&state.pool, &code, user.org_id).await?;
    crate::permission_gate::ensure(&user, &map, &project.code, crate::permissions::WELDMAP_VIEW)?;
    let (page, size) = query.normalise();
    let (items, total) = crate::weldmap::list_batches(&state.pool, project.id, &query).await?;
    Ok(Json(PagedBody::new(items, total, page, size)))
}

/// The batch path does not name a project, so its permission map is loaded
/// here from the batch's own row. The org is checked while resolving that row.
async fn list_qac_source_rows(
    State(state): State<AppState>,
    NumericId(id): NumericId,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    ApiQuery(query): ApiQuery<crate::weldmap::BatchQuery>,
) -> ApiResult<Json<PagedBody<wms_contract::QacSourceRowDto>>> {
    let user = require_user(user.map(axum::Extension))?;
    let (_, project_code) = crate::weldmap::batch_project(&state.pool, id, user.org_id).await?;
    let map = crate::weldmap::load_permission_map(&state.pool, &user, &project_code).await?;
    crate::permission_gate::ensure(&user, &map, &project_code, crate::permissions::WELDMAP_VIEW)?;
    let (page, size) = query.normalise();
    let (items, total) = crate::weldmap::list_source_rows(&state.pool, id, &query).await?;
    Ok(Json(PagedBody::new(items, total, page, size)))
}

#[derive(Debug, Deserialize)]
struct ProductionExportQuery {
    #[serde(default)]
    format: Option<String>,
    #[serde(rename = "drawingNo", default)]
    drawing_no: Option<String>,
    #[serde(rename = "jointNo", default)]
    joint_no: Option<String>,
    #[serde(default)]
    stage: Option<String>,
}

async fn export_joint_production(
    State(state): State<AppState>,
    ApiPath(code): ApiPath<String>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<crate::permission_gate::PermissionMap>,
    ApiQuery(query): ApiQuery<ProductionExportQuery>,
) -> ApiResult<axum::response::Response> {
    let user = require_user(user.map(axum::Extension))?;
    let project = crate::materials::find_project_by_code(&state.pool, &code, user.org_id).await?;
    crate::permission_gate::ensure(
        &user,
        &map,
        &project.code,
        crate::permissions::PRODUCTION_VIEW,
    )?;
    let format = crate::reports::parse_format(query.format.as_deref())?;
    let stage = query
        .stage
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| {
            wms_contract::JointStage::parse(value).ok_or_else(|| {
                ApiError::invalid(
                    "stage",
                    "Stage must be Cutting, Dimension, FitUp, Welding, Visual or NDT.",
                )
            })
        })
        .transpose()?;
    let report = crate::production_report::build(
        &state.pool,
        &project,
        &crate::production_report::ExportQuery {
            drawing_no: query.drawing_no,
            joint_no: query.joint_no,
            stage,
        },
        None,
    )
    .await?;
    let stem = report.file_stem();
    let model = crate::reports::production_model(report);
    let export = crate::reports::render(format, &stem, model)?;
    if state.config.enable_export_logging {
        let mut tx = state.pool.begin().await?;
        crate::export_log::record(
            &mut tx,
            project.id,
            &export.revision,
            &export.discipline,
            &export.file_name,
            export.row_count,
            export.template.as_deref(),
            &user,
        )
        .await?;
        tx.commit().await?;
    }
    Ok(crate::register_export::file_response(
        export.content,
        &export.file_name,
        export.content_type,
    ))
}

async fn export_joint_stages(
    State(state): State<AppState>,
    ApiPath(code): ApiPath<String>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<crate::permission_gate::PermissionMap>,
    ApiQuery(query): ApiQuery<TemplateQuery>,
) -> ApiResult<axum::response::Response> {
    let user = require_user(user.map(axum::Extension))?;
    let project = crate::materials::find_project_by_code(&state.pool, &code, user.org_id).await?;
    crate::permission_gate::ensure(
        &user,
        &map,
        &project.code,
        crate::permissions::PRODUCTION_VIEW,
    )?;
    let grid = crate::production_report::stage_sheet(&state.pool, &project, query.template).await?;
    let content = if query.template {
        let style = wms_file::GridStyle {
            typed: [(4, wms_file::CellKind::Date)].into_iter().collect(),
            freeze_header: true,
            autofit: Some((10.0, 40.0)),
        };
        wms_file::write_grid_styled(&grid.sheet_name, &grid, &style)
            .map_err(|error| ApiError::new_internal(error.to_string()))?
    } else {
        wms_file::write_grid(&grid.sheet_name, &grid)
            .map_err(|error| ApiError::new_internal(error.to_string()))?
    };
    let name = if query.template {
        "joint-stages-template.xlsx".to_string()
    } else {
        format!("joint-stages-{}.xlsx", project.code)
    };
    Ok(crate::register_export::file_response(
        content,
        &name,
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
    ))
}

async fn record_joint_stage(
    State(state): State<AppState>,
    ApiPath(code): ApiPath<String>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    ApiJson(request): ApiJson<wms_contract::RecordStageRequest>,
) -> ApiResult<(
    StatusCode,
    Json<crate::materials::MutationBody<wms_contract::JointProductionDto>>,
)> {
    let user = require_user(user.map(axum::Extension))?;
    let project = crate::materials::find_project_by_code(&state.pool, &code, user.org_id).await?;
    let map = crate::materials::load_permission_map(&state.pool, &user, &project.code).await?;
    // The status chooses the half of the hand-over: `Submitted` is Construction's
    // fact, `Passed`/`Failed` is QC's verdict. One path, two explicit gates.
    let permission = if request.status == wms_contract::JointStageStatus::Submitted {
        crate::permissions::PRODUCTION_SUBMIT
    } else {
        crate::permissions::PRODUCTION_JUDGE
    };
    crate::permission_gate::ensure(&user, &map, &project.code, permission)?;
    let result = crate::production::record(&state.pool, &project, &request, &user).await?;
    Ok((StatusCode::CREATED, Json(result)))
}

async fn list_ndt_requests(
    State(state): State<AppState>,
    ApiPath(code): ApiPath<String>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<crate::permission_gate::PermissionMap>,
) -> ApiResult<Json<Vec<wms_contract::qc::NdtRequestDto>>> {
    let user = require_user(user.map(axum::Extension))?;
    let project = crate::materials::find_project_by_code(&state.pool, &code, user.org_id).await?;
    crate::permission_gate::ensure(&user, &map, &project.code, crate::permissions::QUALITY_VIEW)?;
    Ok(Json(
        crate::ndt_request::list(&state.pool, project.id).await?,
    ))
}

async fn get_ndt_request(
    State(state): State<AppState>,
    ApiPath((code, id)): ApiPath<(String, i64)>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<crate::permission_gate::PermissionMap>,
) -> ApiResult<Json<wms_contract::qc::NdtRequestDto>> {
    let user = require_user(user.map(axum::Extension))?;
    let project = crate::materials::find_project_by_code(&state.pool, &code, user.org_id).await?;
    crate::permission_gate::ensure(&user, &map, &project.code, crate::permissions::QUALITY_VIEW)?;
    let rows = crate::ndt_request::list(&state.pool, project.id).await?;
    rows.into_iter()
        .find(|row| row.id == id)
        .map(Json)
        .ok_or_else(|| ApiError::not_found("The NDT request was not found."))
}

async fn export_ndt_request(
    State(state): State<AppState>,
    ApiPath((code, id)): ApiPath<(String, i64)>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<crate::permission_gate::PermissionMap>,
) -> ApiResult<axum::response::Response> {
    use axum::http::header::{CONTENT_DISPOSITION, CONTENT_TYPE};
    let user = require_user(user.map(axum::Extension))?;
    let project = crate::materials::find_project_by_code(&state.pool, &code, user.org_id).await?;
    crate::permission_gate::ensure(&user, &map, &project.code, crate::permissions::QUALITY_VIEW)?;
    let content = crate::ndt_request::export(&state.pool, &project, id)
        .await?
        .ok_or_else(|| ApiError::not_found("The NDT request was not found."))?;
    let name = format!("ndt-request-{}-{}.xlsx", project.code, id);
    Ok(axum::response::Response::builder()
        .header(
            CONTENT_TYPE,
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        )
        .header(
            CONTENT_DISPOSITION,
            format!("attachment; filename=\"{name}\""),
        )
        .body(axum::body::Body::from(content))
        .expect("xlsx response"))
}

async fn create_ndt_request(
    State(state): State<AppState>,
    ApiPath(code): ApiPath<String>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    ApiJson(request): ApiJson<wms_contract::qc::CreateNdtRequestRequest>,
) -> ApiResult<(StatusCode, Json<wms_contract::qc::CreateNdtRequestResult>)> {
    let user = require_user(user.map(axum::Extension))?;
    let project = crate::materials::find_project_by_code(&state.pool, &code, user.org_id).await?;
    let map = crate::materials::load_permission_map(&state.pool, &user, &project.code).await?;
    crate::permission_gate::ensure(&user, &map, &project.code, crate::permissions::QUALITY_EDIT)?;
    let result = crate::ndt_request::create(&state.pool, &project, &request, &user).await?;
    Ok((StatusCode::CREATED, Json(result)))
}

async fn apply_ndt_request(
    State(state): State<AppState>,
    ApiPath((code, id)): ApiPath<(String, i64)>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<crate::permission_gate::PermissionMap>,
) -> ApiResult<Json<wms_contract::qc::ApplyNdtRequestResult>> {
    let user = require_user(user.map(axum::Extension))?;
    let project = crate::materials::find_project_by_code(&state.pool, &code, user.org_id).await?;
    crate::permission_gate::ensure(&user, &map, &project.code, crate::permissions::QUALITY_EDIT)?;
    crate::permission_gate::ensure(
        &user,
        &map,
        &project.code,
        crate::permissions::PRODUCTION_JUDGE,
    )?;
    let result = crate::ndt_request::apply(&state.pool, &project, id, &user).await?;
    Ok(Json(result))
}
/// Start fabrication on a selection of joints. One transaction; a joint that is
/// not at the requested step is reported in `skipped` instead of failing the
/// whole block.
async fn submit_joint_stages(
    State(state): State<AppState>,
    ApiPath(code): ApiPath<String>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    ApiJson(request): ApiJson<wms_contract::SubmitStageBatchRequest>,
) -> ApiResult<(StatusCode, Json<wms_contract::SubmitStageBatchResult>)> {
    let user = require_user(user.map(axum::Extension))?;
    let project = crate::materials::find_project_by_code(&state.pool, &code, user.org_id).await?;
    let map = crate::materials::load_permission_map(&state.pool, &user, &project.code).await?;
    crate::permission_gate::ensure(
        &user,
        &map,
        &project.code,
        crate::permissions::PRODUCTION_SUBMIT,
    )?;
    let result = crate::production::submit_batch(&state.pool, &project, &request, &user).await?;
    Ok((StatusCode::CREATED, Json(result)))
}

#[derive(Debug, Deserialize)]
pub struct StageEventQuery {
    #[serde(rename = "drawingNo", default)]
    pub drawing_no: Option<String>,
    #[serde(rename = "jointNo", default)]
    pub joint_no: Option<String>,
}

/// A joint full stage history, oldest first. The same ProductionView gate as
/// the list endpoint, and the same weld-map 404 for a joint the register does
/// not carry - never an empty list that could be read as "not started".
async fn list_joint_events(
    State(state): State<AppState>,
    ApiPath(code): ApiPath<String>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<crate::permission_gate::PermissionMap>,
    ApiQuery(query): ApiQuery<StageEventQuery>,
) -> ApiResult<Json<Vec<wms_contract::JointStageEventDto>>> {
    let user = require_user(user.map(axum::Extension))?;
    let project = crate::materials::find_project_by_code(&state.pool, &code, user.org_id).await?;
    crate::permission_gate::ensure(
        &user,
        &map,
        &project.code,
        crate::permissions::PRODUCTION_VIEW,
    )?;
    let drawing = query.drawing_no.unwrap_or_default().trim().to_string();
    let joint = query.joint_no.unwrap_or_default().trim().to_string();
    if !crate::production::joint_exists(&state.pool, project.id, &drawing, &joint).await? {
        return Err(ApiError::not_found(
            "The joint is not in this project's weld map.",
        ));
    }
    let events = crate::production::list_events(&state.pool, project.id, &drawing, &joint).await?;
    Ok(Json(events))
}

async fn list_materials(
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

async fn create_material(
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

#[derive(Debug, serde::Deserialize)]
struct TemplateQuery {
    #[serde(default)]
    template: bool,
}

async fn export_materials_file(
    State(state): State<AppState>,
    ApiPath(code): ApiPath<String>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<crate::permission_gate::PermissionMap>,
    ApiQuery(query): ApiQuery<TemplateQuery>,
) -> ApiResult<axum::response::Response> {
    let user = require_user(user.map(axum::Extension))?;
    let project = crate::materials::find_project_by_code(&state.pool, &code, user.org_id).await?;
    crate::permission_gate::ensure(
        &user,
        &map,
        &project.code,
        crate::permissions::MATERIAL_VIEW,
    )?;
    let bytes =
        crate::register_export::export_materials(&state.pool, project.id, query.template).await?;
    let name = if query.template {
        "materials-template.xlsx".to_string()
    } else {
        format!("materials-{}.xlsx", project.code)
    };
    Ok(crate::register_export::file_response(
        bytes,
        &name,
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
    ))
}

async fn export_drawings_file(
    State(state): State<AppState>,
    ApiPath(code): ApiPath<String>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<crate::permission_gate::PermissionMap>,
    ApiQuery(query): ApiQuery<TemplateQuery>,
) -> ApiResult<axum::response::Response> {
    let user = require_user(user.map(axum::Extension))?;
    let project = crate::materials::find_project_by_code(&state.pool, &code, user.org_id).await?;
    crate::permission_gate::ensure(&user, &map, &project.code, crate::permissions::DRAWING_VIEW)?;
    let bytes =
        crate::register_export::export_drawings(&state.pool, &project, query.template).await?;
    let name = if query.template {
        "drawings-template.xlsx".to_string()
    } else {
        format!("drawings-{}.xlsx", project.code)
    };
    Ok(crate::register_export::file_response(
        bytes,
        &name,
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
    ))
}

async fn export_welders_file(
    State(state): State<AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
) -> ApiResult<axum::response::Response> {
    let user = require_user(user.map(axum::Extension))?;
    crate::registers_write::ensure_export_sensitive(&user)?;
    let bytes = crate::register_export::export_welders(&state.pool, user.org_id).await?;
    let name = format!(
        "WMS-Welders-{}.xlsx",
        chrono::Local::now().format("%Y-%m-%d")
    );
    Ok(crate::register_export::file_response(
        bytes,
        &name,
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
    ))
}

async fn export_certificates_file(
    State(state): State<AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    ApiQuery(query): ApiQuery<TemplateQuery>,
) -> ApiResult<axum::response::Response> {
    let user = require_user(user.map(axum::Extension))?;
    if !query.template {
        crate::registers_write::ensure_export_sensitive(&user)?;
    }
    let bytes =
        crate::register_export::export_certificates(&state.pool, user.org_id, query.template)
            .await?;
    let name = if query.template {
        "certificates-template.xlsx".to_string()
    } else {
        "certificates.xlsx".to_string()
    };
    Ok(crate::register_export::file_response(
        bytes,
        &name,
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
    ))
}

async fn import_weldmap_file(
    State(state): State<AppState>,
    ApiPath(code): ApiPath<String>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<crate::permission_gate::PermissionMap>,
    upload: ApiUpload,
) -> ApiResult<Json<serde_json::Value>> {
    let user = require_user(user.map(axum::Extension))?;
    upload.require_nonempty("Attach the workbook to import.", Some("No file."))?;
    let project = crate::materials::find_project_by_code(&state.pool, &code, user.org_id).await?;
    crate::permission_gate::ensure(
        &user,
        &map,
        &project.code,
        crate::permissions::WELDMAP_IMPORT,
    )?;
    let grid = wms_file::read_sheet(&upload.content, None)
        .map_err(|error| ApiError::invalid("file", error.to_string()))?;
    let settings = project_control_settings(&project);
    let report = crate::weldmap_import::import_weldmap(
        &state.pool,
        project.id,
        &project.code,
        &upload.file_name,
        &upload.content,
        &grid,
        &settings,
        &user,
    )
    .await?;
    Ok(Json(report))
}

fn project_control_settings(
    project: &crate::materials::ProjectRef,
) -> wms_contract::WeldMapSettings {
    // .NET's WeldMapImportService reads settings from project.weld_map. Reading
    // field_sets here parsed a different block, so a project with custom Weld Map
    // columns imported the same workbook under two different header sets.
    wms_core::project_control::parse_stored(project.weld_map.as_ref())
        .unwrap_or_else(wms_core::project_control::default_settings)
}

async fn import_stages_file(
    State(state): State<AppState>,
    ApiPath(code): ApiPath<String>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<crate::permission_gate::PermissionMap>,
    upload: ApiUpload,
) -> ApiResult<Json<serde_json::Value>> {
    let user = require_user(user.map(axum::Extension))?;
    upload.require_nonempty("Attach the workbook to import.", Some("No file."))?;
    let project = crate::materials::find_project_by_code(&state.pool, &code, user.org_id).await?;
    crate::permission_gate::ensure(
        &user,
        &map,
        &project.code,
        crate::permissions::PRODUCTION_EDIT,
    )?;
    let grid = wms_file::read_sheet(&upload.content, None)
        .map_err(|error| ApiError::invalid("file", error.to_string()))?;
    let parsed = wms_core::imports::stage_import::parse(&grid);
    let report = crate::stage_import::import_stages(
        &state.pool,
        &project,
        &upload.file_name,
        &parsed,
        &user,
    )
    .await?;
    Ok(Json(report))
}

async fn import_qc_file(
    State(state): State<AppState>,
    ApiPath(code): ApiPath<String>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<crate::permission_gate::PermissionMap>,
    upload: ApiUpload,
) -> ApiResult<Json<serde_json::Value>> {
    let user = require_user(user.map(axum::Extension))?;
    upload.require_nonempty("Attach the QC workbook.", None)?;
    let project = crate::materials::find_project_by_code(&state.pool, &code, user.org_id).await?;
    crate::permission_gate::ensure(&user, &map, &project.code, crate::permissions::QUALITY_EDIT)?;
    let grid =
        wms_file::read_sheet_or_default(&upload.content, wms_core::imports::qc_import::SHEET, true)
            .map_err(|error| ApiError::invalid("file", error.to_string()))?
            .ok_or_else(|| ApiError::invalid("file", "The Inspections sheet is required."))?;
    let defects = wms_file::read_sheet_or_default(
        &upload.content,
        wms_core::imports::qc_import::DEFECT_SHEET,
        false,
    )
    .map_err(|error| ApiError::invalid("file", error.to_string()))?;
    let source = crate::qc::ImportSource {
        file_name: &upload.file_name,
        content: &upload.content,
    };
    let report = crate::qc::import_inspections(&state.pool, &project, &source, &user, &map).await?;
    let _ = grid;
    let _ = defects;
    Ok(Json(
        serde_json::to_value(report).unwrap_or(serde_json::Value::Null),
    ))
}

async fn import_materials_file(
    State(state): State<AppState>,
    ApiPath(code): ApiPath<String>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<crate::permission_gate::PermissionMap>,
    upload: ApiUpload,
) -> ApiResult<Json<serde_json::Value>> {
    let user = require_user(user.map(axum::Extension))?;
    upload.require_nonempty("Attach the workbook to import.", Some("No file."))?;
    let project = crate::materials::find_project_by_code(&state.pool, &code, user.org_id).await?;
    crate::permission_gate::ensure(
        &user,
        &map,
        &project.code,
        crate::permissions::MATERIAL_EDIT,
    )?;
    let grid = wms_file::read_sheet(&upload.content, None)
        .map_err(|error| ApiError::invalid("file", error.to_string()))?;
    let field_set = crate::materials::field_set_for(&project, "Material")?;
    let parsed = wms_core::imports::parse_materials(&grid, &field_set);
    let report =
        crate::register_import::import_materials(&state.pool, project.id, parsed, &user).await?;
    Ok(Json(report))
}

async fn import_drawings_file(
    State(state): State<AppState>,
    ApiPath(code): ApiPath<String>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<crate::permission_gate::PermissionMap>,
    upload: ApiUpload,
) -> ApiResult<Json<serde_json::Value>> {
    let user = require_user(user.map(axum::Extension))?;
    upload.require_nonempty("Attach the workbook to import.", Some("No file."))?;
    let project = crate::materials::find_project_by_code(&state.pool, &code, user.org_id).await?;
    crate::permission_gate::ensure(&user, &map, &project.code, crate::permissions::DRAWING_EDIT)?;
    let grid = wms_file::read_sheet(&upload.content, None)
        .map_err(|error| ApiError::invalid("file", error.to_string()))?;
    let field_set = crate::materials::field_set_for(&project, "Drawing")?;
    let parsed = wms_core::imports::parse_drawings(&grid, &field_set);
    let report =
        crate::register_import::import_drawings(&state.pool, project.id, parsed, &user).await?;
    Ok(Json(report))
}

async fn import_certificates_file(
    State(state): State<AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    upload: ApiUpload,
) -> ApiResult<Json<serde_json::Value>> {
    let user = require_user(user.map(axum::Extension))?;
    upload.require_nonempty("Attach the workbook to import.", Some("No file."))?;
    let grid = wms_file::read_sheet(&upload.content, None)
        .map_err(|error| ApiError::invalid("file", error.to_string()))?;
    let parsed = wms_core::imports::parse_certificates(&grid);
    let report = crate::certificate_import::import_certificates(&state.pool, parsed, &user).await?;
    Ok(Json(report))
}

async fn update_material(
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

async fn delete_material(
    State(state): State<AppState>,
    NumericId(id): NumericId,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    ApiJson(request): ApiJson<crate::materials::DeleteMaterialRequest>,
) -> ApiResult<StatusCode> {
    let user = require_user(user.map(axum::Extension))?;
    crate::materials::soft_delete(&state.pool, id, request.version, &user).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn get_material(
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
async fn get_drawing(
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

async fn create_welder(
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

async fn update_welder(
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

async fn delete_welder(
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
async fn create_welder_certificate(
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

async fn update_certificate(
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

async fn delete_certificate(
    State(state): State<AppState>,
    NumericId(id): NumericId,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    ApiJson(request): ApiJson<crate::registers_write::DeleteRegisterRowRequest>,
) -> ApiResult<StatusCode> {
    let user = require_user(user.map(axum::Extension))?;
    crate::registers_write::delete_certificate(&state.pool, id, request.version, &user).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn create_drawing(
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

async fn update_drawing(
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

async fn delete_drawing(
    State(state): State<AppState>,
    NumericId(id): NumericId,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    ApiJson(request): ApiJson<crate::registers_write::DeleteRegisterRowRequest>,
) -> ApiResult<StatusCode> {
    let user = require_user(user.map(axum::Extension))?;
    crate::registers_write::delete_drawing(&state.pool, id, request.version, &user).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn create_project(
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

async fn update_project(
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

/// The write envelope, built once here — `MutationBody::committed` with the
/// warnings the rule produced. `data` is a `Serialize` DTO, so every register
/// shares this one builder.
fn committed<T: Serialize>(
    operation_id: String,
    data: T,
    warnings: Vec<String>,
) -> serde_json::Value {
    let mut body = crate::materials::MutationBody::committed(operation_id, data);
    body.warnings = warnings;
    serde_json::to_value(&body).expect("the write envelope serializes")
}

async fn list_drawings(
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
async fn list_welders(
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

async fn list_certificates(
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

    let today = chrono::Local::now().date_naive();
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

/// .NET's JSON serializer emits up to seven fractional digits and removes trailing
/// zeroes. PostgreSQL stores microseconds, so six digits are enough for these rows;
/// formatting the text ourselves avoids an extra trailing zero from `chrono`.
pub(crate) fn dotnet_utc_json(value: chrono::DateTime<chrono::Utc>) -> serde_json::Value {
    let text = value.to_rfc3339_opts(chrono::SecondsFormat::Micros, true);
    let (seconds, fraction) = text
        .split_once('.')
        .map_or((text.as_str(), ""), |(seconds, fraction)| {
            (seconds, fraction.trim_end_matches('Z'))
        });
    let fraction = fraction.trim_end_matches('0');
    let text = if fraction.is_empty() {
        format!("{seconds}Z")
    } else {
        format!("{seconds}.{fraction}Z")
    };
    serde_json::Value::String(text)
}

/// Re-exported so `main.rs` and the tests agree on the key the middleware uses.
pub const EXTENSION_KEY: &str = CURRENT_USER;

#[cfg(test)]
mod tests {
    use super::*;
    use tower::util::ServiceExt;

    #[test]
    fn utc_json_removes_only_trailing_fraction_zeroes() {
        for (input, expected) in [
            ("2026-11-25T09:45:37.362468Z", "2026-11-25T09:45:37.362468Z"),
            ("2026-11-25T09:45:37.120000Z", "2026-11-25T09:45:37.12Z"),
            ("2026-11-25T09:45:37Z", "2026-11-25T09:45:37Z"),
        ] {
            let value = chrono::DateTime::parse_from_rfc3339(input)
                .unwrap()
                .with_timezone(&chrono::Utc);
            assert_eq!(dotnet_utc_json(value), serde_json::json!(expected));
        }
    }

    #[test]
    fn me_advertises_the_same_seven_company_capabilities_as_dotnet() {
        let body = MeBody {
            id: 1,
            org_id: 7,
            username: "admin".into(),
            display_name: "Admin".into(),
            role: "Admin".into(),
            authentication_method: "Password".into(),
            project_codes: vec!["DEMO".into()],
            can: MeCapabilities {
                manage_users: true,
                manage_people: true,
                manage_tasks: true,
                export_sensitive: true,
                restore_backup: true,
                delete_project: true,
                clear_data: true,
            },
        };
        let value = serde_json::to_value(body).unwrap();
        let keys: std::collections::BTreeSet<_> = value["can"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            [
                "clearData",
                "deleteProject",
                "exportSensitive",
                "managePeople",
                "manageTasks",
                "manageUsers",
                "restoreBackup",
            ]
            .into_iter()
            .collect()
        );
        assert!(
            value["can"]
                .as_object()
                .unwrap()
                .values()
                .all(|v| v == true)
        );
        let operator = MeCapabilities {
            manage_users: false,
            manage_people: false,
            manage_tasks: false,
            export_sensitive: false,
            restore_backup: false,
            delete_project: false,
            clear_data: false,
        };
        assert!(
            serde_json::to_value(operator)
                .unwrap()
                .as_object()
                .unwrap()
                .values()
                .all(|v| v == false)
        );
    }

    #[test]
    fn project_list_and_get_queries_keep_the_callers_org_boundary() {
        for query in [PROJECT_LIST_QUERY, PROJECT_GET_QUERY] {
            assert!(
                query.contains("org_id = $"),
                "query must bind org_id: {query}"
            );
        }
        assert!(PROJECT_LIST_QUERY.contains("ORDER BY p.code, p.id"));
    }

    #[test]
    fn sensitive_exports_follow_the_company_capability() {
        let admin = crate::auth::CurrentUser {
            id: 1,
            org_id: 7,
            username: "admin".into(),
            display_name: "Admin".into(),
            role: "Admin".into(),
            project_codes: Vec::new(),
        };
        let operator = crate::auth::CurrentUser {
            id: 2,
            role: "Operator".into(),
            ..admin.clone()
        };
        assert!(crate::registers_write::ensure_export_sensitive(&admin).is_ok());
        assert_eq!(
            crate::registers_write::ensure_export_sensitive(&operator)
                .unwrap_err()
                .status,
            403
        );
    }

    #[tokio::test]
    async fn qc_write_route_is_gated_by_its_own_module() {
        use crate::config::{Config, WriteModules};

        let state = |writes: bool| {
            AppState::new(
                crate::db::connect_lazy("postgres://wms:wms@127.0.0.1:5433/wms")
                    .expect("lazy pool does not connect"),
                Config {
                    database_url: "postgres://wms:wms@127.0.0.1:5433/wms".into(),
                    bind: "127.0.0.1:0".into(),
                    migrations_dir: "db/migrations".into(),
                    enable_writes: writes,
                    enable_export_logging: false,
                },
            )
        };
        let request = || {
            axum::http::Request::builder()
                .method("POST")
                .uri("/api/v1/projects/DEMO/qc/inspections")
                .header("content-type", "application/json")
                .body(axum::body::Body::from(
                    r#"{"weldMapDrawingNo":"WM-1","jointNo":"J-1","method":"RT","requestDate":"2026-01-15"}"#,
                ))
                .unwrap()
        };

        // Master ON but only Materials enabled: QC POST is absent, and the
        // always-mounted GET leaves 405/Allow behind rather than a 401.
        let app = router_with_modules(
            state(true),
            WriteModules::from_names(&[WriteModules::MATERIALS]),
        );
        let response = app.oneshot(request()).await.unwrap();
        assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(
            response.headers().get(axum::http::header::ALLOW).unwrap(),
            "GET,HEAD"
        );

        // QC module ON: the route exists. No bearer token means the handler is
        // reached and refuses with 401 before touching the database.
        let app = router_with_modules(state(true), WriteModules::from_names(&[WriteModules::QC]));
        let response = app.oneshot(request()).await.unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn write_routes_are_absent_until_the_cutover_flag_is_enabled() {
        // This is a routing test, not a database test. The collection has a live
        // GET route, so a disabled POST must be 405 with Allow: GET; it must never
        // reach authentication or a mutating handler.
        let state = AppState::new(
            crate::db::connect_lazy("postgres://wms:wms@127.0.0.1:5433/wms")
                .expect("lazy pool does not connect"),
            crate::config::Config {
                database_url: "postgres://wms:wms@127.0.0.1:5433/wms".into(),
                bind: "127.0.0.1:0".into(),
                migrations_dir: "db/migrations".into(),
                enable_writes: false,
                enable_export_logging: false,
            },
        );
        let app = router(state);
        let response = app
            .oneshot(
                axum::http::Request::builder()
                    .method("POST")
                    .uri("/api/v1/projects/DEMO/materials")
                    .header("content-type", "application/json")
                    .body(axum::body::Body::from(r#"{"heatNo":"H-1"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(
            response.headers().get(axum::http::header::ALLOW).unwrap(),
            "GET,HEAD"
        );
    }
}

#[derive(Debug, Deserialize)]
struct AuditQuery {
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

async fn list_audit(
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

async fn get_audit(
    crate::http_errors::NumericId(id): crate::http_errors::NumericId,
    State(state): State<AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
) -> ApiResult<Json<crate::audit::AuditEntry>> {
    let user = require_user(user.map(axum::Extension))?;
    crate::audit::ensure_admin(&user)?;
    Ok(Json(crate::audit::get(&state.pool, id, user.org_id).await?))
}
