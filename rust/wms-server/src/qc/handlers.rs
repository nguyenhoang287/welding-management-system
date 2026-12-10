use super::*;

pub async fn list_qc_inspections(
    axum::extract::State(state): axum::extract::State<AppState>,
    QcCode(code): QcCode,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<PermissionMap>,
    ApiQuery(query): ApiQuery<QcListQuery>,
) -> ApiResult<axum::Json<QcPaged<InspectionDto>>> {
    let user = require_user(user.map(axum::Extension))?;
    let project = project_of(&state.pool, &code, &user).await?;
    list_inspections(&state.pool, &project, &query, &user, &map)
        .await
        .map(axum::Json)
}

#[derive(Debug, serde::Deserialize)]
pub struct AmendmentListQuery {
    #[serde(rename = "inspectionId", default)]
    pub inspection_id: Option<i64>,
}

pub async fn propose_qc_amendment(
    axum::extract::State(state): axum::extract::State<AppState>,
    QcCode(code): QcCode,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<PermissionMap>,
    ApiJson(request): ApiJson<CreateAmendmentRequest>,
) -> ApiResult<(
    axum::http::StatusCode,
    axum::Json<crate::materials::MutationBody<AmendmentDto>>,
)> {
    let user = require_user(user.map(axum::Extension))?;
    let project = project_of(&state.pool, &code, &user).await?;
    let data = amendment::propose(&state.pool, &project, &request, &user, &map).await?;
    Ok((
        axum::http::StatusCode::CREATED,
        axum::Json(crate::materials::MutationBody::committed(
            crate::materials::new_operation_id(),
            data,
        )),
    ))
}

pub async fn apply_qc_amendment(
    axum::extract::State(state): axum::extract::State<AppState>,
    QcCode(code): QcCode,
    QcAmendmentApplyTail(id): QcAmendmentApplyTail,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<PermissionMap>,
    ApiJson(request): ApiJson<DecideAmendmentRequest>,
) -> ApiResult<(
    axum::http::StatusCode,
    axum::Json<crate::materials::MutationBody<AmendmentDto>>,
)> {
    let user = require_user(user.map(axum::Extension))?;
    let project = project_of(&state.pool, &code, &user).await?;
    let data = amendment::apply(&state.pool, &project, id, &request, &user, &map).await?;
    Ok((
        axum::http::StatusCode::CREATED,
        axum::Json(crate::materials::MutationBody::committed(
            crate::materials::new_operation_id(),
            data,
        )),
    ))
}

pub async fn list_qc_amendments(
    axum::extract::State(state): axum::extract::State<AppState>,
    QcCode(code): QcCode,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<PermissionMap>,
    ApiQuery(query): ApiQuery<AmendmentListQuery>,
) -> ApiResult<axum::Json<Vec<AmendmentDto>>> {
    let user = require_user(user.map(axum::Extension))?;
    let project = project_of(&state.pool, &code, &user).await?;
    crate::permission_gate::ensure(&user, &map, &project.code, crate::permissions::QUALITY_VIEW)?;
    Ok(axum::Json(
        amendment::list(&state.pool, &project, query.inspection_id).await?,
    ))
}
pub async fn create_qc_inspection(
    axum::extract::State(state): axum::extract::State<AppState>,
    QcCode(code): QcCode,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<PermissionMap>,
    ApiJson(request): ApiJson<CreateInspectionRequest>,
) -> ApiResult<(
    axum::http::StatusCode,
    axum::Json<crate::materials::MutationBody<InspectionDto>>,
)> {
    let user = require_user(user.map(axum::Extension))?;
    let project = project_of(&state.pool, &code, &user).await?;
    let data = create_request(&state.pool, &project, &request, &user, &map).await?;
    Ok((
        axum::http::StatusCode::CREATED,
        axum::Json(crate::materials::MutationBody::committed(
            crate::materials::new_operation_id(),
            data,
        )),
    ))
}

pub async fn record_qc_inspection_result(
    axum::extract::State(state): axum::extract::State<AppState>,
    QcCode(code): QcCode,
    QcResultTail(id): QcResultTail,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<PermissionMap>,
    ApiJson(request): ApiJson<RecordInspectionResultRequest>,
) -> ApiResult<(
    axum::http::StatusCode,
    axum::Json<crate::materials::MutationBody<InspectionDto>>,
)> {
    let user = require_user(user.map(axum::Extension))?;
    if request.inspection_id != id {
        // The body and the URL name the same attempt, or the caller has
        // mixed two screens' state — refused before any gate so the message
        // names the mismatch, the way the .NET endpoint does.
        return Err(ApiError::invalid(
            "inspectionId",
            "Inspection id must match the URL.",
        ));
    }
    let project = project_of(&state.pool, &code, &user).await?;
    let data = record_result(&state.pool, &project, &request, &user, &map).await?;
    Ok((
        axum::http::StatusCode::CREATED,
        axum::Json(crate::materials::MutationBody::committed(
            crate::materials::new_operation_id(),
            data,
        )),
    ))
}

