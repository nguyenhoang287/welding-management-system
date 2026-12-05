//! Request NDT: one document per batch, sent to the NDT vendor as the SAME
//! workbook the QC import accepts.
//!
//! <para>The request is a header plus `qc_inspection` rows created Pending —
//! no copy of the result on the header. The vendor fills Result/ReportNo into
//! the exported workbook and QC imports it through `qc/inspections:import`.
//! `:apply` is the only place that turns that evidence into a pipeline verdict,
//! using the same `production::insert_event` the rest of the ledger uses.</para>

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde::Deserialize;
use wms_contract::qc::{
    ApplyNdtRequestResult, CreateNdtRequestRequest, CreateNdtRequestResult, InspectionMethod,
    NdtRequestDto, NdtRequestLineDto,
};
use wms_contract::{JointStage, SubmitStageSkip};

use crate::db::{PgConnection, PgPool, Row};
use crate::error::{ApiError, ApiResult};
use crate::materials::ProjectRef;

#[derive(Debug, Deserialize)]
pub struct RequestQuery {
    #[serde(default)]
    pub format: Option<String>,
}

/// The method+coverage list a joint's weld map asks for, read from the numeric
/// projection that every other reader uses. The legacy LAM column closes on a
/// UT examination, so it contributes the UT coverage — the same rule as
/// `wms_core::quality::inspection_method`. An ambiguous cell is skipped instead
/// of being guessed.
async fn required(
    tx: &mut PgConnection,
    project_id: i64,
    drawing: &str,
    joint: &str,
) -> ApiResult<Vec<(InspectionMethod, Option<Decimal>)>> {
    let requirements = crate::qc_requirements::load(&mut *tx, project_id, drawing, joint).await?;
    let coverage = |method: &str| -> Option<Decimal> {
        requirements
            .iter()
            .filter(|requirement| requirement.method == method && !requirement.needs_review)
            .filter_map(|requirement| requirement.percent)
            .find(|percent| *percent > Decimal::ZERO)
    };
    let mut out = Vec::new();
    // The customer workbook asks for UT at the LAM rate when it carries both.
    let ut = coverage("LAM").or_else(|| coverage("UT"));
    for (method, percent) in [
        (InspectionMethod::UT, ut),
        (InspectionMethod::MT, coverage("MT")),
        (InspectionMethod::RT, coverage("RT")),
        (InspectionMethod::PT, coverage("PT")),
        (InspectionMethod::PAUT, coverage("PAUT")),
    ] {
        if percent.is_some() {
            out.push((method, percent));
        }
    }
    Ok(out)
}

async fn at_ndt(tx: &mut PgConnection, project_id: i64, d: &str, j: &str) -> ApiResult<bool> {
    let states = crate::production::load_state(tx, project_id, d, j).await?;
    let events: Vec<(i64, JointStage, wms_contract::JointStageStatus)> = states
        .into_iter()
        .filter_map(|state| {
            state
                .last_event_id
                .map(|id| (id, state.stage, state.status))
        })
        .collect();
    let flow = wms_core::derive_flow(&events);
    Ok(flow.current_stage == Some(JointStage::NDT))
}

fn map_lines(rows: Vec<crate::db::PgRow>) -> Vec<NdtRequestLineDto> {
    rows.into_iter()
        .map(|row| NdtRequestLineDto {
            weld_map_drawing_no: row.get("drawing_no"),
            joint_no: row.get("joint_no"),
            method: row.get("method"),
            coverage_percent: row.get("coverage_percent"),
            request_id: row.get("request_id"),
            result: row.get("result"),
            report_no: row.get("report_no"),
        })
        .collect()
}

const LINES_SQL: &str =
    "SELECT i.weld_map_drawing_no::text AS drawing_no, i.joint_no::text AS joint_no,
        i.method, i.coverage_percent, i.request_id,
        COALESCE(r.result, 'Pending') AS result, r.report_no
 FROM qc_inspection i
 LEFT JOIN qc_inspection_result r ON r.id = i.result_inspection_id
 WHERE i.ndt_request_id = $1 ORDER BY i.id";

