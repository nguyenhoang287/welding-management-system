//! Production stage-sheet import.
//!
//! <para>The sheet is the evening's paperwork: every line is an append-only fact.
//! Values are validated in file order because an earlier verdict changes the
//! joint's derived stage. A verdict already present in the ledger is refused as
//! a probable re-send — append-only has no version column to undo a duplicate.</para>

use serde_json::json;

use crate::db::{PgConnection, PgPool, Row};
use crate::error::{ApiError, ApiResult};
use wms_contract::{JointStage, JointStageStateDto};
use wms_core::imports::stage_import::StageImportParseResult;
use wms_core::{JointStageSummary, can_record, derive_flow_states};

fn refused(message: &str) -> ApiError {
    ApiError::import_failed(message, std::collections::BTreeMap::new())
}

async fn joint_exists(
    tx: &mut PgConnection,
    project_id: i64,
    drawing: &str,
    joint: &str,
) -> ApiResult<bool> {
    Ok(crate::db::query_scalar::<_, i64>(
        "SELECT count(*) FROM weld_map_row
         WHERE project_id = $1 AND weld_map_drawing_no = $2::citext AND joint_no = $3::citext",
    )
    .bind(project_id)
    .bind(drawing)
    .bind(joint)
    .fetch_one(tx)
    .await?
        > 0)
}

async fn derived_states(
    tx: &mut PgConnection,
    project_id: i64,
    drawing: &str,
    joint: &str,
) -> ApiResult<Vec<JointStageStateDto>> {
    let rows = crate::db::query(
        "SELECT DISTINCT ON (stage) id, stage, status, event_date, notes, created_at
         FROM joint_stage_event
         WHERE project_id = $1 AND weld_map_drawing_no = $2::citext AND joint_no = $3::citext
         ORDER BY stage, id DESC",
    )
    .bind(project_id)
    .bind(drawing)
    .bind(joint)
    .fetch_all(tx)
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|row| {
            let stage: String = row.get("stage");
            let status: String = row.get("status");
            Some(JointStageStateDto {
                stage: JointStage::parse(&stage)?,
                status: match status.as_str() {
                    "Submitted" => wms_contract::JointStageStatus::Submitted,
                    "Passed" => wms_contract::JointStageStatus::Passed,
                    _ => wms_contract::JointStageStatus::Failed,
                },
                last_event_id: row.get("id"),
                event_date: row.get("event_date"),
                welder_name: None,
                notes: row.get("notes"),
            })
        })
        .collect())
}

/// One validated stage row waiting for the chunked insert.
type PendingStageRow = (
    String,
    String,
    String,
    String,
    chrono::NaiveDate,
    Option<i64>,
    Option<String>,
);