pub async fn record_qc_inspection_report(
    axum::extract::State(state): axum::extract::State<AppState>,
    QcCode(code): QcCode,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<PermissionMap>,
    ApiJson(request): ApiJson<RecordInspectionReportRequest>,
) -> ApiResult<(
    axum::http::StatusCode,
    axum::Json<crate::materials::MutationBody<InspectionDto>>,
)> {
    let user = require_user(user.map(axum::Extension))?;
    let project = project_of(&state.pool, &code, &user).await?;
    let data = record_report(&state.pool, &project, &request, &user, &map).await?;
    Ok((
        axum::http::StatusCode::CREATED,
        axum::Json(crate::materials::MutationBody::committed(
            crate::materials::new_operation_id(),
            data,
        )),
    ))
}

pub async fn list_qc_inspection_defects(
    axum::extract::State(state): axum::extract::State<AppState>,
    QcCode(code): QcCode,
    QcRawId(id): QcRawId,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<PermissionMap>,
) -> ApiResult<axum::Json<Vec<DefectDto>>> {
    let user = require_user(user.map(axum::Extension))?;
    let project = project_of(&state.pool, &code, &user).await?;
    list_defects(&state.pool, &project, id, &user, &map)
        .await
        .map(axum::Json)
}

pub async fn add_qc_inspection_defect(
    axum::extract::State(state): axum::extract::State<AppState>,
    QcCode(code): QcCode,
    QcRawId(id): QcRawId,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<PermissionMap>,
    ApiJson(request): ApiJson<AddDefectRequest>,
) -> ApiResult<(
    axum::http::StatusCode,
    axum::Json<crate::materials::MutationBody<DefectDto>>,
)> {
    let user = require_user(user.map(axum::Extension))?;
    if request.inspection_id != id {
        return Err(ApiError::invalid(
            "inspectionId",
            "Inspection id must match the URL.",
        ));
    }
    let project = project_of(&state.pool, &code, &user).await?;
    let data = add_defect(&state.pool, &project, &request, &user, &map).await?;
    Ok((
        axum::http::StatusCode::CREATED,
        axum::Json(crate::materials::MutationBody::committed(
            crate::materials::new_operation_id(),
            data,
        )),
    ))
}

pub async fn create_qc_repair(
    axum::extract::State(state): axum::extract::State<AppState>,
    QcCode(code): QcCode,
    QcRawId(id): QcRawId,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<PermissionMap>,
    ApiJson(request): ApiJson<CreateRepairRequest>,
) -> ApiResult<(
    axum::http::StatusCode,
    axum::Json<crate::materials::MutationBody<RepairDto>>,
)> {
    let user = require_user(user.map(axum::Extension))?;
    if request.inspection_id != id {
        return Err(ApiError::invalid(
            "inspectionId",
            "Inspection id must match the URL.",
        ));
    }
    let project = project_of(&state.pool, &code, &user).await?;
    let data = create_repair(&state.pool, &project, &request, &user, &map).await?;
    Ok((
        axum::http::StatusCode::CREATED,
        axum::Json(crate::materials::MutationBody::committed(
            crate::materials::new_operation_id(),
            data,
        )),
    ))
}

pub async fn set_qc_hold(
    axum::extract::State(state): axum::extract::State<AppState>,
    QcCode(code): QcCode,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<PermissionMap>,
    ApiJson(request): ApiJson<SetHoldRequest>,
) -> ApiResult<(
    axum::http::StatusCode,
    axum::Json<crate::materials::MutationBody<HoldDto>>,
)> {
    let user = require_user(user.map(axum::Extension))?;
    let project = project_of(&state.pool, &code, &user).await?;
    let data = set_hold(&state.pool, &project, &request, &user, &map).await?;
    Ok((
        axum::http::StatusCode::CREATED,
        axum::Json(crate::materials::MutationBody::committed(
            crate::materials::new_operation_id(),
            data,
        )),
    ))
}

