//! The append-only joint production ledger's single write.
//!
//! <para>The state of a joint is derived from its events, never stored. A write
//! therefore reads the current ledger inside the same request, applies the pure
//! `wms_core::can_record` rule, and appends one event. A stale client-supplied
//! "current stage" can never be trusted here, and a replay is made safe by the
//! Idempotency-Key the router stamps on every write.</para>

use chrono::{DateTime, NaiveDate, Utc};
use wms_contract::{
    JointProductionDto, JointStage, JointStageEventDto, JointStageStateDto, JointStageStatus,
    RecordStageRequest, SubmitStageBatchRequest, SubmitStageBatchResult, SubmitStageSkip,
};

use crate::db::{PgConnection, PgPool, Row};
use crate::error::{ApiError, ApiResult};

/// A joint exists when the WELD MAP carries it, not when it has events. An empty
/// history is a valid state ("not started"); a missing register row is not.
pub async fn joint_exists(
    pool: &PgPool,
    project_id: i64,
    drawing_no: &str,
    joint_no: &str,
) -> ApiResult<bool> {
    crate::db::query_scalar::<_, i64>(
        "SELECT count(*) FROM weld_map_row
         WHERE project_id = $1 AND weld_map_drawing_no = $2::citext AND joint_no = $3::citext",
    )
    .bind(project_id)
    .bind(drawing_no)
    .bind(joint_no)
    .fetch_one(pool)
    .await
    .map(|count| count > 0)
    .map_err(ApiError::from)
}

/// The stored spelling, not the display label.
fn status_label(status: JointStageStatus) -> &'static str {
    match status {
        JointStageStatus::Submitted => "Submitted",
        JointStageStatus::Passed => "Passed",
        JointStageStatus::Failed => "Failed",
    }
}

/// Unknown spellings cannot reach here (the column CHECK refuses them), but a
/// missing branch would silently turn a verdict into a failure — so the
/// fallback is explicit and only reached for `Failed`.
fn parse_status(value: &str) -> JointStageStatus {
    match value {
        "Submitted" => JointStageStatus::Submitted,
        "Passed" => JointStageStatus::Passed,
        _ => JointStageStatus::Failed,
    }
}

/// One append plus its audit row, shared by the single write and the batch so
/// the two cannot describe the same fact differently.
pub(crate) struct JointEvent<'a> {
    pub project: &'a crate::materials::ProjectRef,
    pub drawing_no: &'a str,
    pub joint_no: &'a str,
    pub stage: JointStage,
    pub status: JointStageStatus,
    pub event_date: NaiveDate,
    pub welder_id: Option<i64>,
    pub notes: Option<&'a str>,
    pub user: &'a crate::auth::CurrentUser,
    pub operation_id: &'a str,
}

pub(crate) async fn insert_event(tx: &mut PgConnection, event: JointEvent<'_>) -> ApiResult<i64> {
    let JointEvent {
        project,
        drawing_no,
        joint_no,
        stage,
        status,
        event_date,
        welder_id,
        notes,
        user,
        operation_id,
    } = event;
    let row = crate::db::query(
        "INSERT INTO joint_stage_event
            (project_id, weld_map_drawing_no, joint_no, stage, status,
             event_date, welder_id, notes, created_by)
         VALUES ($1, $2::citext, $3::citext, $4, $5, $6, $7, $8, $9)
         RETURNING id",
    )
    .bind(project.id)
    .bind(drawing_no)
    .bind(joint_no)
    .bind(stage.label())
    .bind(status_label(status))
    .bind(event_date)
    .bind(welder_id)
    .bind(notes)
    .bind(user.id)
    .fetch_one(&mut *tx)
    .await?;
    let event_id: i64 = row.get("id");

    let after = serde_json::json!({
        "id": event_id,
        "project_id": project.id,
        "weld_map_drawing_no": drawing_no,
        "joint_no": joint_no,
        "stage": stage.label(),
        "status": status_label(status),
        "event_date": event_date,
        "welder_id": welder_id,
        "notes": notes,
        "created_by": user.id,
    });
    let documents = crate::audit::describe(
        "joint_stage_event",
        "create",
        None,
        Some(&after),
        Some(project.org_id),
    )?;
    crate::audit::record(
        &mut *tx,
        crate::audit::AuditRecord {
            org_id: documents.org_id,
            project_id: documents.project_id,
            operation_id: Some(operation_id),
            entity: "joint_stage_event",
            entity_id: documents.entity_id.as_deref(),
            action: "create",
            before: None,
            after: None,
            diff: documents.diff,
            actor_id: Some(user.id),
        },
    )
    .await?;
    Ok(event_id)
}

