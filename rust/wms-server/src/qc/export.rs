use super::*;

// ================================================================= services

/// Page 1 is the first page; size 0 means "no limit" and is for export only.
/// The same normalisation every list in the server applies.
pub(super) fn page_window(page: Option<i32>, size: Option<i32>) -> (i32, i32) {
    let page = page.unwrap_or(1).max(1);
    let size = size.unwrap_or(200);
    let size = if size < 0 { 200 } else { size.min(1000) };
    (page, size)
}

/// The filters of `GET /qc/inspections` (and the range the report reuses).
#[derive(Debug, serde::Deserialize)]
pub struct QcListQuery {
    #[serde(rename = "drawingNo", default)]
    pub drawing_no: Option<String>,
    #[serde(rename = "jointNo", default)]
    pub joint_no: Option<String>,
    #[serde(default)]
    pub method: Option<String>,
    #[serde(default)]
    pub result: Option<String>,
    #[serde(default)]
    pub page: Option<i32>,
    #[serde(rename = "pageSize", default)]
    pub page_size: Option<i32>,
}

impl QcListQuery {
    pub(super) fn window(&self) -> (i32, i32) {
        page_window(self.page, self.page_size)
    }

    pub(super) fn offset(&self) -> i64 {
        let (page, size) = self.window();
        ((page - 1) as i64) * (size as i64)
    }
}

/// The filters of `GET /qc/holds` — a spool code, unlike the inspections
/// list, and no method/result (a hold has neither).
#[derive(Debug, serde::Deserialize)]
pub struct HoldListQuery {
    #[serde(rename = "drawingNo", default)]
    pub drawing_no: Option<String>,
    #[serde(rename = "jointNo", default)]
    pub joint_no: Option<String>,
    #[serde(rename = "spoolCode", default)]
    pub spool_code: Option<String>,
    #[serde(default)]
    pub page: Option<i32>,
    #[serde(rename = "pageSize", default)]
    pub page_size: Option<i32>,
}

impl HoldListQuery {
    pub(super) fn offset(&self) -> i64 {
        let (page, size) = page_window(self.page, self.page_size);
        ((page - 1) as i64) * (size as i64)
    }
}

/// Decide a prepared QC job (`quality.approve`, 201 on commit). The ONLY
/// transition any QC row has: `Prepared → Approved`, in one transaction that
/// locks the job, locks the weld-map targets, re-reads the live evidence,
/// lets `JobApprovalRules` judge it, and freezes what it judged into the
/// snapshot. The database guard (0019) re-checks the actor, the note, the
/// rule version and the non-empty snapshot; maker-checker is enforced both
/// here and by the constraint.
/// One joint's live evidence grouped for a job decision: joint key, spool,
/// summary flags and one `(method, complete, pending)` line per evidence row.
pub(super) type QcDecisionRow = (
    (String, String),
    Option<String>,
    bool,
    bool,
    i32,
    Vec<(String, bool, bool)>,
);

// ---------------------------------------------------- file-shaped operations

pub(super) fn file_format_error(format: Option<&str>) -> ApiResult<wms_file::DocumentFormat> {
    crate::reports::parse_format(format)
}