pub async fn release_qc_hold(
    axum::extract::State(state): axum::extract::State<AppState>,
    QcCode(code): QcCode,
    QcReleaseTail(id): QcReleaseTail,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<PermissionMap>,
    ApiJson(request): ApiJson<ReleaseHoldRequest>,
) -> ApiResult<(
    axum::http::StatusCode,
    axum::Json<crate::materials::MutationBody<HoldDto>>,
)> {
    let user = require_user(user.map(axum::Extension))?;
    if request.hold_id != id {
        return Err(ApiError::invalid("holdId", "Hold id must match the URL."));
    }
    let project = project_of(&state.pool, &code, &user).await?;
    let data = release_hold(&state.pool, &project, &request, &user, &map).await?;
    Ok((
        axum::http::StatusCode::CREATED,
        axum::Json(crate::materials::MutationBody::committed(
            crate::materials::new_operation_id(),
            data,
        )),
    ))
}

pub async fn list_qc_holds(
    axum::extract::State(state): axum::extract::State<AppState>,
    QcCode(code): QcCode,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<PermissionMap>,
    ApiQuery(query): ApiQuery<HoldListQuery>,
) -> ApiResult<axum::Json<QcPaged<HoldDto>>> {
    let user = require_user(user.map(axum::Extension))?;
    let project = project_of(&state.pool, &code, &user).await?;
    list_holds(&state.pool, &project, &query, &user, &map)
        .await
        .map(axum::Json)
}

/// `GET /qc/orphan-joints` — evidence rows whose joint is not in the catalogue.
pub async fn list_qc_orphan_joints(
    axum::extract::State(state): axum::extract::State<AppState>,
    QcCode(code): QcCode,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<PermissionMap>,
    ApiQuery(query): ApiQuery<OrphanListQuery>,
) -> ApiResult<axum::Json<QcPaged<wms_contract::qc::OrphanJointDto>>> {
    let user = require_user(user.map(axum::Extension))?;
    let project = project_of(&state.pool, &code, &user).await?;
    list_orphan_joints(&state.pool, &project, &query, &user, &map)
        .await
        .map(axum::Json)
}

pub async fn get_joint_qc_summary(
    axum::extract::State(state): axum::extract::State<AppState>,
    QcCode(code): QcCode,
    QcJointTail(drawing_no, joint_no): QcJointTail,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<PermissionMap>,
) -> ApiResult<axum::Json<JointQcSummaryDto>> {
    let user = require_user(user.map(axum::Extension))?;
    let project = project_of(&state.pool, &code, &user).await?;
    joint_summary(&state.pool, &project, &drawing_no, &joint_no, &user, &map)
        .await
        .map(axum::Json)
}

pub async fn check_qc_repair_qualification(
    axum::extract::State(state): axum::extract::State<AppState>,
    QcCode(code): QcCode,
    QcQualificationTail(id): QcQualificationTail,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<PermissionMap>,
    ApiJson(request): ApiJson<CheckQualificationRequest>,
) -> ApiResult<axum::Json<QualificationDto>> {
    let user = require_user(user.map(axum::Extension))?;
    if request.repair_id != id {
        return Err(ApiError::invalid(
            "repairId",
            "Repair id must match the URL.",
        ));
    }
    let project = project_of(&state.pool, &code, &user).await?;
    check_qualification(&state.pool, &project, id, &request, &user, &map)
        .await
        .map(axum::Json)
}

pub async fn prepare_qc_job_approval(
    axum::extract::State(state): axum::extract::State<AppState>,
    QcCode(code): QcCode,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<PermissionMap>,
    ApiJson(request): ApiJson<CreateJobApprovalRequest>,
) -> ApiResult<(
    axum::http::StatusCode,
    axum::Json<crate::materials::MutationBody<JobApprovalDto>>,
)> {
    let user = require_user(user.map(axum::Extension))?;
    let project = project_of(&state.pool, &code, &user).await?;
    let data = prepare_job(&state.pool, &project, &request, &user, &map).await?;
    Ok((
        axum::http::StatusCode::CREATED,
        axum::Json(crate::materials::MutationBody::committed(
            crate::materials::new_operation_id(),
            data,
        )),
    ))
}

/// `GET …/qc/jobs/{tail}` serves both a job read (`{tail}` = the id) and its
/// report (`{tail}` = `{id}:report`) — the two share one segment shape, so
/// one handler dispatches on the tail the way the .NET route table does with
/// two distinct templates.
pub async fn get_qc_job_or_report(
    axum::extract::State(state): axum::extract::State<AppState>,
    ApiPath((code, _tail)): ApiPath<(String, String)>,
    tail: QcJobTail,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<PermissionMap>,
    ApiQuery(query): ApiQuery<ExportQuery>,
) -> ApiResult<axum::response::Response> {
    let user = require_user(user.map(axum::Extension))?;
    let project = project_of(&state.pool, &code, &user).await?;
    if !tail.is_report {
        let job = get_job(&state.pool, &project, tail.id, &user, &map).await?;
        return Ok((axum::http::StatusCode::OK, axum::Json(job)).into_response());
    }
    let export = export_job_report(
        &state.pool,
        &project,
        tail.id,
        query.format.as_deref(),
        &user,
        &map,
    )
    .await?;
    if state.config.enable_writes {
        record_export(&state.pool, &project, &export, &user).await?;
    }
    Ok(file_response(export))
}

