//! The client-facing production report assembled from the same joint read model
//! as the Production screen.
//!
//! <para>Stage state is derived, never stored: the newest event per stage feeds
//! the shared `wms_core::summarize_states` rule. The report covers every matching
//! joint (the API's `pageSize=0` escape), because a signed fabrication record must
//! not silently stop at the first page.</para>

use std::collections::BTreeMap;

use chrono::{DateTime, NaiveDate, Utc};
use wms_contract::{JointProductionDto, JointStage, JointStageStateDto, JointStageStatus};

use crate::db::{PgPool, Row};
use crate::error::ApiResult;
use crate::materials::ProjectRef;

#[derive(Debug, Clone)]
pub struct ExportQuery {
    pub drawing_no: Option<String>,
    pub joint_no: Option<String>,
    pub stage: Option<JointStage>,
}

#[derive(Debug, Clone)]
pub struct StageCell {
    pub stage: JointStage,
    pub event_date: Option<NaiveDate>,
    pub status: Option<JointStageStatus>,
}

#[derive(Debug, Clone)]
pub struct ReportRow {
    pub weld_map_drawing_no: String,
    pub joint_no: String,
    pub piece_mark_no: Option<String>,
    pub weld_type: Option<String>,
    pub wps_no: Option<String>,
    pub standing: String,
    pub any_failed: bool,
    pub stages: Vec<StageCell>,
}

#[derive(Debug, Clone)]
pub struct Report {
    pub project_code: String,
    pub project_name: String,
    pub client: Option<String>,
    pub generated_at_utc: DateTime<Utc>,
    pub drawing_filter: Option<String>,
    pub stage_filter: Option<JointStage>,
    pub rows: Vec<ReportRow>,
}

pub fn stage_label(stage: JointStage) -> &'static str {
    match stage {
        JointStage::Cutting => "Cắt",
        JointStage::Dimension => "Đo kích thước",
        JointStage::FitUp => "Ráp kiểm",
        JointStage::Welding => "Hàn",
        JointStage::Visual => "Kiểm tra ngoại quan",
        JointStage::NDT => "NDT",
        JointStage::DimensionAfterWelding => "Đo sau khi hàn",
    }
}

pub fn cell_text(cell: &StageCell) -> String {
    let Some(date) = cell.event_date else {
        return "—".to_string();
    };
    match cell.status {
        Some(JointStageStatus::Submitted) => format!("Chờ QC {}", date.format("%d-%m-%Y")),
        Some(JointStageStatus::Passed) => format!("Đạt {}", date.format("%d-%m-%Y")),
        Some(JointStageStatus::Failed) => format!("Hỏng {}", date.format("%d-%m-%Y")),
        None => "—".to_string(),
    }
}

impl Report {
    pub fn file_stem(&self) -> String {
        format!(
            "WMS-JointProduction-{}-{}",
            self.project_code,
            self.generated_at_utc.format("%Y%m%d-%H%M")
        )
    }
}