/// Append the Inspections (+ optional Defects) sheets of one workbook
/// atomically (`quality.edit`). All-or-nothing: every row is validated —
/// against the file, the weld map, the once-guards and the 0020 report
/// uniqueness — before the first INSERT, and the whole file is one
/// transaction, so `rowErrors` can name spreadsheet rows without any partial
/// write ever existing.
///
/// <para>STATUS: the HTTP multipart part and the XLSX decode both sit with
/// the router work that wires this module; today the function refuses before
/// touching the store (see the module header). The signature already matches
/// the contract: bytes + file name in, an all-or-nothing report out.</para>
pub async fn import_inspections(
    pool: &PgPool,
    project: &ProjectRef,
    source: &ImportSource<'_>,
    user: &CurrentUser,
    map: &PermissionMap,
) -> ApiResult<ImportReport> {
    gate_edit(user, map, project)?;
    let bytes = source.content.to_vec();
    let (grid, defects, source_sha256) = tokio::task::spawn_blocking(move || -> ApiResult<_> {
        use sha2::Digest;
        let grid =
            wms_file::read_sheet_or_default(&bytes, wms_core::imports::qc_import::SHEET, true)
                .map_err(|error| ApiError::invalid("file", error.to_string()))?
                .unwrap_or_else(|| wms_file::Grid {
                    sheet_name: wms_core::imports::qc_import::SHEET.to_string(),
                    rows: Vec::new(),
                });
        let defects = wms_file::read_sheet_or_default(
            &bytes,
            wms_core::imports::qc_import::DEFECT_SHEET,
            false,
        )
        .map_err(|error| ApiError::invalid("file", error.to_string()))?;
        let source_sha256 = hex::encode(sha2::Sha256::digest(&bytes));
        Ok((grid, defects, source_sha256))
    })
    .await
    .map_err(|error| ApiError::new_internal(format!("workbook decode failed: {error}")))??;
    crate::qc_import_service::import_workbook(
        pool,
        project,
        source.file_name,
        &source_sha256,
        &grid,
        defects.as_ref(),
        user,
    )
    .await
}

/// Export the register in import shape, or the bare template
/// (`quality.view`). Read-only — an export must never create evidence.
pub async fn export_register(
    pool: &PgPool,
    project: &ProjectRef,
    template: bool,
    user: &CurrentUser,
    map: &PermissionMap,
) -> ApiResult<QcFileExport> {
    gate_view(user, map, project)?;
    let columns = wms_core::imports::qc_import::COLUMNS;
    let mut rows = vec![wms_core::imports::GridRow {
        source_row: 1,
        cells: columns
            .iter()
            .map(|(_, header)| Some((*header).to_string()))
            .collect(),
    }];
    if template {
        rows.push(wms_core::imports::GridRow {
            source_row: 2,
            cells: vec![
                Some("WM-EXAMPLE".into()),
                Some("J-1".into()),
                Some("RT".into()),
                Some("2026-11-20".into()),
                Some("REQ-1".into()),
                Some("Inspector".into()),
                Some("100".into()),
                Some("2026-11-21".into()),
                Some("RT-EXAMPLE".into()),
                Some("AWS D1.1".into()),
                Some("6.9".into()),
                Some("Reject".into()),
                Some("Inspector".into()),
                Some("Rejected sample only".into()),
                Some("Reject detail".into()),
            ],
        });
    } else {
        let found = crate::db::query(
            "SELECT i.weld_map_drawing_no::text AS drawing_no, i.joint_no::text AS joint_no,
                    i.method, i.request_date::text AS request_date, i.request_no,
                    COALESCE(r.inspector, i.inspector) AS inspector,
                    COALESCE(r.amended_coverage, i.coverage_percent)::text AS coverage_percent,
                    r.inspection_date::text AS inspection_date, r.report_no,
                    r.acceptance_standard, r.acceptance_clause,
                    COALESCE(r.result, 'Pending') AS result,
                    r.inspector AS result_inspector, i.notes, r.notes AS result_notes
             FROM qc_inspection i
             LEFT JOIN qc_inspection_effective_result r ON r.id = i.result_inspection_id
             WHERE i.project_id = $1
             ORDER BY COALESCE(r.inspection_date, i.request_date), i.id",
        )
        .bind(project.id)
        .fetch_all(pool)
        .await?;
        for (index, row) in found.iter().enumerate() {
            let read = |name: &str| -> Option<String> {
                row.get::<Option<String>, _>(name)
                    .filter(|text| !text.is_empty())
            };
            rows.push(wms_core::imports::GridRow {
                source_row: index + 2,
                cells: [
                    "drawing_no",
                    "joint_no",
                    "method",
                    "request_date",
                    "request_no",
                    "inspector",
                    "coverage_percent",
                    "inspection_date",
                    "report_no",
                    "acceptance_standard",
                    "acceptance_clause",
                    "result",
                    "result_inspector",
                    "notes",
                    "result_notes",
                ]
                .iter()
                .map(|field| read(field))
                .collect(),
            });
        }
    }
    let data_rows = rows.len().saturating_sub(1) as i32;
    let grid = wms_core::imports::Grid {
        sheet_name: wms_core::imports::qc_import::SHEET.to_string(),
        rows,
    };
    let content = tokio::task::spawn_blocking(move || -> ApiResult<Vec<u8>> {
        if template {
            let inspections_style = wms_file::GridStyle {
                typed: [
                    (3, wms_file::CellKind::Date),
                    (6, wms_file::CellKind::Decimal),
                    (7, wms_file::CellKind::Date),
                ]
                .into_iter()
                .collect(),
                freeze_header: true,
                autofit: Some((12.0, 50.0)),
            };
            let defect_columns = wms_core::imports::qc_import::DEFECT_COLUMNS;
            let defect_grid = wms_core::imports::Grid {
                sheet_name: wms_core::imports::qc_import::DEFECT_SHEET.to_string(),
                rows: vec![
                    wms_core::imports::GridRow {
                        source_row: 1,
                        cells: defect_columns
                            .iter()
                            .map(|(_, header)| Some((*header).to_string()))
                            .collect(),
                    },
                    wms_core::imports::GridRow {
                        source_row: 2,
                        cells: vec![
                            Some("WM-EXAMPLE".into()),
                            Some("J-1".into()),
                            Some("RT-EXAMPLE".into()),
                            Some("Crack".into()),
                            Some("Root".into()),
                            Some("1".into()),
                            Some("12.5".into()),
                            Some("mm".into()),
                            Some("Example only".into()),
                        ],
                    },
                ],
            };
            let defect_style = wms_file::GridStyle {
                typed: [
                    (5, wms_file::CellKind::Integer),
                    (6, wms_file::CellKind::Decimal),
                ]
                .into_iter()
                .collect(),
                freeze_header: false,
                autofit: Some((12.0, 50.0)),
            };
            wms_file::write_grids_styled(&[
                (&grid.sheet_name, &grid, &inspections_style),
                (&defect_grid.sheet_name, &defect_grid, &defect_style),
            ])
            .map_err(|error| ApiError::new_internal(error.to_string()))
        } else {
            wms_file::write_grid(&grid.sheet_name, &grid)
                .map_err(|error| ApiError::new_internal(error.to_string()))
        }
    })
    .await
    .map_err(|error| ApiError::new_internal(format!("report rendering failed: {error}")))??;
    let file_name = if template {
        "qc-inspections-template.xlsx".to_string()
    } else {
        format!("qc-inspections-{}.xlsx", project.code)
    };
    let mut export = QcFileExport::register(content, file_name);
    export.row_count = data_rows;
    export.revision = chrono::Utc::now().format("%Y%m%d%H%M").to_string();
    export.discipline = "QC".to_string();
    export.template = Some(if template { "true" } else { "xlsx" }.to_string());
    Ok(export)
}