async fn load_request(pool: &PgPool, project_id: i64, id: i64) -> ApiResult<Option<NdtRequestDto>> {
    let header = crate::db::query(
        "SELECT id, request_no, request_date, issued_to, notes, created_at
         FROM qc_ndt_request WHERE id = $1 AND project_id = $2",
    )
    .bind(id)
    .bind(project_id)
    .fetch_optional(pool)
    .await?;
    let Some(header) = header else {
        return Ok(None);
    };
    let rows = crate::db::query(LINES_SQL).bind(id).fetch_all(pool).await?;
    Ok(Some(NdtRequestDto {
        id: header.get("id"),
        request_no: header.get("request_no"),
        request_date: header.get("request_date"),
        issued_to: header.get("issued_to"),
        notes: header.get("notes"),
        created_at: header.get::<DateTime<Utc>, _>("created_at"),
        lines: map_lines(rows),
    }))
}

async fn load_request_tx(
    tx: &mut PgConnection,
    project_id: i64,
    id: i64,
) -> ApiResult<NdtRequestDto> {
    let header = crate::db::query(
        "SELECT id, request_no, request_date, issued_to, notes, created_at
         FROM qc_ndt_request WHERE id = $1 AND project_id = $2",
    )
    .bind(id)
    .bind(project_id)
    .fetch_one(&mut *tx)
    .await?;
    let rows = crate::db::query(LINES_SQL)
        .bind(id)
        .fetch_all(&mut *tx)
        .await?;
    Ok(NdtRequestDto {
        id: header.get("id"),
        request_no: header.get("request_no"),
        request_date: header.get("request_date"),
        issued_to: header.get("issued_to"),
        notes: header.get("notes"),
        created_at: header.get::<DateTime<Utc>, _>("created_at"),
        lines: map_lines(rows),
    })
}

/// All requests in the project, newest first. The board uses this to reopen a
/// Request and export or apply it after the vendor returns the workbook.
pub async fn list(pool: &PgPool, project_id: i64) -> ApiResult<Vec<NdtRequestDto>> {
    let rows =
        crate::db::query("SELECT id FROM qc_ndt_request WHERE project_id = $1 ORDER BY id DESC")
            .bind(project_id)
            .fetch_all(pool)
            .await?;
    let mut out = Vec::new();
    for row in rows {
        if let Some(dto) = load_request(pool, project_id, row.get("id")).await? {
            out.push(dto);
        }
    }
    Ok(out)
}

