//! Amendments: a correction to a result is a new fact with a checker, never an
//! edit of the original evidence. The service resolves the effective value
//! from the newest Applied amendment; `qc_data::load` does the same on reads.

use rust_decimal::Decimal;
use serde_json::json;
use wms_contract::qc::{AmendmentDto, CreateAmendmentRequest, DecideAmendmentRequest};

use crate::auth::CurrentUser;
use crate::db::{PgConnection, PgPool, Row};
use crate::error::{ApiError, ApiResult};
use crate::materials::ProjectRef;
use crate::permission_gate::PermissionMap;

fn dto(row: &crate::db::PgRow) -> AmendmentDto {
    AmendmentDto {
        id: row.get("id"),
        inspection_id: row.get("inspection_id"),
        result_id: row.get("result_id"),
        status: row.get("status"),
        reason: row.get("reason"),
        proposed_by: row.get("proposed_by"),
        proposed_at: row.get("proposed_at"),
        decided_by: row.get("decided_by"),
        decided_at: row.get("decided_at"),
        decision_note: row.get("decision_note"),
        before: row.get("before_json"),
        after: row.get("after_json"),
    }
}

fn text(value: Option<&serde_json::Value>, key: &str) -> Option<String> {
    value
        .and_then(|v| v.get(key))
        .and_then(|v| v.as_str())
        .map(str::to_string)
}

/// Refuse an amendment when a decision that was already issued would silently
/// change. A new job revision is the supported way to re-open an approved job.
async fn check_decided_dependents(
    tx: &mut PgConnection,
    project_id: i64,
    drawing: &str,
    joint: &str,
) -> ApiResult<()> {
    // Serialize with job approval so an applied correction cannot slip into
    // the interval between approving the live evidence and freezing its snapshot.
    crate::db::query(
        "SELECT id FROM weld_map_row WHERE project_id = $1 AND weld_map_drawing_no = $2::citext
         AND joint_no = $3::citext ORDER BY id FOR UPDATE",
    )
    .bind(project_id)
    .bind(drawing)
    .bind(joint)
    .fetch_all(&mut *tx)
    .await?;

    let approved = crate::db::query_scalar::<_, bool>(
        "SELECT EXISTS (
             SELECT 1 FROM qc_job_approval j
             WHERE j.project_id = $1 AND j.status = 'Approved'
               AND ((j.target_type = 'Joint'
                     AND j.weld_map_drawing_no = $2::citext AND j.joint_no = $3::citext)
                    OR (j.target_type = 'Spool'
                        AND j.spool_code = (
                            SELECT COALESCE(NULLIF(m.extra_json->>'SpoolCode', ''),
                                            m.piece_mark_no::text)::citext
                            FROM weld_map_row m
                            WHERE m.project_id = $1 AND m.weld_map_drawing_no = $2::citext
                              AND m.joint_no = $3::citext
                            ORDER BY m.id DESC LIMIT 1))))
         ",
    )
    .bind(project_id)
    .bind(drawing)
    .bind(joint)
    .fetch_one(&mut *tx)
    .await?;
    if approved {
        return Err(ApiError::rejected_by_rule(
            "An approved QC job already froze this joint. Create a new job revision first.",
        ));
    }
    let open_repair = crate::db::query_scalar::<_, bool>(
        "SELECT EXISTS (
             SELECT 1 FROM qc_repair rp
             LEFT JOIN qc_inspection ri ON ri.id = rp.reexam_inspection_id
             LEFT JOIN qc_inspection_effective_result rr ON rr.id = ri.result_inspection_id
             WHERE rp.project_id = $1 AND rp.weld_map_drawing_no = $2::citext
               AND rp.joint_no = $3::citext
               AND (rp.reexam_inspection_id IS NULL
                    OR rr.result IS NULL OR rr.result <> 'Accept'))",
    )
    .bind(project_id)
    .bind(drawing)
    .bind(joint)
    .fetch_one(&mut *tx)
    .await?;
    if open_repair {
        return Err(ApiError::rejected_by_rule(
            "Close the open repair before amending this result.",
        ));
    }
    Ok(())
}