/// The filters of the QC register report, grouped so the handler signature
/// stays readable as the report grows.
pub struct QcReportQuery<'a> {
    pub format: Option<&'a str>,
    pub from: Option<NaiveDate>,
    pub to: Option<NaiveDate>,
    pub drawing_no: Option<&'a str>,
    pub joint_no: Option<&'a str>,
    pub method: Option<&'a str>,
    pub result: Option<&'a str>,
}

/// The separate Vietnamese QC register report as xlsx/pdf/docx
/// (`quality.view`), every filtered row, logged to `export_log` when the
/// capability is enabled. The format argument is validated exactly like .NET
/// before anything else, so a caller on the wrong format learns that first.
pub async fn export_report(
    pool: &PgPool,
    project: &ProjectRef,
    query: QcReportQuery<'_>,
    user: &CurrentUser,
    map: &PermissionMap,
) -> ApiResult<QcFileExport> {
    let QcReportQuery {
        format,
        from,
        to,
        drawing_no,
        joint_no,
        method,
        result,
    } = query;
    gate_view(user, map, project)?;
    let format = file_format_error(format)?;
    if let (Some(from), Some(to)) = (from, to)
        && from > to
    {
        return Err(ApiError::invalid(
            "toDate",
            "toDate cannot precede fromDate.",
        ));
    }
    let method = clean(method);
    if let Some(method) = &method
        && method_of_db(method).is_none()
    {
        return Err(ApiError::invalid(
            "method",
            "Method must be FitUp, VT, RT, UT, MT, PT, PMI, PWHT, PAUT or MTAG.",
        ));
    }
    let result = clean(result);
    if let Some(result) = &result
        && result_of_db(result).is_none()
    {
        return Err(ApiError::invalid(
            "result",
            "Result must be Pending, Accept, Reject, Repair or Rework.",
        ));
    }
    let mut connection = pool.acquire().await?;
    let evidence = evidence_rows(
        &mut connection,
        project.id,
        EvidenceQuery {
            from,
            to,
            drawing_no,
            joint_no,
            method: method.as_deref(),
            result: result.as_deref(),
        },
    )
    .await?;
    let rows = evidence
        .into_iter()
        .map(|(row, summary, decision)| {
            crate::reports::QcRow::from_live(
                row,
                summary.complete,
                summary.has_unresolved_reject_or_repair,
                summary.open_hold_count,
                decision,
            )
        })
        .collect();
    let report = crate::reports::QcReport {
        project_code: project.code.clone(),
        project_name: project.name.clone(),
        client: clean(Some(&project.client)),
        generated_at_utc: Utc::now(),
        from_date: from,
        to_date: to,
        drawing_filter: clean(drawing_no),
        joint_filter: clean(joint_no),
        method_filter: method,
        result_filter: result,
        rule_version: QualificationRangeRules::RULE_VERSION.to_string(),
        rows,
    };
    let stem = report.file_stem();
    let model = crate::reports::qc_model(report);
    crate::reports::render_blocking(format, stem, model).await
}