/// Full append-only history of ONE joint, oldest first. The handler checks the
/// weld map BEFORE this is called: an empty history is a valid claim, a missing
/// register row is not.
pub async fn list_events(
    pool: &PgPool,
    project_id: i64,
    drawing_no: &str,
    joint_no: &str,
) -> ApiResult<Vec<JointStageEventDto>> {
    let rows = crate::db::query(
        "SELECT e.id, e.stage, e.status, e.event_date, w.name AS welder_name,
                e.notes, e.created_at, u.display_name AS created_by_name
         FROM joint_stage_event e
         LEFT JOIN welder w ON w.id = e.welder_id
         LEFT JOIN app_user u ON u.id = e.created_by
         WHERE e.project_id = $1 AND e.weld_map_drawing_no = $2::citext
           AND e.joint_no = $3::citext
         ORDER BY e.id",
    )
    .bind(project_id)
    .bind(drawing_no)
    .bind(joint_no)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| JointStageEventDto {
            id: row.get("id"),
            stage: row.get("stage"),
            status: row.get("status"),
            event_date: row.get("event_date"),
            welder_name: row.get("welder_name"),
            notes: row.get("notes"),
            created_at: row.get("created_at"),
            created_by_name: row.get("created_by_name"),
        })
        .collect())
}
pub(crate) async fn load_state(
    executor: &mut PgConnection,
    project_id: i64,
    drawing_no: &str,
    joint_no: &str,
) -> ApiResult<Vec<JointStageStateDto>> {
    let rows = crate::db::query(
        "SELECT DISTINCT ON (e.stage) e.id, e.stage, e.status, e.event_date, e.notes,
                w.name AS welder_name
         FROM joint_stage_event e
         LEFT JOIN welder w ON w.id = e.welder_id
         WHERE e.project_id = $1 AND e.weld_map_drawing_no = $2::citext
           AND e.joint_no = $3::citext
         ORDER BY e.stage, e.id DESC",
    )
    .bind(project_id)
    .bind(drawing_no)
    .bind(joint_no)
    .fetch_all(&mut *executor)
    .await?;
    let mut states = Vec::new();
    for row in rows {
        let stage: String = row.get("stage");
        let Some(stage) = JointStage::parse(&stage) else {
            continue;
        };
        let status: String = row.get("status");
        states.push(JointStageStateDto {
            stage,
            status: parse_status(&status),
            last_event_id: Some(row.get("id")),
            event_date: row.get("event_date"),
            welder_name: row.get("welder_name"),
            notes: row.get("notes"),
        });
    }
    Ok(states)
}

