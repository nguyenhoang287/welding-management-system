use super::*;

#[derive(Debug, Serialize)]
pub(super) struct ProjectList {
    items: Vec<ProjectSummary>,
    total: usize,
}

/// The projects the caller may see — all of them for an Admin, the granted ones for
/// an Operator. The `projectCode` list comes from `project_member`, and the Admin
/// bypass is `security::can_access_project_as`.
pub(super) async fn list_projects(
    State(state): State<AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
) -> ApiResult<Json<ProjectList>> {
    let user = require_user(user.map(axum::Extension))?;

    // One statement for both shapes: an Admin has no rows in `project_member` for the
    // projects nobody assigned, and a second query would be a second place deciding
    // what an Admin sees.
    let rows = crate::db::query(PROJECT_LIST_QUERY)
        .bind(user.is_admin())
        .bind(user.id)
        .bind(user.org_id)
        .fetch_all(&state.pool)
        .await?;

    let items: Vec<ProjectSummary> = rows
        .into_iter()
        .map(|row| ProjectSummary {
            id: row.get("id"),
            code: row.get("code"),
            name: row.get("name"),
            client: row.get("client"),
            location: row.get("location"),
            site: row.get("site"),
            timezone: row.get("timezone"),
            id_prefix: row.get("id_prefix"),
            id_width: row.get("id_width"),
            cert_no_prefix: row.get("cert_no_prefix"),
            cert_no_width: row.get("cert_no_width"),
            version: row.get("version"),
        })
        .collect();

    let total = items.len();
    Ok(Json(ProjectList { items, total }))
}

pub(super) async fn get_project(
    State(state): State<AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<crate::permission_gate::PermissionMap>,
    ApiPath(code): ApiPath<String>,
) -> ApiResult<Json<ProjectSummary>> {
    let user = require_user(user.map(axum::Extension))?;
    let project = crate::materials::find_project_by_code(&state.pool, &code, user.org_id).await?;
    crate::permission_gate::ensure(&user, &map, &project.code, crate::permissions::PROJECT_VIEW)?;

    let row = crate::db::query(PROJECT_GET_QUERY)
        .bind(&project.code)
        .bind(project.org_id)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| ApiError::not_found(format!("No such project '{code}'.")))?;

    Ok(Json(ProjectSummary {
        id: row.get("id"),
        code: row.get("code"),
        name: row.get("name"),
        client: row.get("client"),
        location: row.get("location"),
        site: row.get("site"),
        timezone: row.get("timezone"),
        id_prefix: row.get("id_prefix"),
        id_width: row.get("id_width"),
        cert_no_prefix: row.get("cert_no_prefix"),
        cert_no_width: row.get("cert_no_width"),
        version: row.get("version"),
    }))
}