pub(super) async fn record_export(
    pool: &PgPool,
    project: &ProjectRef,
    export: &QcFileExport,
    user: &CurrentUser,
) -> ApiResult<()> {
    let mut tx = pool.begin().await?;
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
        user,
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

pub async fn approve_qc_job(
    axum::extract::State(state): axum::extract::State<AppState>,
    QcCode(code): QcCode,
    QcApproveTail(id): QcApproveTail,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<PermissionMap>,
    ApiJson(request): ApiJson<ApproveJobRequest>,
) -> ApiResult<(
    axum::http::StatusCode,
    axum::Json<crate::materials::MutationBody<JobApprovalDto>>,
)> {
    let user = require_user(user.map(axum::Extension))?;
    let project = project_of(&state.pool, &code, &user).await?;
    let data = decide_job(&state.pool, &project, id, &request, &user, &map).await?;
    Ok((
        axum::http::StatusCode::CREATED,
        axum::Json(crate::materials::MutationBody::committed(
            crate::materials::new_operation_id(),
            data,
        )),
    ))
}

#[derive(Debug, serde::Deserialize)]
pub struct ExportQuery {
    #[serde(default)]
    pub format: Option<String>,
    #[serde(rename = "fromDate", default)]
    pub from_date: Option<NaiveDate>,
    #[serde(rename = "toDate", default)]
    pub to_date: Option<NaiveDate>,
    #[serde(rename = "drawingNo", default)]
    pub drawing_no: Option<String>,
    #[serde(rename = "jointNo", default)]
    pub joint_no: Option<String>,
    #[serde(default)]
    pub method: Option<String>,
    #[serde(default)]
    pub result: Option<String>,
}

#[derive(Debug, serde::Deserialize)]
pub struct TemplateQuery {
    #[serde(default)]
    pub template: bool,
}

pub async fn export_qc_inspections(
    axum::extract::State(state): axum::extract::State<AppState>,
    QcCode(code): QcCode,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<PermissionMap>,
    ApiQuery(query): ApiQuery<TemplateQuery>,
) -> ApiResult<axum::response::Response> {
    let user = require_user(user.map(axum::Extension))?;
    let project = project_of(&state.pool, &code, &user).await?;
    let export = export_register(&state.pool, &project, query.template, &user, &map).await?;
    if !query.template && state.config.enable_writes {
        record_export(&state.pool, &project, &export, &user).await?;
    }
    Ok(file_response(export))
}

pub async fn export_qc_report(
    axum::extract::State(state): axum::extract::State<AppState>,
    QcCode(code): QcCode,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<PermissionMap>,
    ApiQuery(query): ApiQuery<ExportQuery>,
) -> ApiResult<axum::response::Response> {
    let user = require_user(user.map(axum::Extension))?;
    let project = project_of(&state.pool, &code, &user).await?;
    let export = export_report(
        &state.pool,
        &project,
        QcReportQuery {
            format: query.format.as_deref(),
            from: query.from_date,
            to: query.to_date,
            drawing_no: query.drawing_no.as_deref(),
            joint_no: query.joint_no.as_deref(),
            method: query.method.as_deref(),
            result: query.result.as_deref(),
        },
        &user,
        &map,
    )
    .await?;
    if state.config.enable_writes {
        record_export(&state.pool, &project, &export, &user).await?;
    }
    Ok(file_response(export))
}

pub(super) fn file_response(export: QcFileExport) -> axum::response::Response {
    use axum::http::header::{CONTENT_DISPOSITION, CONTENT_TYPE};
    // The name embeds the project code, so it goes through the shared escaper
    // instead of a raw format!: a quote or CR/LF in a code otherwise injects a
    // header parameter or fails HeaderValue and 500s every export.
    let disposition = crate::register_export::content_disposition(&export.file_name);
    (
        axum::http::StatusCode::OK,
        [
            (CONTENT_TYPE, export.content_type),
            (CONTENT_DISPOSITION, disposition.as_str()),
        ],
        export.content,
    )
        .into_response()
}

use axum::response::IntoResponse;
