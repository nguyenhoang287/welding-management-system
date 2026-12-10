use super::*;

#[derive(Debug, serde::Deserialize)]
pub(super) struct TemplateQuery {
    #[serde(default)]
    pub(super) template: bool,
}

pub(super) async fn export_materials_file(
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

pub(super) async fn export_drawings_file(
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

pub(super) async fn export_welders_file(
    State(state): State<AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
) -> ApiResult<axum::response::Response> {
    let user = require_user(user.map(axum::Extension))?;
    crate::registers_write::ensure_export_sensitive(&user)?;
    let bytes = crate::register_export::export_welders(&state.pool, user.org_id).await?;
    let name = format!("WMS-Welders-{}.xlsx", chrono::Utc::now().format("%Y-%m-%d"));
    Ok(crate::register_export::file_response(
        bytes,
        &name,
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
    ))
}

pub(super) async fn export_certificates_file(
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

pub(super) async fn import_weldmap_file(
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
    let grid = read_sheet_blocking(upload.content.clone()).await?;
    let settings = project_control_settings(&project);
    let report = crate::weldmap_import::import_weldmap(crate::weldmap_import::WeldmapImport {
        pool: &state.pool,
        project_id: project.id,
        project_code: &project.code,
        source_name: &upload.file_name,
        bytes: &upload.content,
        grid: &grid,
        settings: &settings,
        user: &user,
    })
    .await?;
    Ok(Json(report))
}

pub(super) fn project_control_settings(
    project: &crate::materials::ProjectRef,
) -> wms_contract::WeldMapSettings {
    // .NET's WeldMapImportService reads settings from project.weld_map. Reading
    // field_sets here parsed a different block, so a project with custom Weld Map
    // columns imported the same workbook under two different header sets.
    wms_core::project_control::parse_stored(project.weld_map.as_ref())
        .unwrap_or_else(wms_core::project_control::default_settings)
}

pub(super) async fn import_stages_file(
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
    let grid = read_sheet_blocking(upload.content).await?;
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

pub(super) async fn import_qc_file(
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
    let source = crate::qc::ImportSource {
        file_name: &upload.file_name,
        content: &upload.content,
    };
    let report = crate::qc::import_inspections(&state.pool, &project, &source, &user, &map).await?;
    Ok(Json(
        serde_json::to_value(report).unwrap_or(serde_json::Value::Null),
    ))
}

pub(super) async fn import_materials_file(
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
    let grid = read_sheet_blocking(upload.content).await?;
    let field_set = crate::materials::field_set_for(&project, "Material")?;
    let parsed = wms_core::imports::parse_materials(&grid, &field_set);
    let report =
        crate::register_import::import_materials(&state.pool, project.id, parsed, &user).await?;
    Ok(Json(report))
}

pub(super) async fn import_drawings_file(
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
    let grid = read_sheet_blocking(upload.content).await?;
    let field_set = crate::materials::field_set_for(&project, "Drawing")?;
    let parsed = wms_core::imports::parse_drawings(&grid, &field_set);
    let report =
        crate::register_import::import_drawings(&state.pool, project.id, parsed, &user).await?;
    Ok(Json(report))
}

pub(super) async fn import_certificates_file(
    State(state): State<AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    upload: ApiUpload,
) -> ApiResult<Json<serde_json::Value>> {
    let user = require_user(user.map(axum::Extension))?;
    upload.require_nonempty("Attach the workbook to import.", Some("No file."))?;
    let grid = read_sheet_blocking(upload.content).await?;
    let parsed = wms_core::imports::parse_certificates(&grid);
    let report = crate::certificate_import::import_certificates(&state.pool, parsed, &user).await?;
    Ok(Json(report))
}

pub(super) async fn export_wps_file(
    State(state): State<AppState>,
    ApiPath(code): ApiPath<String>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<crate::permission_gate::PermissionMap>,
    ApiQuery(query): ApiQuery<TemplateQuery>,
) -> ApiResult<axum::response::Response> {
    let user = require_user(user.map(axum::Extension))?;
    let project = crate::materials::find_project_by_code(&state.pool, &code, user.org_id).await?;
    crate::permission_gate::ensure(&user, &map, &project.code, crate::permissions::WPS_VIEW)?;
    let bytes = crate::register_export::export_wps(&state.pool, &project, query.template).await?;
    let name = if query.template {
        "wps-template.xlsx".to_string()
    } else {
        format!("wps-{}.xlsx", project.code)
    };
    Ok(crate::register_export::file_response(
        bytes,
        &name,
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
    ))
}

/// One workbook, one transaction. A row is one revision of one WPS; a head is
/// created on demand. Approved revisions are refused here - approval is the
/// explicit action, never a side effect of a spreadsheet.
pub(super) async fn import_wps_file(
    State(state): State<AppState>,
    ApiPath(code): ApiPath<String>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<crate::permission_gate::PermissionMap>,
    upload: ApiUpload,
) -> ApiResult<Json<serde_json::Value>> {
    let user = require_user(user.map(axum::Extension))?;
    upload.require_nonempty("Attach the workbook to import.", Some("No file."))?;
    let project = crate::materials::find_project_by_code(&state.pool, &code, user.org_id).await?;
    crate::permission_gate::ensure(&user, &map, &project.code, crate::permissions::WPS_EDIT)?;
    let grid = read_sheet_blocking(upload.content).await?;
    let parsed = wms_core::imports::parse_wps(&grid);
    let report = crate::register_import::import_wps(&state.pool, project.id, parsed, &user).await?;
    Ok(Json(report))
}