/// Create a Request from joints that are actually waiting for NDT. A joint
/// that has not reached NDT is reported in `skipped`, never silently dropped.
pub async fn create(
    pool: &PgPool,
    project: &ProjectRef,
    request: &CreateNdtRequestRequest,
    user: &crate::auth::CurrentUser,
) -> ApiResult<CreateNdtRequestResult> {
    if request.joints.is_empty() {
        return Err(ApiError::invalid("joints", "Select at least one joint."));
    }
    if request.joints.len() > 500 {
        return Err(ApiError::invalid(
            "joints",
            "A Request may carry at most 500 joints.",
        ));
    }
    let request_date = request
        .request_date
        .unwrap_or_else(|| chrono::Utc::now().date_naive());

    let mut tx = pool.begin().await?;
    let request_no = match request.request_no.as_deref().map(str::trim) {
        Some(value) if !value.is_empty() => value.to_string(),
        _ => {
            let seq: i64 = crate::db::query_scalar(
                "SELECT count(*) + 1 FROM qc_ndt_request
                 WHERE project_id = $1 AND request_date = $2",
            )
            .bind(project.id)
            .bind(request_date)
            .fetch_one(&mut *tx)
            .await?;
            format!(
                "NDT-{}-{}-{:03}",
                project.code,
                request_date.format("%Y%m%d"),
                seq
            )
        }
    };
    let taken: i64 = crate::db::query_scalar(
        "SELECT count(*) FROM qc_ndt_request WHERE project_id = $1 AND request_no = $2",
    )
    .bind(project.id)
    .bind(&request_no)
    .fetch_one(&mut *tx)
    .await?;
    if taken > 0 {
        drop(tx);
        return Err(ApiError::invalid(
            "requestNo",
            "This request number is already used in this project.",
        ));
    }

    let header_id: i64 = crate::db::query(
        "INSERT INTO qc_ndt_request(project_id, request_no, request_date, issued_to, notes, created_by,
                                   issued_to_user_id)
         VALUES ($1,$2,$3,$4,$5,$6,$6) RETURNING id",
    )
    .bind(project.id)
    .bind(&request_no)
    .bind(request_date)
    .bind(request.issued_to.as_deref().map(str::trim).filter(|v| !v.is_empty()))
    .bind(request.notes.as_deref().map(str::trim).filter(|v| !v.is_empty()))
    .bind(user.id)
    .fetch_one(&mut *tx)
    .await?
    .get("id");

    let mut skipped: Vec<SubmitStageSkip> = Vec::new();
    for key in &request.joints {
        let drawing = key.weld_map_drawing_no.trim();
        let joint = key.joint_no.trim();
        let skip = |reason: String| SubmitStageSkip {
            weld_map_drawing_no: drawing.to_string(),
            joint_no: joint.to_string(),
            reason,
        };
        if wms_core::validate_identity(drawing, joint).is_err() {
            skipped.push(skip("The joint identity is not valid.".into()));
            continue;
        }
        if !at_ndt(&mut tx, project.id, drawing, joint).await? {
            skipped.push(skip("The joint is not waiting for NDT.".into()));
            continue;
        }
        let methods = required(&mut tx, project.id, drawing, joint).await?;
        if methods.is_empty() {
            skipped.push(skip(
                "The weld map names no NDT method for this joint.".into(),
            ));
            continue;
        }
        for (method, percent) in methods {
            let request_id = format!("NDTR-{}", uuid::Uuid::new_v4());
            crate::db::query(
                "INSERT INTO qc_inspection
                    (request_id, project_id, weld_map_drawing_no, joint_no, method,
                     request_date, request_no, coverage_percent, ndt_request_id,
                     attempt_no, created_by)
                 VALUES ($1,$2,$3::citext,$4::citext,$5,$6,$7,$8,$9,
                         COALESCE((SELECT max(attempt_no) FROM qc_inspection
                                   WHERE project_id = $2
                                     AND weld_map_drawing_no = $3::citext
                                     AND joint_no = $4::citext
                                     AND method = $5), 0) + 1,
                         $10)",
            )
            .bind(request_id)
            .bind(project.id)
            .bind(drawing)
            .bind(joint)
            .bind(method.label())
            .bind(request_date)
            .bind(&request_no)
            .bind(percent)
            .bind(header_id)
            .bind(user.id)
            .execute(&mut *tx)
            .await?;
        }
    }

    let after = serde_json::json!({
        "id": header_id,
        "project_id": project.id,
        "request_no": request_no,
        "request_date": request_date,
        "created_by": user.id,
    });
    let documents = crate::audit::describe(
        "qc_ndt_request",
        "create",
        None,
        Some(&after),
        Some(project.org_id),
    )?;
    crate::audit::record(
        &mut tx,
        crate::audit::AuditRecord {
            org_id: documents.org_id,
            project_id: documents.project_id,
            operation_id: None,
            entity: "qc_ndt_request",
            entity_id: documents.entity_id.as_deref(),
            action: "create",
            before: None,
            after: None,
            diff: documents.diff,
            actor_id: Some(user.id),
        },
    )
    .await?;

    let dto = load_request_tx(&mut tx, project.id, header_id).await?;
    tx.commit().await?;
    Ok(CreateNdtRequestResult {
        request: dto,
        skipped,
    })
}