async fn check_report_number(
    tx: &mut PgConnection,
    project_id: i64,
    report_no: Option<&str>,
    current_result: Option<i64>,
) -> ApiResult<()> {
    let Some(report_no) = report_no.filter(|value| !value.trim().is_empty()) else {
        return Ok(());
    };
    let key = report_no.trim().to_lowercase();
    let taken: Option<Option<i64>> = crate::db::query_scalar(
        "SELECT result_id FROM qc_report_number
         WHERE project_id = $1 AND report_no_key = $2 LIMIT 1",
    )
    .bind(project_id)
    .bind(&key)
    .fetch_optional(&mut *tx)
    .await?;
    // The number may already belong to THIS result (an unchanged reportNo in
    // the amendment); only another owner is a collision.
    if let Some(Some(owner)) = taken
        && Some(owner) != current_result
    {
        return Err(ApiError::unique_violation(
            Some("reportNo"),
            "This report number already belongs to another inspection result.",
        ));
    }
    Ok(())
}

pub(crate) async fn propose(
    pool: &PgPool,
    project: &ProjectRef,
    request: &CreateAmendmentRequest,
    user: &CurrentUser,
    map: &PermissionMap,
) -> ApiResult<AmendmentDto> {
    crate::permission_gate::ensure(user, map, &project.code, crate::permissions::QUALITY_EDIT)?;
    if request.reason.trim().is_empty() {
        return Err(ApiError::invalid("reason", "A reason is required."));
    }
    let mut tx = pool.begin().await?;
    let row = crate::db::query(
        "SELECT i.id AS inspection_id, COALESCE(r.amended_coverage, i.coverage_percent) AS coverage_percent,
                COALESCE(r.inspector_user_id, i.inspector_user_id) AS inspector_user_id,
                i.weld_map_drawing_no, i.joint_no,
                r.id AS result_id, r.result, r.report_no, r.inspection_date,
                r.acceptance_standard, r.acceptance_clause, r.inspector, r.notes
         FROM qc_inspection i
         JOIN qc_inspection_effective_result r ON r.id = i.result_inspection_id
         WHERE i.id = $1 AND i.project_id = $2
         FOR UPDATE OF i",
    )
    .bind(request.inspection_id)
    .bind(project.id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| ApiError::not_found("Inspection result not found."))?;

    let before = json!({
        "result": row.get::<Option<String>, _>("result"),
        "reportNo": row.get::<Option<String>, _>("report_no"),
        "inspectionDate": row.get::<Option<chrono::NaiveDate>, _>("inspection_date")
            .map(|date| date.format("%Y-%m-%d").to_string()),
        "acceptanceStandard": row.get::<Option<String>, _>("acceptance_standard"),
        "acceptanceClause": row.get::<Option<String>, _>("acceptance_clause"),
        "inspector": row.get::<Option<String>, _>("inspector"),
        "inspectorUserId": row.get::<Option<i64>, _>("inspector_user_id"),
        "notes": row.get::<Option<String>, _>("notes"),
        "coveragePercent": row.get::<Option<Decimal>, _>("coverage_percent")
            .map(|value| value.to_string()),
    });
    let pick = |requested: Option<String>, key: &str| -> Option<String> {
        requested.or_else(|| text(Some(&before), key))
    };
    let report_no = pick(request.report_no.clone(), "reportNo");
    let standard = pick(request.acceptance_standard.clone(), "acceptanceStandard");
    let clause = pick(request.acceptance_clause.clone(), "acceptanceClause");
    let result = pick(request.result.clone(), "result")
        .ok_or_else(|| ApiError::invalid("result", "Result is required."))?;
    if !matches!(
        result.as_str(),
        "Accept" | "Reject" | "Repair" | "Rework" | "Pending"
    ) {
        return Err(ApiError::invalid("result", "Unknown result."));
    }
    if result == "Accept"
        && [&report_no, &standard, &clause]
            .iter()
            .any(|value| value.as_deref().is_none_or(|text| text.trim().is_empty()))
    {
        return Err(ApiError::invalid(
            "result",
            "Accept requires a report number, standard and clause.",
        ));
    }
    let coverage = request
        .coverage_percent
        .or_else(|| text(Some(&before), "coveragePercent").and_then(|v| v.parse::<Decimal>().ok()));
    if let Some(value) = coverage
        && (value < Decimal::ZERO || value > Decimal::new(100, 0))
    {
        return Err(ApiError::invalid(
            "coveragePercent",
            "Coverage must be 0 to 100.",
        ));
    }
    // The customer cell shows a person, not a surrogate id: resolve the chosen
    // inspector account once so the applied value stays readable.
    let inspector_name = match request.inspector_user_id {
        Some(id) => {
            let name: Option<String> = crate::db::query_scalar(
                "SELECT username FROM app_user WHERE id = $1 AND org_id = $2 AND is_active",
            )
            .bind(id)
            .bind(project.org_id)
            .fetch_optional(&mut *tx)
            .await?;
            Some(name.ok_or_else(|| ApiError::invalid("inspectorUserId", "Unknown user."))?)
        }
        None => None,
    };
    let after = json!({
        "result": result,
        "reportNo": report_no,
        "inspectionDate": request.inspection_date
            .map(|date| date.format("%Y-%m-%d").to_string())
            .or_else(|| text(Some(&before), "inspectionDate")),
        "acceptanceStandard": standard,
        "acceptanceClause": clause,
        "inspector": inspector_name
            .or_else(|| text(Some(&before), "inspector")),
        "inspectorUserId": request.inspector_user_id
            .or_else(|| before.get("inspectorUserId").and_then(serde_json::Value::as_i64)),
        "notes": request.notes.clone().or_else(|| text(Some(&before), "notes")),
        "coveragePercent": coverage.map(|value| value.to_string()),
    });
    if after == before {
        return Err(ApiError::invalid("values", "Nothing would change."));
    }
    let drawing: String = row.get("weld_map_drawing_no");
    let joint: String = row.get("joint_no");
    check_decided_dependents(&mut tx, project.id, &drawing, &joint).await?;
    check_report_number(
        &mut tx,
        project.id,
        text(Some(&after), "reportNo").as_deref(),
        Some(row.get::<i64, _>("result_id")),
    )
    .await?;

    let id: i64 = crate::db::query(
        "INSERT INTO qc_inspection_result_amendment
             (project_id, result_id, reason, before_json, after_json, proposed_by)
         VALUES ($1,$2,$3,$4,$5,$6) RETURNING id",
    )
    .bind(project.id)
    .bind(row.get::<i64, _>("result_id"))
    .bind(request.reason.trim())
    .bind(&before)
    .bind(&after)
    .bind(user.id)
    .fetch_one(&mut *tx)
    .await?
    .get("id");
    crate::qc::audit_shared(
        &mut tx,
        project.org_id,
        user.id,
        &crate::materials::new_operation_id(),
        "qc_inspection_result_amendment",
        "Proposed",
        Some(json!({ "id": id, "inspectionId": request.inspection_id })),
    )
    .await?;
    tx.commit().await?;

    let row = crate::db::query(
        "SELECT a.*, r.inspection_id
         FROM qc_inspection_result_amendment a
         JOIN qc_inspection_result r ON r.id = a.result_id
         WHERE a.id = $1 AND a.project_id = $2",
    )
    .bind(id)
    .bind(project.id)
    .fetch_one(pool)
    .await?;
    Ok(dto(&row))
}