/// The DTO after the append: one row per natural joint key carries the newest
/// imported register row, and every stage carries its newest event.
async fn find_joint(
    executor: &mut PgConnection,
    project_id: i64,
    drawing_no: &str,
    joint_no: &str,
) -> ApiResult<JointProductionDto> {
    let row = crate::db::query(
        "SELECT DISTINCT ON (m.weld_map_drawing_no, m.joint_no)
                m.weld_map_drawing_no, m.joint_no, m.piece_mark_no, m.weld_type,
                m.wps_no, m.inspection_level
         FROM weld_map_row m
         WHERE m.project_id = $1 AND m.weld_map_drawing_no = $2::citext
           AND m.joint_no = $3::citext
         ORDER BY m.weld_map_drawing_no, m.joint_no, m.id DESC",
    )
    .bind(project_id)
    .bind(drawing_no)
    .bind(joint_no)
    .fetch_optional(&mut *executor)
    .await?
    .ok_or_else(|| {
        ApiError::new_internal("The joint vanished right after its event was written.")
    })?;

    let mut stages = load_state(&mut *executor, project_id, drawing_no, joint_no).await?;
    // The pipeline screen sorts stage names ordinally — the same order the
    // .NET mapping uses — even though the derived summary uses pipeline order.
    stages.sort_by(|left, right| left.stage.label().cmp(right.stage.label()));
    let flow = wms_core::derive_flow_states(&stages);
    let last_activity = stages.iter().filter_map(|state| state.event_date).max();
    let last_recorded: Option<DateTime<Utc>> = crate::db::query_scalar(
        "SELECT max(created_at) FROM joint_stage_event
         WHERE project_id = $1 AND weld_map_drawing_no = $2::citext AND joint_no = $3::citext",
    )
    .bind(project_id)
    .bind(drawing_no)
    .bind(joint_no)
    .fetch_one(&mut *executor)
    .await?;

    Ok(JointProductionDto {
        weld_map_drawing_no: row.get("weld_map_drawing_no"),
        joint_no: row.get("joint_no"),
        piece_mark_no: row.get("piece_mark_no"),
        weld_type: row.get("weld_type"),
        wps_no: row.get("wps_no"),
        inspection_level: row.get("inspection_level"),
        stages,
        current_stage: flow.current_stage,
        all_passed: flow.all_passed,
        any_failed: flow.any_failed,
        last_activity_date: last_activity,
        last_recorded_at: last_recorded,
    })
}

/// Append one stage verdict. The order gate reads the CURRENT ledger inside
/// the transaction; no client-supplied stage state can bypass it.
pub async fn record(
    pool: &PgPool,
    project: &crate::materials::ProjectRef,
    request: &RecordStageRequest,
    user: &crate::auth::CurrentUser,
) -> ApiResult<crate::materials::MutationBody<JointProductionDto>> {
    let drawing_no = request.weld_map_drawing_no.trim();
    let joint_no = request.joint_no.trim();
    if let Err(errors) = wms_core::validate_identity(drawing_no, joint_no) {
        return Err(ApiError::validation(errors));
    }

    if let Some(welder_id) = request.welder_id {
        let belongs: bool = crate::db::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM welder WHERE id = $1 AND org_id = $2)",
        )
        .bind(welder_id)
        .bind(project.org_id)
        .fetch_one(pool)
        .await?;
        if !belongs {
            return Err(ApiError::invalid(
                "welderId",
                "Welder was not found in this project's organisation.",
            ));
        }
    }

    if !joint_exists(pool, project.id, drawing_no, joint_no).await? {
        return Err(ApiError::not_found(
            "The joint is not in this project's weld map.",
        ));
    }

    let operation_id = crate::materials::new_operation_id();
    let mut tx = pool.begin().await?;
    let state = load_state(&mut tx, project.id, drawing_no, joint_no).await?;
    let flow = wms_core::derive_flow_states(&state);
    // The status picks the half of the hand-over, and therefore the rule: a
    // hand-over is Construction's fact, a verdict is QC's.
    let rule = if request.status == JointStageStatus::Submitted {
        wms_core::can_submit(request.stage, &flow)
    } else if flow.all_passed {
        // A finished record can be re-opened only by a failed verdict on a
        // judged step. The old single-voice rule allowed the same thing; the
        // hand-over must not take that safety valve away.
        if request.status == JointStageStatus::Failed && wms_core::judged(request.stage) {
            Ok(())
        } else {
            Err(
                "A finished joint can only be re-opened by a failed verdict on a judged step."
                    .to_string(),
            )
        }
    } else {
        wms_core::can_judge(request.stage, &flow)
    };
    if let Err(message) = rule {
        // The transaction has made no write yet; dropping it rolls back the
        // read snapshot and releases every row lock before the refusal is sent.
        drop(tx);
        return Err(ApiError::rejected_by_rule(message));
    }

    let event_date: NaiveDate = request
        .event_date
        .unwrap_or_else(|| Utc::now().date_naive());
    let notes = request
        .notes
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty());
    insert_event(
        &mut tx,
        JointEvent {
            project,
            drawing_no,
            joint_no,
            stage: request.stage,
            status: request.status,
            event_date,
            welder_id: request.welder_id,
            notes,
            user,
            operation_id: &operation_id,
        },
    )
    .await?;

    let entity = find_joint(&mut tx, project.id, drawing_no, joint_no).await?;
    tx.commit().await?;
    Ok(crate::materials::MutationBody::committed(
        operation_id,
        entity,
    ))
}