/// The dashboard's pipeline numbers, derived from the same read model as Production.
///
/// <para>The weld map is append-only, so the newest imported row per natural joint key
/// is the register row to show. Each stage's newest event wins by id, and
/// `wms_core::summarize_states` supplies the one pipeline rule both screens share.
/// This mirrors `DashboardAggregator`: stalled and failure previews are disjoint,
/// oldest first, and limited to ten.</para>
pub(super) async fn dashboard(
    State(state): State<AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<crate::permission_gate::PermissionMap>,
    ApiPath(code): ApiPath<String>,
) -> ApiResult<Json<serde_json::Value>> {
    let user = require_user(user.map(axum::Extension))?;
    let project = crate::materials::find_project_by_code(&state.pool, &code, user.org_id).await?;
    crate::permission_gate::ensure(
        &user,
        &map,
        &project.code,
        crate::permissions::PRODUCTION_VIEW,
    )?;

    let project_id = project.id;
    let name = project.name;
    let client = project.client;
    let location = project.location;

    // A joint can appear in several import batches. DISTINCT ON with id DESC is the
    // same read model the .NET repository uses, and no deleted_at exists here.
    let rows = crate::db::query(
        "WITH joint AS (
             SELECT DISTINCT ON (m.weld_map_drawing_no, m.joint_no)
                    m.weld_map_drawing_no, m.joint_no, m.piece_mark_no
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
         SELECT j.weld_map_drawing_no, j.joint_no, j.piece_mark_no,
                e.id, e.stage, e.status, e.event_date, e.notes, e.welder_name
         FROM joint j
         LEFT JOIN ev e ON e.weld_map_drawing_no = j.weld_map_drawing_no
                      AND e.joint_no = j.joint_no
         ORDER BY j.weld_map_drawing_no, j.joint_no, e.stage",
    )
    .bind(project_id)
    .fetch_all(&state.pool)
    .await?;

    let mut joints: BTreeMap<(String, String), DashboardJoint> = BTreeMap::new();
    for row in rows {
        let drawing_no: String = row.get("weld_map_drawing_no");
        let joint_no: String = row.get("joint_no");
        let joint = joints
            .entry((drawing_no, joint_no))
            .or_insert_with(|| DashboardJoint {
                piece_mark_no: row.get("piece_mark_no"),
                stages: Vec::new(),
                last_activity: None,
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
                // `Submitted` must not be folded into `Failed`: the dashboard
                // would count every hand-over as a defect.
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
                joint.last_activity = Some(
                    joint
                        .last_activity
                        .map(|current| current.max(date))
                        .unwrap_or(date),
                );
            }
        }
    }

    let today = chrono::Utc::now()
        .with_timezone(&project.timezone)
        .date_naive();
    let joint_states: Vec<DashboardJointState> = joints
        .into_iter()
        .map(|((drawing_no, joint_no), joint)| {
            let summary = wms_core::derive_flow_states(&joint.stages);
            DashboardJointState {
                drawing_no,
                joint_no,
                piece_mark_no: joint.piece_mark_no,
                stages: joint.stages,
                last_activity: joint.last_activity,
                summary,
            }
        })
        .collect();

    let not_started = joint_states
        .iter()
        .filter(|joint| joint.stages.is_empty())
        .count() as i64;
    let done = joint_states
        .iter()
        .filter(|joint| joint.summary.all_passed)
        .count() as i64;
    let failures = joint_states
        .iter()
        .filter(|joint| joint.summary.any_failed)
        .collect::<Vec<_>>();
    let stalled = joint_states
        .iter()
        .filter(|joint| {
            !joint.stages.is_empty()
                && !joint.summary.all_passed
                && !joint.summary.any_failed
                && is_stalled(joint.last_activity, today)
        })
        .collect::<Vec<_>>();

    let stage_counts = wms_contract::JointStage::ALL
        .into_iter()
        .map(|stage| {
            let passed = joint_states
                .iter()
                .filter(|joint| {
                    joint.stages.iter().any(|state| {
                        state.stage == stage
                            && (state.status == wms_contract::JointStageStatus::Passed
                                || (!wms_core::judged(stage)
                                    && state.status == wms_contract::JointStageStatus::Submitted))
                    })
                })
                .count() as i64;
            let failed = joint_states
                .iter()
                .filter(|joint| {
                    joint.stages.iter().any(|state| {
                        state.stage == stage
                            && state.status == wms_contract::JointStageStatus::Failed
                    })
                })
                .count() as i64;
            let current = joint_states
                .iter()
                .filter(|joint| {
                    !joint.stages.is_empty() && joint.summary.current_stage == Some(stage)
                })
                .count() as i64;
            serde_json::json!({ "stage": stage, "passed": passed, "failed": failed, "current": current })
        })
        .collect::<Vec<_>>();

    // Alerts are COMPANY-wide: certificate and task have no project_id. The count
    // matches the certificate standing expression above, including the expiry day.
    let alerts = crate::db::query(
        "SELECT
            count(*) FILTER (
                WHERE superseded_by IS NULL AND valid_until < $1
            ) AS certificates_expired,
            count(*) FILTER (
                WHERE superseded_by IS NULL AND valid_until >= $1 AND valid_until <= $1 + $2
            ) AS certificates_expiring_soon,
            count(*) FILTER (
                WHERE status = 'Open' AND due_date IS NOT NULL AND due_date < $1
            ) AS tasks_overdue,
            count(*) FILTER (WHERE status = 'Open') AS tasks_open
         FROM (
             SELECT superseded_by, valid_until, NULL::text AS status, NULL::date AS due_date
             FROM certificate WHERE org_id = $3 AND deleted_at IS NULL
             UNION ALL
             SELECT NULL::bigint, NULL::date, status, due_date
             FROM task WHERE org_id = $3 AND deleted_at IS NULL
         ) alert_rows",
    )
    .bind(today)
    .bind(30)
    .bind(user.org_id)
    .fetch_one(&state.pool)
    .await?;

    let total_joints = joint_states.len() as i64;
    Ok(Json(serde_json::json!({
        "projectCode": project.code,
        "projectName": name,
        "client": client,
        "location": location,
        "today": today,
        "generatedAtUtc": chrono::Utc::now(),
        "pipeline": {
            "totalJoints": total_joints,
            "notStarted": not_started,
            "inProgress": total_joints - not_started - done,
            "done": done,
            "unresolvedFailures": failures.len(),
            "stalled": stalled.len(),
            "stages": stage_counts,
            "stalledJoints": preview_stalled(&stalled, today),
            "unresolvedFailureJoints": preview_failures(&failures, today),
        },
        "alerts": {
            "certificatesExpired": alerts.get::<i64, _>("certificates_expired"),
            "certificatesExpiringSoon": alerts.get::<i64, _>("certificates_expiring_soon"),
            "expiringSoonDays": 30,
            "tasksOverdue": alerts.get::<i64, _>("tasks_overdue"),
            "tasksOpen": alerts.get::<i64, _>("tasks_open"),
        },
    })))
}

