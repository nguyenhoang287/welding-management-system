//! Route assembly, separated from handlers so the route table stays one
//! concise, auditable source of truth for both Axum and `/openapi/v1.json`.

use std::sync::Arc;

use axum::routing::MethodRouter;

use super::*;
use crate::openapi::{Catalogue, MountedRoute};

struct RouteBuilder {
    router: Router<AppState>,
    routes: Vec<MountedRoute>,
}

impl RouteBuilder {
    fn new() -> Self {
        Self {
            router: Router::new(),
            routes: Vec::new(),
        }
    }

    fn mount(
        mut self,
        path: &'static str,
        verbs: &[&'static str],
        tag: &'static str,
        is_write: bool,
        handler: MethodRouter<AppState>,
    ) -> Self {
        for &verb in verbs {
            self.routes.push(MountedRoute {
                public_path: path,
                template: path,
                verb,
                tag,
                is_write,
            });
        }
        self.router = self.router.route(path, handler);
        self
    }

    /// Mount one Axum route whose handler dispatches one or more public
    /// `(verb, public_path)` operations (used for `{id}:action` verb routes).
    fn mount_public(
        mut self,
        template: &'static str,
        ops: &[(&'static str, &'static str)],
        tag: &'static str,
        is_write: bool,
        handler: MethodRouter<AppState>,
    ) -> Self {
        for &(verb, public_path) in ops {
            self.routes.push(MountedRoute {
                public_path,
                template,
                verb,
                tag,
                is_write,
            });
        }
        self.router = self.router.route(template, handler);
        self
    }

    fn get_route(
        self,
        path: &'static str,
        tag: &'static str,
        handler: MethodRouter<AppState>,
    ) -> Self {
        self.mount(path, &["get"], tag, false, handler)
    }

    fn post_always(
        self,
        path: &'static str,
        tag: &'static str,
        handler: MethodRouter<AppState>,
    ) -> Self {
        self.mount(path, &["post"], tag, false, handler)
    }

    fn post_write(
        self,
        path: &'static str,
        tag: &'static str,
        handler: MethodRouter<AppState>,
    ) -> Self {
        self.mount(path, &["post"], tag, true, handler)
    }

    fn patch_write(
        self,
        path: &'static str,
        tag: &'static str,
        handler: MethodRouter<AppState>,
    ) -> Self {
        self.mount(path, &["patch"], tag, true, handler)
    }

    fn put_write(
        self,
        path: &'static str,
        tag: &'static str,
        handler: MethodRouter<AppState>,
    ) -> Self {
        self.mount(path, &["put"], tag, true, handler)
    }

    fn delete_write(
        self,
        path: &'static str,
        tag: &'static str,
        handler: MethodRouter<AppState>,
    ) -> Self {
        self.mount(path, &["delete"], tag, true, handler)
    }
}

fn assemble(enable_writes: bool) -> RouteBuilder {
    let builder = read_routes(RouteBuilder::new());
    if enable_writes {
        write_routes(builder)
    } else {
        builder
    }
}

pub fn router(state: AppState) -> Router {
    let built = assemble(state.config.enable_writes);
    let catalogue = Arc::new(Catalogue::from_routes(&built.routes).to_json());
    finish_routes(built.router, state, catalogue)
}

#[cfg(test)]
pub(crate) fn describe_routes(enable_writes: bool) -> Vec<MountedRoute> {
    assemble(enable_writes).routes
}

fn read_routes(api: RouteBuilder) -> RouteBuilder {
    api.get_route("/healthz", "System", get(healthz))
        .get_route("/readyz", "System", get(readyz))
        .get_route("/openapi/v1.json", "System", get(openapi_document))
        .post_always("/api/v1/auth/login", "Auth", post(login))
        .post_always("/api/v1/auth/refresh", "Auth", post(refresh))
        .post_always("/api/v1/auth/logout", "Auth", post(logout))
        .get_route("/api/v1/me", "Auth", get(me))
        .get_route("/api/v1/projects", "Projects", get(list_projects))
        .get_route("/api/v1/projects/{code}", "Projects", get(get_project))
        .get_route(
            "/api/v1/projects/{code}/dashboard",
            "Dashboard",
            get(dashboard),
        )
        .get_route(
            "/api/v1/projects/{code}/joint-production",
            "Production",
            get(list_joints),
        )
        .get_route(
            "/api/v1/projects/{code}/joint-production/events",
            "Production",
            get(list_joint_events),
        )
        .get_route(
            "/api/v1/projects/{code}/weld-summary",
            "Production",
            get(get_weld_summary),
        )
        .get_route(
            "/api/v1/projects/{code}/weld-summary:report",
            "Reports",
            get(export_weld_summary),
        )
        .get_route(
            "/api/v1/projects/{code}/data-control",
            "DataControl",
            get(get_data_control),
        )
        .get_route(
            "/api/v1/projects/{code}/data-control:export",
            "DataControl",
            get(export_data_control),
        )
        .get_route(
            "/api/v1/projects/{code}/qc-grid/{kind}",
            "QC",
            get(get_qc_grid),
        )
        .get_route(
            "/api/v1/projects/{code}/ndt-requests",
            "QC",
            get(list_ndt_requests),
        )
        .get_route(
            "/api/v1/projects/{code}/ndt-requests/{id}",
            "QC",
            get(get_ndt_request),
        )
        .get_route(
            "/api/v1/projects/{code}/ndt-requests/{id}/export",
            "QC",
            get(export_ndt_request),
        )
        .get_route(
            "/api/v1/projects/{code}/joint-production:export",
            "Reports",
            get(export_joint_production),
        )
        .get_route(
            "/api/v1/projects/{code}/joint-stages:export",
            "Production",
            get(export_joint_stages),
        )
        .get_route(
            "/api/v1/projects/{code}/weld-map-settings",
            "Projects",
            get(get_weld_map_settings),
        )
        .get_route(
            "/api/v1/projects/{code}/field-sets/{entity}",
            "Projects",
            get(crate::field_sets::get),
        )
        .get_route(
            "/api/v1/projects/{code}/weld-map-rows",
            "Production",
            get(list_weld_map_rows),
        )
        .get_route(
            "/api/v1/projects/{code}/qac-batches",
            "Production",
            get(list_weld_map_batches),
        )
        .get_route(
            "/api/v1/qac-batches/{id}/rows",
            "Production",
            get(list_qac_source_rows),
        )
        .get_route(
            "/api/v1/changes",
            "Sync",
            get(crate::changes::list_global_changes),
        )
        .get_route(
            "/api/v1/projects/{code}/changes",
            "Sync",
            get(crate::changes::list_project_changes),
        )
        .get_route(
            "/api/v1/projects/{code}/materials",
            "Materials",
            get(list_materials),
        )
        .get_route(
            "/api/v1/projects/{code}/materials:export",
            "Materials",
            get(export_materials_file),
        )
        .get_route("/api/v1/materials/{id}", "Materials", get(get_material))
        .get_route(
            "/api/v1/projects/{code}/drawings",
            "Drawings",
            get(list_drawings),
        )
        .get_route("/api/v1/drawings/{id}", "Drawings", get(get_drawing))
        .get_route("/api/v1/projects/{code}/wps", "WPS", get(crate::wps::list))
        .get_route(
            "/api/v1/projects/{code}/wps:export",
            "WPS",
            get(export_wps_file),
        )
        .get_route("/api/v1/wps/{id}", "WPS", get(crate::wps::get))
        .get_route("/api/v1/wps/{id}/usage", "WPS", get(crate::wps::usage))
        .get_route(
            "/api/v1/projects/{code}/wps-review",
            "WPS",
            get(crate::wps::review_queue),
        )
        .get_route(
            "/api/v1/wps/files/{id}/content",
            "WPS",
            get(crate::wps::file_content),
        )
        .get_route(
            "/api/v1/projects/{code}/drawings:export",
            "Drawings",
            get(export_drawings_file),
        )
        .get_route("/api/v1/welders", "Workforce", get(list_welders))
        .get_route(
            "/api/v1/welders/{id}",
            "Workforce",
            get(crate::welder_detail::get_welder_detail_handler),
        )
        .get_route(
            "/api/v1/welders/{id}/certificates",
            "Workforce",
            get(crate::welder_detail::list_welder_certificates_handler),
        )
        .get_route(
            "/api/v1/welders/{id}/readiness",
            "Workforce",
            get(crate::welder_detail::get_readiness_handler),
        )
        .get_route(
            "/api/v1/welders/{id}/employment",
            "Workforce",
            get(crate::workforce::list_employment_handler),
        )
        .get_route(
            "/api/v1/welders/{id}/availability",
            "Workforce",
            get(crate::workforce::get_availability_handler),
        )
        .get_route(
            "/api/v1/welders/{id}/availability/blocks",
            "Workforce",
            get(crate::workforce::list_availability_blocks_handler),
        )
        .get_route(
            "/api/v1/welders/{id}/training",
            "Workforce",
            get(crate::workforce::list_training_handler),
        )
        .get_route(
            "/api/v1/welders:export",
            "Workforce",
            get(export_welders_file),
        )
        .get_route("/api/v1/certificates", "Workforce", get(list_certificates))
        .get_route(
            "/api/v1/certificates/{id}",
            "Workforce",
            get(crate::welder_detail::get_certificate_handler),
        )
        .get_route(
            "/api/v1/certificates/{id}/standing",
            "Workforce",
            get(crate::welder_detail::get_certificate_standing_handler),
        )
        .get_route(
            "/api/v1/certificates:export",
            "Workforce",
            get(export_certificates_file),
        )
        .get_route("/api/v1/audit", "Audit", get(list_audit))
        .get_route("/api/v1/audit/{id}", "Audit", get(get_audit))
        .get_route("/api/v1/users", "Users", get(crate::users::list))
        .get_route("/api/v1/users/{id}", "Users", get(crate::users::get))
        .get_route(
            "/api/v1/users/{id}/sessions",
            "Users",
            get(crate::users::list_sessions),
        )
        .get_route("/api/v1/tasks", "Tasks", get(crate::tasks::list))
        .get_route("/api/v1/tasks/{id}", "Tasks", get(crate::tasks::get))
        .get_route(
            "/api/v1/notifications",
            "Notifications",
            get(crate::notifications::list),
        )
        .get_route(
            "/api/v1/notifications/{id}",
            "Notifications",
            get(crate::notifications::get),
        )
        .get_route(
            "/api/v1/attachments",
            "Attachments",
            get(crate::attachments::list),
        )
        .get_route(
            "/api/v1/attachments/{id}",
            "Attachments",
            get(crate::attachments::get),
        )
        .get_route(
            "/api/v1/projects/{code}/qc/inspections",
            "QC",
            get(crate::qc::list_qc_inspections),
        )
        .get_route(
            "/api/v1/projects/{code}/qc/inspections/{id}/defects",
            "QC",
            get(crate::qc::list_qc_inspection_defects),
        )
        .get_route(
            "/api/v1/projects/{code}/qc/holds",
            "QC",
            get(crate::qc::list_qc_holds),
        )
        .get_route(
            "/api/v1/projects/{code}/qc/joints/{drawingNo}/{jointNo}/summary",
            "QC",
            get(crate::qc::get_joint_qc_summary),
        )
        .mount_public(
            "/api/v1/projects/{code}/qc/jobs/{tail}",
            &[
                ("get", "/api/v1/projects/{code}/qc/jobs/{id}"),
                ("get", "/api/v1/projects/{code}/qc/jobs/{id}:report"),
            ],
            "QC",
            false,
            get(crate::qc::get_qc_job_or_report),
        )
        .get_route(
            "/api/v1/projects/{code}/qc/amendments/list",
            "QC",
            get(crate::qc::list_qc_amendments),
        )
        .get_route(
            "/api/v1/projects/{code}/qc/orphan-joints",
            "QC",
            get(crate::qc::list_qc_orphan_joints),
        )
        .get_route(
            "/api/v1/projects/{code}/qc/inspections:export",
            "QC",
            get(crate::qc::export_qc_inspections),
        )
        .get_route(
            "/api/v1/projects/{code}/qc/report",
            "Reports",
            get(crate::qc::export_qc_report),
        )
}

fn write_routes(api: RouteBuilder) -> RouteBuilder {
    api
        // Materials & weld-map imports
        .post_write(
            "/api/v1/projects/{code}/materials",
            "Materials",
            post(create_material),
        )
        .post_write(
            "/api/v1/projects/{code}/materials:import",
            "Materials",
            post(import_materials_file),
        )
        .post_write(
            "/api/v1/projects/{code}/weld-map-rows:import",
            "Production",
            post(import_weldmap_file),
        )
        .mount(
            "/api/v1/materials/{id}",
            &["patch", "delete"],
            "Materials",
            true,
            patch(update_material).delete(delete_material),
        )
        // Production stages
        .post_write(
            "/api/v1/projects/{code}/joint-production:record",
            "Production",
            post(record_joint_stage),
        )
        .post_write(
            "/api/v1/projects/{code}/joint-production:submit-batch",
            "Production",
            post(submit_joint_stages),
        )
        .post_write(
            "/api/v1/projects/{code}/joint-stages:import",
            "Production",
            post(import_stages_file),
        )
        // Workforce & certificates
        .post_write("/api/v1/welders", "Workforce", post(create_welder))
        .mount(
            "/api/v1/welders/{id}",
            &["patch", "delete"],
            "Workforce",
            true,
            patch(update_welder).delete(delete_welder),
        )
        .post_write(
            "/api/v1/welders/{id}/certificates",
            "Workforce",
            post(create_welder_certificate),
        )
        .mount(
            "/api/v1/certificates/{id}",
            &["patch", "delete"],
            "Workforce",
            true,
            patch(update_certificate).delete(delete_certificate),
        )
        .post_write(
            "/api/v1/welders/{id}/employment",
            "Workforce",
            post(crate::workforce::create_employment_handler),
        )
        .mount(
            "/api/v1/welders/{id}/employment/{periodId}",
            &["patch", "delete"],
            "Workforce",
            true,
            patch(crate::workforce::update_employment_handler)
                .delete(crate::workforce::delete_employment_handler),
        )
        .post_write(
            "/api/v1/welders/{id}/availability",
            "Workforce",
            post(crate::workforce::create_availability_handler),
        )
        .mount(
            "/api/v1/welders/{id}/availability/{blockId}",
            &["patch", "delete"],
            "Workforce",
            true,
            patch(crate::workforce::update_availability_handler)
                .delete(crate::workforce::delete_availability_handler),
        )
        .post_write(
            "/api/v1/welders/{id}/training",
            "Workforce",
            post(crate::workforce::create_training_handler),
        )
        .mount(
            "/api/v1/welders/{id}/training/{trainingId}",
            &["patch", "delete"],
            "Workforce",
            true,
            patch(crate::workforce::update_training_handler)
                .delete(crate::workforce::delete_training_handler),
        )
        // Projects & settings
        .post_write("/api/v1/projects", "Projects", post(create_project))
        .patch_write("/api/v1/projects/{code}", "Projects", patch(update_project))
        .put_write(
            "/api/v1/projects/{code}/field-sets/{entity}",
            "Projects",
            put(crate::field_sets::put),
        )
        .put_write(
            "/api/v1/projects/{code}/weld-map-settings",
            "Projects",
            put(put_weld_map_settings),
        )
        // Drawings & certificate imports
        .post_write(
            "/api/v1/projects/{code}/drawings",
            "Drawings",
            post(create_drawing),
        )
        .post_write(
            "/api/v1/projects/{code}/drawings:import",
            "Drawings",
            post(import_drawings_file),
        )
        .post_write(
            "/api/v1/certificates:import",
            "Workforce",
            post(import_certificates_file),
        )
        .mount(
            "/api/v1/drawings/{id}",
            &["patch", "delete"],
            "Drawings",
            true,
            patch(update_drawing).delete(delete_drawing),
        )
        // WPS register
        .post_write("/api/v1/projects/{code}/wps", "WPS", post(create_wps))
        .post_write(
            "/api/v1/projects/{code}/wps:import",
            "WPS",
            post(import_wps_file),
        )
        .post_write(
            "/api/v1/projects/{code}/wps-review:resolve",
            "WPS",
            post(resolve_wps_review),
        )
        .mount(
            "/api/v1/wps/{id}",
            &["patch", "delete"],
            "WPS",
            true,
            patch(update_wps).delete(delete_wps),
        )
        .post_write(
            "/api/v1/wps/{id}/revisions",
            "WPS",
            post(create_wps_revision),
        )
        .mount_public(
            "/api/v1/wps/revisions/{id}",
            &[
                ("patch", "/api/v1/wps/revisions/{id}"),
                ("delete", "/api/v1/wps/revisions/{id}"),
                ("post", "/api/v1/wps/revisions/{id}:approve"),
                ("post", "/api/v1/wps/revisions/{id}:obsolete"),
            ],
            "WPS",
            true,
            patch(update_wps_revision)
                .delete(delete_wps_revision)
                .post(wps_revision_action),
        )
        .post_write(
            "/api/v1/wps/revisions/{id}/files",
            "WPS",
            post(crate::wps::upload_file),
        )
        .delete_write(
            "/api/v1/wps/files/{id}",
            "WPS",
            delete(crate::wps::delete_file),
        )
        // Accounts
        .post_write("/api/v1/users", "Users", post(crate::users::create))
        .patch_write("/api/v1/users/{id}", "Users", patch(crate::users::update))
        .post_write(
            "/api/v1/users/{id}/password",
            "Users",
            post(crate::users::change_password),
        )
        // Tasks, notifications & attachments
        .post_write("/api/v1/tasks", "Tasks", post(crate::tasks::create))
        .mount_public(
            "/api/v1/tasks/{id}",
            &[
                ("patch", "/api/v1/tasks/{id}"),
                ("delete", "/api/v1/tasks/{id}"),
                ("post", "/api/v1/tasks/{id}:done"),
                ("post", "/api/v1/tasks/{id}:folder"),
            ],
            "Tasks",
            true,
            patch(crate::tasks::update)
                .delete(crate::tasks::delete)
                .post(crate::tasks::task_action),
        )
        .mount_public(
            "/api/v1/notifications/{id}",
            &[
                ("post", "/api/v1/notifications/{id}:acknowledge"),
                ("post", "/api/v1/notifications/{id}:reschedule"),
            ],
            "Notifications",
            true,
            post(crate::notifications::notification_action),
        )
        .post_write(
            "/api/v1/attachments",
            "Attachments",
            post(crate::attachments::create),
        )
        .mount(
            "/api/v1/attachments/{id}",
            &["patch", "delete"],
            "Attachments",
            true,
            patch(crate::attachments::update).delete(crate::attachments::delete),
        )
        // Data Control, NDT requests & QC evidence
        .patch_write(
            "/api/v1/projects/{code}/data-control/rows",
            "DataControl",
            patch(update_data_control),
        )
        .post_write(
            "/api/v1/projects/{code}/data-control:import",
            "DataControl",
            post(import_data_control_file),
        )
        .patch_write(
            "/api/v1/projects/{code}/data-control/rows:batch",
            "DataControl",
            patch(update_data_control_batch),
        )
        .post_write(
            "/api/v1/projects/{code}/ndt-requests",
            "QC",
            post(create_ndt_request),
        )
        .post_write(
            "/api/v1/projects/{code}/ndt-requests/{id}/apply",
            "QC",
            post(apply_ndt_request),
        )
        .post_write(
            "/api/v1/projects/{code}/qc/inspections",
            "QC",
            post(crate::qc::create_qc_inspection),
        )
        .mount_public(
            "/api/v1/projects/{code}/qc/inspections/{tail}",
            &[("post", "/api/v1/projects/{code}/qc/inspections/{id}:result")],
            "QC",
            true,
            post(crate::qc::record_qc_inspection_result),
        )
        .post_write(
            "/api/v1/projects/{code}/qc/inspections/{id}/defects",
            "QC",
            post(crate::qc::add_qc_inspection_defect),
        )
        .post_write(
            "/api/v1/projects/{code}/qc/inspections/{id}/repairs",
            "QC",
            post(crate::qc::create_qc_repair),
        )
        .post_write(
            "/api/v1/projects/{code}/qc/holds",
            "QC",
            post(crate::qc::set_qc_hold),
        )
        .mount_public(
            "/api/v1/projects/{code}/qc/holds/{tail}",
            &[("post", "/api/v1/projects/{code}/qc/holds/{id}:release")],
            "QC",
            true,
            post(crate::qc::release_qc_hold),
        )
        .mount_public(
            "/api/v1/projects/{code}/qc/repairs/{tail}",
            &[(
                "post",
                "/api/v1/projects/{code}/qc/repairs/{id}:qualification",
            )],
            "QC",
            true,
            post(crate::qc::check_qc_repair_qualification),
        )
        .post_write(
            "/api/v1/projects/{code}/qc/inspections:record",
            "QC",
            post(crate::qc::record_qc_inspection_report),
        )
        .post_write(
            "/api/v1/projects/{code}/qc/inspections:import",
            "QC",
            post(import_qc_file),
        )
        .post_write(
            "/api/v1/projects/{code}/qc/jobs",
            "QC",
            post(crate::qc::prepare_qc_job_approval),
        )
        .mount_public(
            "/api/v1/projects/{code}/qc/jobs/{tail}",
            &[("post", "/api/v1/projects/{code}/qc/jobs/{id}:approve")],
            "QC",
            true,
            post(crate::qc::approve_qc_job),
        )
        .post_write(
            "/api/v1/projects/{code}/qc/amendments",
            "QC",
            post(crate::qc::propose_qc_amendment),
        )
        .post_write(
            "/api/v1/projects/{code}/qc/amendments/{tail}",
            "QC",
            post(crate::qc::apply_qc_amendment),
        )
}

fn finish_routes(
    api: Router<AppState>,
    state: AppState,
    openapi_doc: Arc<serde_json::Value>,
) -> Router {
    let api = api
        .method_not_allowed_fallback(method_not_allowed)
        .layer(axum::Extension(openapi_doc))
        .layer(axum::middleware::from_fn_with_state(
            state.pool.clone(),
            crate::permission_gate::load_for_request,
        ))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            crate::idempotency::middleware,
        ));
    Router::new()
        .merge(api)
        .layer(axum::middleware::from_fn(
            |request: axum::extract::Request, next: axum::middleware::Next| async move {
                let method = request.method().clone();
                let write = method != axum::http::Method::GET && method != axum::http::Method::HEAD;
                let path = if write {
                    Some(request.uri().path().to_string())
                } else {
                    None
                };
                let response = next.run(request).await;
                if let Some(path) = path
                    && response.status().is_success()
                {
                    crate::qc_data::invalidate_for_write(&path);
                }
                response
            },
        ))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            authenticate,
        ))
        .layer(axum::middleware::from_fn(
            crate::request_context::middleware,
        ))
        .fallback(not_found)
        .method_not_allowed_fallback(method_not_allowed)
        .with_state(state)
}