pub async fn import_stages(
    pool: &PgPool,
    project: &crate::materials::ProjectRef,
    source_name: &str,
    parsed: &StageImportParseResult,
    user: &crate::auth::CurrentUser,
) -> ApiResult<serde_json::Value> {
    if let Some(error) = &parsed.error {
        return Err(refused(error));
    }
    if !parsed.issues.is_empty() {
        let mut rows = std::collections::BTreeMap::<String, String>::new();
        for issue in &parsed.issues {
            let messages = rows.entry(issue.source_row.to_string()).or_default();
            if !messages.is_empty() {
                messages.push(' ');
            }
            messages.push_str(&issue.message);
        }
        return Err(ApiError::import_failed(
            "The workbook was refused; fix the named rows and import again.",
            rows,
        ));
    }
    if parsed.rows.is_empty() {
        return Err(refused("The workbook has no stage rows."));
    }

    let mut tx = pool.begin().await?;
    let operation_id = crate::materials::new_operation_id();
    let _ = &operation_id;
    let mut inserted = 0i32;
    let mut pending: Vec<PendingStageRow> = Vec::new();
    let mut simulated: std::collections::BTreeMap<(String, String), Vec<JointStageStateDto>> =
        std::collections::BTreeMap::new();

    for row in &parsed.rows {
        let drawing = row.weld_map_drawing_no.trim();
        let joint = row.joint_no.trim();
        if !joint_exists(&mut tx, project.id, drawing, joint).await? {
            tx.rollback().await.ok();
            let mut rows = std::collections::BTreeMap::new();
            rows.insert(
                row.source_row.to_string(),
                format!("Joint {drawing}/{joint} is not in this project's weld map."),
            );
            return Err(ApiError::import_failed("The workbook was refused.", rows));
        }
        let event_date = row
            .event_date
            .unwrap_or_else(|| chrono::Utc::now().date_naive());
        let key = (drawing.to_ascii_lowercase(), joint.to_ascii_lowercase());
        let states = match simulated.get(&key) {
            Some(states) => states.clone(),
            None => derived_states(&mut tx, project.id, drawing, joint).await?,
        };
        let flow = derive_flow_states(&states);
        // An imported workbook keeps its existing Passed/Failed contract.
        // Use the live pipeline frontier, including Welding hand-overs.
        let summary = JointStageSummary {
            current_stage: flow.current_stage,
            all_passed: flow.all_passed,
            any_failed: flow.any_failed,
        };
        if let Err(message) = can_record(row.stage, row.status, &summary) {
            tx.rollback().await.ok();
            let mut rows = std::collections::BTreeMap::new();
            rows.insert(row.source_row.to_string(), message);
            return Err(ApiError::import_failed("The workbook was refused.", rows));
        }
        let duplicate: Option<i64> = crate::db::query_scalar(
            "SELECT id FROM joint_stage_event
             WHERE project_id = $1 AND weld_map_drawing_no = $2::citext AND joint_no = $3::citext
               AND stage = $4 AND status = $5 AND event_date = $6 LIMIT 1",
        )
        .bind(project.id)
        .bind(drawing)
        .bind(joint)
        .bind(row.stage.label())
        .bind(if row.status == wms_contract::JointStageStatus::Passed {
            "Passed"
        } else {
            "Failed"
        })
        .bind(event_date)
        .fetch_optional(&mut *tx)
        .await?;
        if duplicate.is_some() {
            tx.rollback().await.ok();
            let mut rows = std::collections::BTreeMap::new();
            rows.insert(
                row.source_row.to_string(),
                "This verdict is already in the ledger. Give a genuinely new verdict a different working date.".to_string(),
            );
            return Err(ApiError::import_failed("The workbook was refused.", rows));
        }
        let welder_id = match &row.welder_name {
            None => None,
            Some(name) => {
                let matches: Vec<i64> = {
                    let all = crate::db::query(
                        "SELECT id, name FROM welder WHERE org_id = $1 AND deleted_at IS NULL",
                    )
                    .bind(user.org_id)
                    .fetch_all(&mut *tx)
                    .await?;
                    all.into_iter()
                        .filter(|candidate| {
                            wms_core::registers::normalize_welder_name(
                                &candidate.get::<String, _>("name"),
                            ) == wms_core::registers::normalize_welder_name(name)
                        })
                        .map(|candidate| candidate.get("id"))
                        .collect()
                };
                if matches.len() != 1 {
                    tx.rollback().await.ok();
                    let mut rows = std::collections::BTreeMap::new();
                    rows.insert(
                        row.source_row.to_string(),
                        if matches.is_empty() {
                            format!("Welder '{name}' is not in the roster. Check the spelling or add the welder first.")
                        } else {
                            format!("'{name}' matches {} welders — the roster must name people unambiguously.", matches.len())
                        },
                    );
                    return Err(ApiError::import_failed("The workbook was refused.", rows));
                }
                Some(matches[0])
            }
        };
        pending.push((
            drawing.to_string(),
            joint.to_string(),
            row.stage.label().to_string(),
            if row.status == wms_contract::JointStageStatus::Passed {
                "Passed".to_string()
            } else {
                "Failed".to_string()
            },
            event_date,
            welder_id,
            row.notes.clone(),
        ));
        inserted += 1;
        let mut states = states;
        let next_event = states
            .iter()
            .filter_map(|state| state.last_event_id)
            .max()
            .unwrap_or(0)
            + 1;
        states.push(JointStageStateDto {
            stage: row.stage,
            status: row.status,
            // A later workbook row must see this event after the stored events.
            last_event_id: Some(next_event),
            event_date: Some(event_date),
            welder_name: row.welder_name.clone(),
            notes: row.notes.clone(),
        });
        simulated.insert(key, states);
    }

    // Multi-row VALUES, 200 rows per statement, still one transaction.
    for chunk in pending.chunks(200) {
        let mut sql = String::from(
            "INSERT INTO joint_stage_event
                (project_id, weld_map_drawing_no, joint_no, stage, status,
                 event_date, welder_id, notes, created_by) VALUES ",
        );
        for index in 0..chunk.len() {
            if index > 0 {
                sql.push_str(", ");
            }
            let base = index * 9 + 1;
            sql.push_str(&format!(
                "(${base}, ${}::citext, ${}::citext, ${}, ${}, ${}, ${}, ${}, ${})",
                base + 1,
                base + 2,
                base + 3,
                base + 4,
                base + 5,
                base + 6,
                base + 7,
                base + 8
            ));
        }
        let mut query = crate::db::query(&sql);
        for (drawing, joint, stage, status, event_date, welder_id, notes) in chunk {
            query = query
                .bind(project.id)
                .bind(drawing)
                .bind(joint)
                .bind(stage)
                .bind(status)
                .bind(*event_date)
                .bind(*welder_id)
                .bind(notes.as_deref())
                .bind(user.id);
        }
        query.execute(&mut *tx).await?;
    }
    crate::audit::record(
        &mut tx,
        crate::audit::AuditRecord {
            org_id: user.org_id,
            project_id: Some(project.id),
            operation_id: None,
            entity: "joint_stage_event",
            entity_id: Some("Imported"),
            action: "Imported",
            before: None,
            after: None,
            diff: json!({ "sourceName": source_name, "rows": parsed.rows.len(), "inserted": inserted }),
            actor_id: Some(user.id),
        },
    )
    .await?;
    tx.commit().await?;
    Ok(json!({
        "rowCount": parsed.rows.len(),
        "created": inserted,
        "updated": 0,
        "warnings": parsed.warnings,
    }))
}
