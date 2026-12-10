use super::*;

#[derive(Debug, serde::Deserialize)]
pub(super) struct WeldSummaryReportQuery {
    #[serde(default)]
    format: Option<String>,
    #[serde(rename = "drawingNo", default)]
    drawing_no: Option<String>,
    #[serde(default)]
    holder: Option<String>,
}

/// The Vietnamese Weld Summary document in all three formats. Every matching
/// joint is included — a signed record never stops at the first page.
pub(super) async fn export_weld_summary(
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
    let rendered = crate::reports::render_data_blocking(
        format,
        format!("wms-weld-summary-{}", project.code),
        data,
    )
    .await?;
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
pub(super) async fn get_weld_summary(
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
pub(super) async fn export_data_control(
    State(state): State<AppState>,
    ApiPath(code): ApiPath<String>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<crate::permission_gate::PermissionMap>,
    ApiQuery(query): ApiQuery<crate::data_control::DataControlQuery>,
) -> ApiResult<axum::response::Response> {
    use axum::http::header::{CONTENT_DISPOSITION, CONTENT_TYPE};
    use axum::response::IntoResponse;

    let user = require_user(user.map(axum::Extension))?;
    let project = crate::materials::find_project_by_code(&state.pool, &code, user.org_id).await?;
    crate::permission_gate::ensure(&user, &map, &project.code, crate::permissions::QUALITY_VIEW)?;
    let columns = wms_contract::columns::DATA_CONTROL_COLUMNS;
    let mut grid_rows: Vec<wms_core::imports::GridRow> = Vec::new();
    grid_rows.push(wms_core::imports::GridRow {
        source_row: 1,
        cells: columns
            .iter()
            .map(|column| Some(column.header.to_string()))
            .collect(),
    });
    let row_count: usize;
    if query.template.unwrap_or(false) {
        // The example joint is deliberately absent from the weld map: uploading
        // the pristine template must be refused, as with the QC register.
        let mut cells = vec![String::new(); columns.len()];
        if let Some(index) = columns.iter().position(|column| column.key == "drawingNo") {
            cells[index] = "WM-EXAMPLE".into();
        }
        if let Some(index) = columns.iter().position(|column| column.key == "jointNo") {
            cells[index] = "J-1".into();
        }
        grid_rows.push(wms_core::imports::GridRow {
            source_row: 2,
            cells: cells.into_iter().map(Some).collect(),
        });
        row_count = 1;
    } else {
        let rows = crate::data_control::report_rows(&state.pool, &project, &query).await?;
        row_count = rows.len();
        for (index, row) in rows.iter().enumerate() {
            grid_rows.push(wms_core::imports::GridRow {
                source_row: index + 2,
                cells: columns
                    .iter()
                    .map(|column| Some(row.values.get(column.key).cloned().unwrap_or_default()))
                    .collect(),
            });
        }
    }
    let grid = wms_core::imports::Grid {
        sheet_name: "Data Control".into(),
        rows: grid_rows,
    };
    let style = wms_file::GridStyle {
        freeze_header: true,
        autofit: Some((8.0, 55.0)),
        ..wms_file::GridStyle::default()
    };
    // Building a 104-column workbook is CPU-bound: keep it off the async
    // worker so one large export cannot stall every other request.
    let bytes = tokio::task::spawn_blocking(move || {
        wms_file::write_grid_styled("Data Control", &grid, &style)
    })
    .await
    .map_err(|error| ApiError::new_internal(format!("report rendering failed: {error}")))?
    .map_err(|error| ApiError::invalid("export", error.to_string()))?;
    let rev = chrono::Utc::now().format("%Y%m%d%H%M").to_string();
    let file_name = format!("WMS-DataControl-{}-{}.xlsx", project.code, rev);
    if state.config.enable_writes {
        let mut connection = state.pool.acquire().await?;
        crate::export_log::record(
            &mut connection,
            crate::export_log::ExportRecord {
                project_id: project.id,
                revision: &rev,
                discipline: "DataControl",
                file_name: &file_name,
                row_count: row_count as i32,
                template: Some(if query.template.unwrap_or(false) {
                    "true"
                } else {
                    "xlsx"
                }),
            },
            &user,
        )
        .await?;
    }
    let disposition = crate::register_export::content_disposition(&file_name);
    Ok((
        axum::http::StatusCode::OK,
        [
            (
                CONTENT_TYPE,
                "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
            ),
            (CONTENT_DISPOSITION, disposition.as_str()),
        ],
        bytes,
    )
        .into_response())
}
pub(super) async fn get_data_control(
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
pub(super) async fn get_qc_grid(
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

/// Offload XLSX parsing (`calamine` + ZIP inflate) off Tokio async workers.
pub(super) async fn read_sheet_blocking(content: Vec<u8>) -> ApiResult<wms_file::Grid> {
    tokio::task::spawn_blocking(move || {
        wms_file::read_sheet(&content, None)
            .map_err(|error| ApiError::invalid("file", error.to_string()))
    })
    .await
    .map_err(|error| ApiError::new_internal(format!("workbook decode failed: {error}")))?
}

/// Save the changed cells of one Data Control row. The field-ownership and
/// append-only refusals live in `data_control::update`.
pub(super) async fn import_data_control_file(
    State(state): State<AppState>,
    ApiPath(code): ApiPath<String>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<crate::permission_gate::PermissionMap>,
    ApiQuery(query): ApiQuery<crate::data_control::DataControlQuery>,
    upload: ApiUpload,
) -> ApiResult<Json<serde_json::Value>> {
    use sha2::Digest;

    let user = require_user(user.map(axum::Extension))?;
    upload.require_nonempty("Attach the Data Control workbook.", None)?;
    let project = crate::materials::find_project_by_code(&state.pool, &code, user.org_id).await?;
    let bytes = upload.content;
    let (grid, sha256) = tokio::task::spawn_blocking(move || -> ApiResult<_> {
        let grid = wms_file::read_sheet(&bytes, None)
            .map_err(|error| ApiError::invalid("file", error.to_string()))?;
        let sha256 = hex::encode(sha2::Sha256::digest(&bytes));
        Ok((grid, sha256))
    })
    .await
    .map_err(|error| ApiError::new_internal(format!("workbook decode failed: {error}")))??;
    let report = crate::data_control_import::import_workbook(
        &state.pool,
        &project,
        &upload.file_name,
        &sha256,
        &grid,
        query.dry_run.unwrap_or(false),
        &user,
        &map,
    )
    .await?;
    Ok(Json(serde_json::json!({
        "rowCount": report.row_count,
        "created": report.created,
        "updated": report.updated,
        "warnings": report.warnings,
    })))
}
pub(super) async fn update_data_control_batch(
    State(state): State<AppState>,
    ApiPath(code): ApiPath<String>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<crate::permission_gate::PermissionMap>,
    ApiJson(batch): ApiJson<wms_contract::data_control::DataControlBatchPatch>,
) -> ApiResult<Json<Vec<wms_contract::data_control::DataControlRowDto>>> {
    let user = require_user(user.map(axum::Extension))?;
    let project = crate::materials::find_project_by_code(&state.pool, &code, user.org_id).await?;
    let rows =
        crate::data_control::update_batch(&state.pool, &project, &user, &map, &batch.rows).await?;
    Ok(Json(rows))
}
pub(super) async fn update_data_control(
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
