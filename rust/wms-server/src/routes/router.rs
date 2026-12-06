//! Route assembly, separated from the handlers so the table can grow without
//! turning routes.rs into one 3k-line file. The handlers and middleware stay
//! in the parent module; use super::* reaches their private names.

use super::*;
use crate::config::WriteModules;

pub fn router(state: AppState) -> Router {
    router_with_modules(state, crate::config::WriteModules::from_env())
}

/// The same router with an injected module set. Production reads the set once
/// from the environment; tests use this entry point so a module gate can be
/// proved without mutating process-global env vars alongside parallel tests.
pub fn router_with_modules(state: AppState, modules: WriteModules) -> Router {
    let api = read_routes(Router::new());
    let api = write_routes(api, &state, &modules);
    finish_routes(api, state)
}

fn read_routes(api: Router<AppState>) -> Router<AppState> {
    api.route("/healthz", get(healthz))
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
        .route(
            "/api/v1/projects/{code}/data-control:export",
            get(export_data_control),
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
        // WPS register reads: the project list, one head with all revisions,
        // and the bytes of one attached file.
        .route("/api/v1/projects/{code}/wps", get(crate::wps::list))
        .route("/api/v1/projects/{code}/wps:export", get(export_wps_file))
        .route("/api/v1/wps/{id}", get(crate::wps::get))
        .route("/api/v1/wps/{id}/usage", get(crate::wps::usage))
        .route(
            "/api/v1/projects/{code}/wps-review",
            get(crate::wps::review_queue),
        )
        .route(
            "/api/v1/wps/files/{id}/content",
            get(crate::wps::file_content),
        )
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
            "/api/v1/projects/{code}/qc/amendments/list",
            get(crate::qc::list_qc_amendments),
        )
        .route(
            "/api/v1/projects/{code}/qc/orphan-joints",
            get(crate::qc::list_qc_orphan_joints),
        )
        .route(
            "/api/v1/projects/{code}/qc/inspections:export",
            get(crate::qc::export_qc_inspections),
        )
        .route(
            "/api/v1/projects/{code}/qc/report",
            get(crate::qc::export_qc_report),
        )
}

fn write_routes(
    api: Router<AppState>,
    state: &AppState,
    modules: &WriteModules,
) -> Router<AppState> {
    let mut api = api;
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

        if modules.allows(crate::config::WriteModules::WPS) {
            api = api
                .route("/api/v1/projects/{code}/wps", post(create_wps))
                .route("/api/v1/projects/{code}/wps:import", post(import_wps_file))
                .route(
                    "/api/v1/projects/{code}/wps-review:resolve",
                    post(resolve_wps_review),
                )
                .route("/api/v1/wps/{id}", patch(update_wps).delete(delete_wps))
                .route("/api/v1/wps/{id}/revisions", post(create_wps_revision))
                // A revision id is globally unique, so the row routes do not
                // repeat the head in the path (no two-id route).
                // A verb action rides the row segment as `{id}:approve`, the
                // same spelling the task and QC routes use: matchit has no
                // partial-segment parameters, so the handler splits the tail.
                .route(
                    "/api/v1/wps/revisions/{id}",
                    patch(update_wps_revision)
                        .delete(delete_wps_revision)
                        .post(wps_revision_action),
                )
                // Multipart upload; the kind rides the query string
                // (?kind=PrimaryPdf|Supporting). A blob row deletes by its own id.
                .route(
                    "/api/v1/wps/revisions/{id}/files",
                    post(crate::wps::upload_file),
                )
                .route("/api/v1/wps/files/{id}", delete(crate::wps::delete_file));
        } // end wps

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
                    "/api/v1/projects/{code}/data-control:import",
                    post(import_data_control_file),
                )
                .route(
                    "/api/v1/projects/{code}/data-control/rows:batch",
                    patch(update_data_control_batch),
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
                )
                .route(
                    "/api/v1/projects/{code}/qc/amendments",
                    post(crate::qc::propose_qc_amendment),
                )
                .route(
                    "/api/v1/projects/{code}/qc/amendments/{tail}",
                    post(crate::qc::apply_qc_amendment),
                );
        } // end qc
    }
    api
}

fn finish_routes(api: Router<AppState>, state: AppState) -> Router {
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
        // Any successful write can change the QC read model; drop every cached
        // project after the response so the next page rebuilds from committed
        // facts. A failed write rolled back, so its cache is still correct.
        .layer(axum::middleware::from_fn(
            |request: axum::extract::Request, next: axum::middleware::Next| async move {
                let method = request.method().clone();
                let write = method != axum::http::Method::GET && method != axum::http::Method::HEAD;
                let response = next.run(request).await;
                if write && response.status().is_success() {
                    crate::qc_data::invalidate_all();
                }
                response
            },
        ))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            authenticate,
        ))
        // Last layer = first to run. The id and the timer must cover
        // authentication failures and 404/405 fallbacks too, not just handlers
        // that resolved a user.
        .layer(axum::middleware::from_fn(
            crate::request_context::middleware,
        ))
        .fallback(not_found)
        .method_not_allowed_fallback(method_not_allowed)
        .with_state(state)
}