/// Render an APPROVED job from its immutable snapshot, never from live
/// evidence (`quality.view`) — the whole point of the snapshot is that the
/// report cannot drift from what was signed.
pub async fn export_job_report(
    pool: &PgPool,
    project: &ProjectRef,
    id: i64,
    format: Option<&str>,
    user: &CurrentUser,
    map: &PermissionMap,
) -> ApiResult<QcFileExport> {
    gate_view(user, map, project)?;
    let format = file_format_error(format)?;
    let mut conn = pool.acquire().await?;
    let job = read_job(&mut conn, project.id, id).await?;
    if job.status != "Approved" {
        return Err(ApiError::rejected_by_rule(
            "Only an approved QC job has a report snapshot.",
        ));
    }
    let joints = snapshot_of_job(&job);
    if joints.iter().all(|joint| joint.evidence.is_empty()) {
        return Err(ApiError::rejected_by_rule(
            "The approved QC job has no evidence snapshot.",
        ));
    }
    let mut rows = Vec::new();
    for joint in &joints {
        for evidence in &joint.evidence {
            rows.push(crate::reports::QcRow::from_snapshot(
                joint.weld_map_drawing_no.clone(),
                joint.joint_no.clone(),
                joint.complete,
                joint.has_unresolved_reject_or_repair,
                joint.open_hold_count,
                evidence.clone(),
            ));
        }
    }
    let generated_at = job.approved_at.unwrap_or_else(Utc::now);
    let report = crate::reports::QcReport {
        project_code: project.code.clone(),
        project_name: project.name.clone(),
        client: None,
        generated_at_utc: generated_at,
        from_date: None,
        to_date: None,
        drawing_filter: None,
        joint_filter: None,
        method_filter: None,
        result_filter: None,
        rule_version: job
            .rule_version
            .clone()
            .unwrap_or_else(|| QualificationRangeRules::RULE_VERSION.to_string()),
        rows,
    };
    let stem = report.file_stem();
    let model = crate::reports::qc_model(report);
    let mut export = crate::reports::render_blocking(format, stem, model).await?;
    // QcControlService logs the job number as the export template while the
    // discipline stays the report family ("QC"). Swapping them breaks audit
    // parity even though the downloaded bytes are identical.
    export.template = Some(format!("QCJOB-{}", job.job_no));
    export.discipline = "QC".to_string();
    Ok(export)
}