pub(super) struct DashboardJoint {
    piece_mark_no: Option<String>,
    stages: Vec<wms_contract::JointStageStateDto>,
    last_activity: Option<chrono::NaiveDate>,
}

pub(super) struct DashboardJointState {
    drawing_no: String,
    joint_no: String,
    piece_mark_no: Option<String>,
    stages: Vec<wms_contract::JointStageStateDto>,
    last_activity: Option<chrono::NaiveDate>,
    summary: wms_core::JointFlow,
}

pub(super) fn is_stalled(last: Option<chrono::NaiveDate>, today: chrono::NaiveDate) -> bool {
    last.is_some_and(|date| (today - date).num_days() >= 7)
}

pub(super) fn days_idle(last: Option<chrono::NaiveDate>, today: chrono::NaiveDate) -> Option<i64> {
    last.map(|date| (today - date).num_days().max(0))
}

pub(super) fn preview_stalled(
    joints: &[&DashboardJointState],
    today: chrono::NaiveDate,
) -> Vec<serde_json::Value> {
    let mut joints = joints.to_vec();
    joints.sort_by(|left, right| {
        left.last_activity
            .unwrap_or(chrono::NaiveDate::MAX)
            .cmp(&right.last_activity.unwrap_or(chrono::NaiveDate::MAX))
            .then_with(|| {
                left.drawing_no
                    .to_lowercase()
                    .cmp(&right.drawing_no.to_lowercase())
            })
            .then_with(|| {
                left.joint_no
                    .to_lowercase()
                    .cmp(&right.joint_no.to_lowercase())
            })
    });
    joints
        .into_iter()
        .take(10)
        .map(|joint| {
            serde_json::json!({
                "weldMapDrawingNo": joint.drawing_no,
                "jointNo": joint.joint_no,
                "pieceMarkNo": joint.piece_mark_no,
                "stage": joint.summary.current_stage,
                "status": Option::<String>::None,
                "lastActivityDate": joint.last_activity,
                "daysIdle": days_idle(joint.last_activity, today),
                "notes": Option::<String>::None,
            })
        })
        .collect()
}

pub(super) fn preview_failures(
    joints: &[&DashboardJointState],
    today: chrono::NaiveDate,
) -> Vec<serde_json::Value> {
    let mut joints = joints.to_vec();
    joints.sort_by(|left, right| {
        left.last_activity
            .unwrap_or(chrono::NaiveDate::MAX)
            .cmp(&right.last_activity.unwrap_or(chrono::NaiveDate::MAX))
            .then_with(|| {
                left.drawing_no
                    .to_lowercase()
                    .cmp(&right.drawing_no.to_lowercase())
            })
            .then_with(|| {
                left.joint_no
                    .to_lowercase()
                    .cmp(&right.joint_no.to_lowercase())
            })
    });
    joints
        .into_iter()
        .take(10)
        .map(|joint| {
            let failed = joint
                .stages
                .iter()
                .find(|state| state.status == wms_contract::JointStageStatus::Failed);
            serde_json::json!({
                "weldMapDrawingNo": joint.drawing_no,
                "jointNo": joint.joint_no,
                "pieceMarkNo": joint.piece_mark_no,
                "stage": failed.map(|state| state.stage).or(joint.summary.current_stage),
                "status": failed.map(|state| state.status),
                "lastActivityDate": joint.last_activity,
                "daysIdle": days_idle(joint.last_activity, today),
                "notes": failed.and_then(|state| state.notes.clone()),
            })
        })
        .collect()
}