fn clean(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

fn report_row(joint: JointProductionDto) -> ReportRow {
    let flow = wms_core::derive_flow_states(&joint.stages);
    let by_stage: BTreeMap<JointStage, &JointStageStateDto> = joint
        .stages
        .iter()
        .map(|state| (state.stage, state))
        .collect();
    let stages = JointStage::ALL
        .into_iter()
        .map(|stage| StageCell {
            stage,
            event_date: by_stage.get(&stage).and_then(|state| state.event_date),
            status: by_stage.get(&stage).map(|state| state.status),
        })
        .collect();
    let standing = flow
        .current_stage
        .map(|stage| format!("Đang ở: {}", stage_label(stage)))
        .unwrap_or_else(|| "Hoàn thành".to_string());
    ReportRow {
        weld_map_drawing_no: joint.weld_map_drawing_no,
        joint_no: joint.joint_no,
        piece_mark_no: joint.piece_mark_no,
        weld_type: joint.weld_type,
        wps_no: joint.wps_no,
        standing,
        any_failed: flow.any_failed,
        stages,
    }
}

/// Load every matching joint in one read. The stage filter mirrors the reference
/// repository: a joint matches when that stage has at least one event, regardless
/// of its verdict; `q` searches drawing/joint/WPS.
#[allow(clippy::too_many_arguments)]
pub async fn build(
    pool: &PgPool,
    project: &ProjectRef,
    query: &ExportQuery,
    q: Option<&str>,
) -> ApiResult<Report> {
    let rows = crate::db::query(
        "WITH joint AS (
             SELECT DISTINCT ON (m.weld_map_drawing_no, m.joint_no)
                    m.weld_map_drawing_no, m.joint_no, m.piece_mark_no, m.weld_type,
                    m.wps_no, m.inspection_level, m.id
             FROM weld_map_row m
             WHERE m.project_id = $1
               AND m.weld_map_drawing_no IS NOT NULL AND m.joint_no IS NOT NULL
               AND ($2::citext IS NULL OR m.weld_map_drawing_no = $2::citext)
               AND ($3::citext IS NULL OR m.joint_no = $3::citext)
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
         WHERE ($4::text IS NULL OR EXISTS (
                   SELECT 1 FROM ev matched
                   WHERE matched.weld_map_drawing_no = j.weld_map_drawing_no
                     AND matched.joint_no = j.joint_no AND matched.stage = $4
               ))
           AND ($5::text IS NULL OR j.weld_map_drawing_no ILIKE $5
                OR j.joint_no ILIKE $5 OR COALESCE(j.wps_no, '') ILIKE $5)
         ORDER BY j.weld_map_drawing_no, j.joint_no, e.stage",
    )
    .bind(project.id)
    .bind(query.drawing_no.as_deref())
    .bind(query.joint_no.as_deref())
    .bind(query.stage.map(JointStage::label))
    .bind(q.map(|value| format!("%{value}%")))
    .fetch_all(pool)
    .await?;

    let mut joints: BTreeMap<(String, String), JointProductionDto> = BTreeMap::new();
    let mut last_recorded: BTreeMap<(String, String), Option<DateTime<Utc>>> = BTreeMap::new();
    for row in rows {
        let drawing_no: String = row.get("weld_map_drawing_no");
        let joint_no: String = row.get("joint_no");
        let key = (drawing_no, joint_no);
        let joint = joints
            .entry(key.clone())
            .or_insert_with(|| JointProductionDto {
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
            let Some(stage) = JointStage::parse(&stage) else {
                continue;
            };
            let status: String = row.get("status");
            let event_date: Option<NaiveDate> = row.get("event_date");
            joint.stages.push(JointStageStateDto {
                stage,
                status: match status.as_str() {
                    "Submitted" => JointStageStatus::Submitted,
                    "Passed" => JointStageStatus::Passed,
                    _ => JointStageStatus::Failed,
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
            let recorded: Option<DateTime<Utc>> = row.get("created_at");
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
    Ok(Report {
        project_code: project.code.clone(),
        project_name: project.name.clone(),
        client: clean(Some(&project.client)),
        generated_at_utc: Utc::now(),
        drawing_filter: query.drawing_no.clone(),
        stage_filter: query.stage,
        rows: items.into_iter().map(report_row).collect(),
    })
}

/// The import-shaped stage sheet. Real rows prefill only the natural key;
/// template=true carries one example. Verdicts are never copied into a sheet
/// whose purpose is to append genuinely new facts.
pub async fn stage_sheet(
    pool: &PgPool,
    project: &ProjectRef,
    template: bool,
) -> ApiResult<wms_core::imports::Grid> {
    let mut rows = vec![wms_core::imports::GridRow {
        source_row: 1,
        cells: vec![
            Some("Weld map drawing".into()),
            Some("Joint no".into()),
            Some("Stage".into()),
            Some("Result".into()),
            Some("Event date".into()),
            Some("Welder".into()),
            Some("Notes".into()),
        ],
    }];
    if template {
        rows.push(wms_core::imports::GridRow {
            source_row: 2,
            cells: vec![
                Some("D-101".into()),
                Some("J-01".into()),
                Some("Welding".into()),
                Some("Passed".into()),
                Some("2026-01-15".into()),
                None,
                Some("One verdict per row".into()),
            ],
        });
    } else {
        let found = crate::db::query(
            "SELECT DISTINCT ON (m.weld_map_drawing_no, m.joint_no)
                    m.weld_map_drawing_no, m.joint_no
             FROM weld_map_row m
             WHERE m.project_id = $1
               AND m.weld_map_drawing_no IS NOT NULL AND m.joint_no IS NOT NULL
             ORDER BY m.weld_map_drawing_no, m.joint_no, m.id DESC",
        )
        .bind(project.id)
        .fetch_all(pool)
        .await?;
        for (index, row) in found.iter().enumerate() {
            rows.push(wms_core::imports::GridRow {
                source_row: index + 2,
                cells: vec![
                    row.get::<Option<String>, _>("weld_map_drawing_no"),
                    row.get::<Option<String>, _>("joint_no"),
                    None,
                    None,
                    None,
                    None,
                    None,
                ],
            });
        }
    }
    Ok(wms_core::imports::Grid {
        sheet_name: "Stages".into(),
        rows,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stage_cells_keep_the_vietnamese_report_vocabulary() {
        let passed = StageCell {
            stage: JointStage::Welding,
            event_date: Some(NaiveDate::from_ymd_opt(2026, 11, 29).unwrap()),
            status: Some(JointStageStatus::Passed),
        };
        let failed = StageCell {
            status: Some(JointStageStatus::Failed),
            ..passed.clone()
        };
        assert_eq!(stage_label(JointStage::FitUp), "Ráp kiểm");
        assert_eq!(cell_text(&passed), "Đạt 29-11-2026");
        assert_eq!(cell_text(&failed), "Hỏng 29-11-2026");
        assert_eq!(
            cell_text(&StageCell {
                event_date: None,
                status: None,
                ..passed
            }),
            "—"
        );
    }
}