pub(crate) async fn apply(
    pool: &PgPool,
    project: &ProjectRef,
    id: i64,
    request: &DecideAmendmentRequest,
    user: &CurrentUser,
    map: &PermissionMap,
) -> ApiResult<AmendmentDto> {
    crate::permission_gate::ensure(
        user,
        map,
        &project.code,
        crate::permissions::QUALITY_APPROVE,
    )?;
    if request.note.trim().is_empty() {
        return Err(ApiError::invalid("note", "A decision note is required."));
    }
    let mut tx = pool.begin().await?;
    let row = crate::db::query(
        "SELECT a.*, i.weld_map_drawing_no, i.joint_no
         FROM qc_inspection_result_amendment a
         JOIN qc_inspection_result r ON r.id = a.result_id
         JOIN qc_inspection i ON i.id = r.inspection_id
         WHERE a.id = $1 AND a.project_id = $2 FOR UPDATE OF a",
    )
    .bind(id)
    .bind(project.id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| ApiError::not_found("QC amendment not found."))?;
    let status: String = row.get("status");
    if status != "Prepared" {
        return Err(ApiError::rejected_by_rule(
            "This amendment is already decided.",
        ));
    }
    let proposed_by: i64 = row.get("proposed_by");
    if proposed_by == user.id {
        return Err(ApiError::rejected_by_rule(
            "The proposer cannot apply the amendment.",
        ));
    }
    let drawing: String = row.get("weld_map_drawing_no");
    let joint: String = row.get("joint_no");
    check_decided_dependents(&mut tx, project.id, &drawing, &joint).await?;
    let after: serde_json::Value = row.get("after_json");
    let before: serde_json::Value = row.get("before_json");
    check_report_number(
        &mut tx,
        project.id,
        text(Some(&after), "reportNo").as_deref(),
        Some(row.get::<i64, _>("result_id")),
    )
    .await?;

    crate::db::query(
        "UPDATE qc_inspection_result_amendment
         SET status = 'Applied', decided_by = $1, decided_at = now(), decision_note = $2
         WHERE id = $3 AND status = 'Prepared'",
    )
    .bind(user.id)
    .bind(request.note.trim())
    .bind(id)
    .execute(&mut *tx)
    .await?;
    let before_key = text(Some(&before), "reportNo")
        .map(|value| value.trim().to_lowercase())
        .filter(|value| !value.is_empty());
    let after_key = text(Some(&after), "reportNo")
        .map(|value| value.trim().to_lowercase())
        .filter(|value| !value.is_empty());
    if before_key != after_key
        && let Some(key) = before_key.as_ref()
    {
        crate::db::query(
            "DELETE FROM qc_report_number
             WHERE project_id = $1 AND report_no_key = $2 AND amendment_id = $3",
        )
        .bind(project.id)
        .bind(key.as_str())
        .bind(id)
        .execute(&mut *tx)
        .await?;
    }
    crate::qc::audit_shared(
        &mut tx,
        project.org_id,
        user.id,
        &crate::materials::new_operation_id(),
        "qc_inspection_result_amendment",
        "Applied",
        Some(json!({ "id": id })),
    )
    .await?;
    tx.commit().await?;

    let row = crate::db::query(
        "SELECT a.*, r.inspection_id
         FROM qc_inspection_result_amendment a
         JOIN qc_inspection_result r ON r.id = a.result_id
         WHERE a.id = $1 AND a.project_id = $2",
    )
    .bind(id)
    .bind(project.id)
    .fetch_one(pool)
    .await?;
    Ok(dto(&row))
}

pub(crate) async fn list(
    pool: &PgPool,
    project: &ProjectRef,
    inspection_id: Option<i64>,
) -> ApiResult<Vec<AmendmentDto>> {
    let rows = if let Some(id) = inspection_id {
        crate::db::query(
            "SELECT a.*, r.inspection_id
             FROM qc_inspection_result_amendment a
             JOIN qc_inspection_result r ON r.id = a.result_id
             WHERE a.project_id = $1 AND r.inspection_id = $2
             ORDER BY a.id DESC",
        )
        .bind(project.id)
        .bind(id)
        .fetch_all(pool)
        .await?
    } else {
        crate::db::query(
            "SELECT a.*, r.inspection_id
             FROM qc_inspection_result_amendment a
             JOIN qc_inspection_result r ON r.id = a.result_id
             WHERE a.project_id = $1 ORDER BY a.id DESC LIMIT 200",
        )
        .bind(project.id)
        .fetch_all(pool)
        .await?
    };
    Ok(rows.iter().map(dto).collect())
}