/// "Start fabrication" on a block of joints. A joint that is not at the
/// requested step is reported in `skipped` — one stale row must not undo the
/// rest of the selection. Every accepted row still gets its own audit entry.
pub async fn submit_batch(
    pool: &PgPool,
    project: &crate::materials::ProjectRef,
    request: &SubmitStageBatchRequest,
    user: &crate::auth::CurrentUser,
) -> ApiResult<SubmitStageBatchResult> {
    if wms_core::owner(request.stage) != wms_core::StageOwner::Construction {
        return Err(ApiError::invalid(
            "stage",
            "This step is performed by QC and cannot be submitted by Construction.",
        ));
    }
    if request.joints.is_empty() {
        return Err(ApiError::invalid("joints", "Select at least one joint."));
    }
    if request.joints.len() > 500 {
        return Err(ApiError::invalid(
            "joints",
            "A batch may carry at most 500 joints.",
        ));
    }

    let operation_id = crate::materials::new_operation_id();
    let mut tx = pool.begin().await?;
    let event_date = request
        .event_date
        .unwrap_or_else(|| Utc::now().date_naive());
    let notes = request
        .notes
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let mut submitted = 0i32;
    let mut skipped = Vec::new();

    for key in &request.joints {
        let drawing_no = key.weld_map_drawing_no.trim();
        let joint_no = key.joint_no.trim();
        let skip = |reason: String| SubmitStageSkip {
            weld_map_drawing_no: drawing_no.to_string(),
            joint_no: joint_no.to_string(),
            reason,
        };
        if wms_core::validate_identity(drawing_no, joint_no).is_err() {
            skipped.push(skip("The joint identity is not valid.".into()));
            continue;
        }
        let exists: i64 = crate::db::query_scalar(
            "SELECT count(*) FROM weld_map_row
             WHERE project_id = $1 AND weld_map_drawing_no = $2::citext
               AND joint_no = $3::citext",
        )
        .bind(project.id)
        .bind(drawing_no)
        .bind(joint_no)
        .fetch_one(&mut *tx)
        .await?;
        if exists == 0 {
            skipped.push(skip("The joint is not in this project's weld map.".into()));
            continue;
        }
        let state = load_state(&mut tx, project.id, drawing_no, joint_no).await?;
        let flow = wms_core::derive_flow_states(&state);
        if let Err(message) = wms_core::can_submit(request.stage, &flow) {
            skipped.push(skip(message));
            continue;
        }
        insert_event(
            &mut tx,
            JointEvent {
                project,
                drawing_no,
                joint_no,
                stage: request.stage,
                status: JointStageStatus::Submitted,
                event_date,
                welder_id: None,
                notes,
                user,
                operation_id: &operation_id,
            },
        )
        .await?;
        submitted += 1;
    }

    tx.commit().await?;
    Ok(SubmitStageBatchResult { submitted, skipped })
}
