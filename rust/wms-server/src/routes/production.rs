use super::*;

/// The pipeline screen and dashboard use the same joint read model. Returning the
/// derived states here lets the shadow comparison prove they cannot disagree.
pub(super) async fn list_joints(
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
pub(super) async fn get_weld_map_settings(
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
pub(super) async fn put_weld_map_settings(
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

pub(super) async fn list_weld_map_rows(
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

pub(super) async fn list_weld_map_batches(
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
pub(super) async fn list_qac_source_rows(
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
pub(super) struct ProductionExportQuery {
    #[serde(default)]
    format: Option<String>,
    #[serde(rename = "drawingNo", default)]
    drawing_no: Option<String>,
    #[serde(rename = "jointNo", default)]
    joint_no: Option<String>,
    #[serde(default)]
    stage: Option<String>,
}

pub(super) async fn export_joint_production(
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
    let export = crate::reports::render_blocking(format, stem, model).await?;
    if state.config.enable_writes {
        let mut tx = state.pool.begin().await?;
        crate::export_log::record(
            &mut tx,
            crate::export_log::ExportRecord {
                project_id: project.id,
                revision: &export.revision,
                discipline: &export.discipline,
                file_name: &export.file_name,
                row_count: export.row_count,
                template: export.template.as_deref(),
            },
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

pub(super) async fn export_joint_stages(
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
    let template = query.template;
    let content = tokio::task::spawn_blocking(move || -> ApiResult<Vec<u8>> {
        if template {
            let style = wms_file::GridStyle {
                typed: [(4, wms_file::CellKind::Date)].into_iter().collect(),
                freeze_header: true,
                autofit: Some((10.0, 40.0)),
            };
            wms_file::write_grid_styled(&grid.sheet_name, &grid, &style)
                .map_err(|error| ApiError::new_internal(error.to_string()))
        } else {
            wms_file::write_grid(&grid.sheet_name, &grid)
                .map_err(|error| ApiError::new_internal(error.to_string()))
        }
    })
    .await
    .map_err(|error| ApiError::new_internal(format!("report rendering failed: {error}")))??;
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

pub(super) async fn record_joint_stage(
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

pub(super) async fn list_ndt_requests(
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

pub(super) async fn get_ndt_request(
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

pub(super) async fn export_ndt_request(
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

pub(super) async fn create_ndt_request(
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

pub(super) async fn apply_ndt_request(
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
pub(super) async fn submit_joint_stages(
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
pub(super) async fn list_joint_events(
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