/// Export the Request as the QC import workbook: the header row is exactly the
/// import header, and the result cells are blank for the vendor to fill.
pub async fn export(pool: &PgPool, project: &ProjectRef, id: i64) -> ApiResult<Option<Vec<u8>>> {
    let dto = load_request(pool, project.id, id).await?;
    let Some(dto) = dto else {
        return Ok(None);
    };
    let columns = wms_core::imports::qc_import::COLUMNS;
    let mut rows = vec![wms_core::imports::GridRow {
        source_row: 1,
        cells: columns
            .iter()
            .map(|(_, header)| Some((*header).to_string()))
            .collect(),
    }];
    for (index, line) in dto.lines.iter().enumerate() {
        let cells = columns
            .iter()
            .map(|(field, _)| match *field {
                "weldMapDrawingNo" => Some(line.weld_map_drawing_no.clone()),
                "jointNo" => Some(line.joint_no.clone()),
                "method" => Some(line.method.clone()),
                "requestDate" => Some(dto.request_date.to_string()),
                "requestNo" => Some(dto.request_no.clone()),
                "inspector" => Some(dto.issued_to.clone().unwrap_or_default()),
                "coveragePercent" => line.coverage_percent.map(|value| value.to_string()),
                _ => None,
            })
            .collect();
        rows.push(wms_core::imports::GridRow {
            source_row: index + 2,
            cells,
        });
    }
    let grid = wms_core::imports::Grid {
        sheet_name: "Inspections".into(),
        rows,
    };
    let content = tokio::task::spawn_blocking(move || {
        wms_file::write_grid(&grid.sheet_name, &grid)
            .map_err(|error| ApiError::new_internal(error.to_string()))
    })
    .await
    .map_err(|error| ApiError::new_internal(format!("report rendering failed: {error}")))??;
    Ok(Some(content))
}

/// Turn the imported evidence into one pipeline verdict per joint. Only QC can
/// call this: the request is evidence, `:apply` is the verdict.
pub async fn apply(
    pool: &PgPool,
    project: &ProjectRef,
    id: i64,
    user: &crate::auth::CurrentUser,
) -> ApiResult<ApplyNdtRequestResult> {
    let dto = load_request(pool, project.id, id)
        .await?
        .ok_or_else(|| ApiError::not_found("The NDT request was not found."))?;
    if dto.lines.is_empty() {
        return Err(ApiError::rejected_by_rule(
            "The request has no inspection lines.",
        ));
    }
    let operation_id = crate::materials::new_operation_id();
    let mut tx = pool.begin().await?;
    let mut by_joint: BTreeMap<(String, String), Vec<&NdtRequestLineDto>> = BTreeMap::new();
    for line in &dto.lines {
        by_joint
            .entry((line.weld_map_drawing_no.clone(), line.joint_no.clone()))
            .or_default()
            .push(line);
    }

    let mut passed = 0i32;
    let mut failed = 0i32;
    let mut not_ready = Vec::new();
    for ((drawing, joint), lines) in by_joint {
        let methods = required(&mut tx, project.id, &drawing, &joint).await?;
        let mut scratch_ready = true;
        let mut verdict = wms_contract::JointStageStatus::Passed;
        for (method, _) in &methods {
            let label = method.label();
            let matching: Vec<&&NdtRequestLineDto> =
                lines.iter().filter(|line| line.method == label).collect();
            if matching.is_empty() {
                verdict = wms_contract::JointStageStatus::Failed;
                break;
            }
            for line in matching {
                match line.result.as_deref() {
                    Some("Accept") => {}
                    Some("Pending") | None => {
                        scratch_ready = false;
                        not_ready.push(format!("{drawing}/{joint} {label}: pending"));
                    }
                    _ => verdict = wms_contract::JointStageStatus::Failed,
                }
            }
        }
        if !scratch_ready {
            continue;
        }
        if !at_ndt(&mut tx, project.id, &drawing, &joint).await? {
            not_ready.push(format!("{drawing}/{joint}: no longer at NDT"));
            continue;
        }
        crate::production::insert_event(
            &mut tx,
            crate::production::JointEvent {
                project,
                drawing_no: &drawing,
                joint_no: &joint,
                stage: JointStage::NDT,
                status: verdict,
                event_date: chrono::Utc::now().date_naive(),
                welder_id: None,
                notes: Some(&format!("Applied from {}", dto.request_no)),
                user,
                operation_id: &operation_id,
            },
        )
        .await?;
        if verdict == wms_contract::JointStageStatus::Passed {
            passed += 1;
        } else {
            failed += 1;
        }
    }
    if passed == 0 && failed == 0 {
        drop(tx);
        return Err(ApiError::rejected_by_rule(
            "The NDT report is not complete yet.",
        ));
    }
    tx.commit().await?;
    Ok(ApplyNdtRequestResult {
        passed,
        failed,
        not_ready,
    })
}
