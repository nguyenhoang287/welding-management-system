//! The read-only Weld Summary roll-up.
//!
//! <para>One row per weld-map joint: identity, the derived seven-step pipeline
//! picture and the QC evidence summary. Nothing here is a second source of
//! truth — the pipeline fields come from the same `wms_core::derive_flow` the
//! Production screen uses, and the evidence fields are read straight from the
//! QC tables. The queries are per PROJECT, not per row: a workshop with four
//! thousand joints must not pay four thousand round trips.</para>

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, OnceLock};

use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::Deserialize;
use wms_contract::{
    JointStage, JointStageStateDto, JointStageStatus, WeldSummaryMethodDto, WeldSummaryRowDto,
};

use crate::db::{PgPool, Row};
use crate::error::ApiResult;
use crate::materials::ProjectRef;

#[derive(Debug, Deserialize)]
pub struct SummaryQuery {
    #[serde(rename = "drawingNo", default)]
    pub drawing_no: Option<String>,
    #[serde(default)]
    pub holder: Option<String>,
    #[serde(default)]
    pub stage: Option<String>,
    #[serde(default)]
    pub q: Option<String>,
    #[serde(default)]
    pub page: Option<i32>,
    #[serde(rename = "pageSize", default)]
    pub page_size: Option<i32>,
}

impl SummaryQuery {
    fn page(&self) -> usize {
        self.page.unwrap_or(1).max(1) as usize
    }

    fn size(&self) -> usize {
        let size = self.page_size.unwrap_or(200);
        // 0 means "no limit", as on every other list; negative keeps the default.
        if size < 0 {
            200
        } else {
            size.min(1000) as usize
        }
    }
}

#[derive(Debug)]
struct InspectionRow {
    method: String,
    result: Option<String>,
    report_no: Option<String>,
}

#[derive(Debug)]
struct StageEvent {
    id: i64,
    stage: JointStage,
    status: JointStageStatus,
    event_date: Option<NaiveDate>,
}

#[derive(Debug)]
struct Joint {
    drawing_no: String,
    joint_no: String,
    piece_mark_no: Option<String>,
    weld_type: Option<String>,
    wps_no: Option<String>,
    length_weld: Option<String>,
    thickness_weld: Option<String>,
    inspection_level: Option<String>,
    requirements: Vec<wms_core::quality::NdtRequirement>,
    /// LAM is a UT lamination check: the UT accept is the examination and the
    /// Lamination report document is the deliverable. Both gate completion,
    /// exactly like the Data Control grid and the QC summary.
    lamination_required: bool,
    lamination_report_present: bool,
    events: Vec<StageEvent>,
    inspections: Vec<InspectionRow>,
    open_holds: i32,
}

fn status(value: &str) -> JointStageStatus {
    match value {
        "Submitted" => JointStageStatus::Submitted,
        "Passed" => JointStageStatus::Passed,
        _ => JointStageStatus::Failed,
    }
}

/// Required methods come from the numeric projection through the SAME pure rule
/// as Data Control and the QC summary. It returns inspection methods (LAM
/// closes on UT), so a PAUT requirement now counts as evidence instead of being
/// dropped as an unknown method.
fn required_methods(joint: &Joint) -> Vec<String> {
    wms_core::quality::required_methods(&joint.requirements)
}

async fn load(pool: &PgPool, project_id: i64) -> ApiResult<BTreeMap<(String, String), Joint>> {
    let mut joints: BTreeMap<(String, String), Joint> = BTreeMap::new();

    let rows = crate::db::query(
        "SELECT DISTINCT ON (m.weld_map_drawing_no, m.joint_no)
                m.weld_map_drawing_no, m.joint_no, m.piece_mark_no, m.weld_type, m.wps_no,
                m.length_weld, m.thickness_weld, m.inspection_level
         FROM weld_map_row m
         WHERE m.project_id = $1 AND m.weld_map_drawing_no IS NOT NULL AND m.joint_no IS NOT NULL
         ORDER BY m.weld_map_drawing_no, m.joint_no, m.id DESC",
    )
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    for row in rows {
        let drawing_no: String = row.get("weld_map_drawing_no");
        let joint_no: String = row.get("joint_no");
        joints.insert(
            (drawing_no.clone(), joint_no.clone()),
            Joint {
                drawing_no,
                joint_no,
                piece_mark_no: row.get("piece_mark_no"),
                weld_type: row.get("weld_type"),
                wps_no: row.get("wps_no"),
                length_weld: row.get("length_weld"),
                thickness_weld: row.get("thickness_weld"),
                inspection_level: row.get("inspection_level"),
                requirements: Vec::new(),
                lamination_required: false,
                lamination_report_present: false,
                events: Vec::new(),
                inspections: Vec::new(),
                open_holds: 0,
            },
        );
    }

    let rows = crate::db::query(
        "SELECT r.method, r.percent, r.needs_review,
                j.weld_map_drawing_no, j.joint_no
         FROM joint_ndt_requirement r
         JOIN joint j ON j.id = r.joint_id
         WHERE r.project_id = $1
         ORDER BY j.weld_map_drawing_no, j.joint_no, r.method",
    )
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    for row in rows {
        let drawing_no: String = row.get("weld_map_drawing_no");
        let joint_no: String = row.get("joint_no");
        if let Some(joint) = joints.get_mut(&(drawing_no, joint_no)) {
            joint.requirements.push(wms_core::quality::NdtRequirement {
                method: row.get("method"),
                percent: row.get("percent"),
                needs_review: row.get("needs_review"),
            });
        }
    }
    for joint in joints.values_mut() {
        joint.lamination_required = joint.requirements.iter().any(|requirement| {
            requirement.method == "LAM"
                && !requirement.needs_review
                && requirement
                    .percent
                    .is_some_and(|percent| percent > Decimal::ZERO)
        });
    }

    // The customer's Lamination report document is the deliverable half of the
    // UT lamination check; a joint that requires LAM is not complete without it.
    let rows = crate::db::query(
        "SELECT DISTINCT l.weld_map_drawing_no, l.joint_no
         FROM report_document_joint l
         JOIN report_document d ON d.id = l.report_id
         WHERE l.project_id = $1 AND d.kind = 'Lamination'
           AND d.report_no IS NOT NULL AND btrim(d.report_no) <> ''",
    )
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    for row in rows {
        let drawing_no: String = row.get("weld_map_drawing_no");
        let joint_no: String = row.get("joint_no");
        if let Some(joint) = joints.get_mut(&(drawing_no, joint_no)) {
            joint.lamination_report_present = true;
        }
    }

    let rows = crate::db::query(
        "SELECT weld_map_drawing_no, joint_no, id, stage, status, event_date
         FROM joint_stage_event WHERE project_id = $1 ORDER BY id",
    )
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    for row in rows {
        let drawing_no: String = row.get("weld_map_drawing_no");
        let joint_no: String = row.get("joint_no");
        let stage: String = row.get("stage");
        let Some(stage) = JointStage::parse(&stage) else {
            continue;
        };
        let status_text: String = row.get("status");
        if let Some(joint) = joints.get_mut(&(drawing_no, joint_no)) {
            joint.events.push(StageEvent {
                id: row.get("id"),
                stage,
                status: status(&status_text),
                event_date: row.get("event_date"),
            });
        }
    }

    let rows = crate::db::query(
        "SELECT i.weld_map_drawing_no, i.joint_no, i.method, r.result, r.report_no
         FROM qc_inspection i
         LEFT JOIN qc_inspection_effective_result r ON r.id = i.result_inspection_id
         WHERE i.project_id = $1 ORDER BY i.id",
    )
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    for row in rows {
        let drawing_no: String = row.get("weld_map_drawing_no");
        let joint_no: String = row.get("joint_no");
        if let Some(joint) = joints.get_mut(&(drawing_no, joint_no)) {
            joint.inspections.push(InspectionRow {
                method: row.get("method"),
                result: row.get("result"),
                report_no: row.get("report_no"),
            });
        }
    }

    let rows = crate::db::query(
        "SELECT h.weld_map_drawing_no, h.joint_no, count(*) AS n
         FROM qc_hold_event h
         LEFT JOIN qc_hold_event rel ON rel.hold_id = h.id AND rel.action = 'Release'
         WHERE h.project_id = $1 AND h.action = 'Set' AND rel.id IS NULL
           AND h.target_type = 'Joint'
         GROUP BY h.weld_map_drawing_no, h.joint_no",
    )
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    for row in rows {
        let drawing_no: String = row.get("weld_map_drawing_no");
        let joint_no: String = row.get("joint_no");
        if let Some(joint) = joints.get_mut(&(drawing_no, joint_no)) {
            // COUNT(*) is BIGINT; open_holds is an i32 on the DTO. Decode as
            // i64 and narrow explicitly instead of letting tokio-postgres panic
            // on an INT8 -> INT4 mismatch at runtime.
            joint.open_holds = row.get::<i64, _>("n") as i32;
        }
    }

    Ok(joints)
}

fn evidence(joint: &Joint) -> (Vec<WeldSummaryMethodDto>, bool) {
    let required = required_methods(joint);
    let mut methods: BTreeMap<String, WeldSummaryMethodDto> = BTreeMap::new();
    for method in &required {
        methods.insert(
            method.clone(),
            WeldSummaryMethodDto {
                method: method.clone(),
                required: true,
                complete: false,
                pending: false,
                report_no: None,
            },
        );
    }
    for inspection in &joint.inspections {
        let entry =
            methods
                .entry(inspection.method.clone())
                .or_insert_with(|| WeldSummaryMethodDto {
                    method: inspection.method.clone(),
                    required: false,
                    complete: false,
                    pending: false,
                    report_no: None,
                });
        match inspection.result.as_deref() {
            Some("Accept") => entry.complete = true,
            Some("Pending") | None => entry.pending = true,
            // Reject/Repair/Rework keep the method open until a later Accept
            // overwrites it; the QC slice owns that loop in full.
            _ => {}
        }
        if entry.report_no.is_none() {
            entry.report_no = inspection.report_no.clone();
        }
    }
    let complete = !required.is_empty()
        && required.iter().all(|method| {
            methods
                .get(method)
                .is_some_and(|entry| entry.complete && !entry.pending)
        })
        && joint.open_holds == 0
        && !(joint.lamination_required && !joint.lamination_report_present);
    (methods.into_values().collect(), complete)
}

/// Every derived row of one project, cached like the QC read model.
///
/// <para>Deriving a row means re-reading six project-wide queries and running
/// the pipeline rule once per joint. Filters run AFTER derivation (a `holder`
/// or `stage` filter means exactly what the Production board means), so
/// without a cache every page turn and every different filter re-derived the
/// whole project. The entries carry the write generation, so any successful
/// write drops them at the same instant it drops the QC cache.</para>
type DerivedCache = Mutex<BTreeMap<i64, (u64, Arc<Vec<WeldSummaryRowDto>>)>>;

static DERIVED_CACHE: OnceLock<DerivedCache> = OnceLock::new();

fn derived_cache() -> &'static DerivedCache {
    DERIVED_CACHE.get_or_init(|| Mutex::new(BTreeMap::new()))
}

async fn derived_rows(
    pool: &PgPool,
    project: &ProjectRef,
) -> ApiResult<Arc<Vec<WeldSummaryRowDto>>> {
    crate::qc_data::register_project_code(project.id, &project.code);
    let generation = crate::qc_data::generation_for(project.id);
    if let Ok(guard) = derived_cache().lock()
        && let Some((stored, rows)) = guard.get(&project.id)
        && *stored == generation
    {
        return Ok(Arc::clone(rows));
    }
    let joints = load(pool, project.id).await?;
    let rows = Arc::new(derive_all(joints));
    // Only publish when no write invalidated this project while we were loading.
    if crate::qc_data::generation_for(project.id) == generation
        && let Ok(mut guard) = derived_cache().lock()
    {
        guard.insert(project.id, (generation, Arc::clone(&rows)));
    }
    Ok(rows)
}

/// All matching rows, unpaginated. The report needs every joint, not the
/// first page; a signed fabrication record must not silently stop at 200 rows.
async fn collect(
    pool: &PgPool,
    project: &ProjectRef,
    query: &SummaryQuery,
) -> ApiResult<Vec<WeldSummaryRowDto>> {
    let all = derived_rows(pool, project).await?;
    let drawing = query
        .drawing_no
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| value.to_ascii_lowercase());
    let search = query
        .q
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| value.to_ascii_lowercase());
    let holder = query
        .holder
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| value.to_ascii_lowercase());
    let stage = query
        .stage
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());

    let mut items: Vec<WeldSummaryRowDto> = Vec::new();
    for row in all.iter() {
        if drawing
            .as_ref()
            .is_some_and(|value| !row.weld_map_drawing_no.to_ascii_lowercase().contains(value))
        {
            continue;
        }
        if search.as_ref().is_some_and(|value| {
            !row.weld_map_drawing_no.to_ascii_lowercase().contains(value)
                && !row.joint_no.to_ascii_lowercase().contains(value)
                && !row
                    .wps_no
                    .as_deref()
                    .is_some_and(|wps| wps.to_ascii_lowercase().contains(value))
        }) {
            continue;
        }
        let holder_text = row.holder.map(|owner| match owner {
            wms_contract::StageHolder::Construction => "construction",
            wms_contract::StageHolder::Qc => "qc",
        });
        if holder
            .as_ref()
            .is_some_and(|value| holder_text != Some(value.as_str()))
        {
            continue;
        }
        if stage.is_some_and(|value| {
            row.current_stage
                .map(|stage| !stage.label().eq_ignore_ascii_case(value))
                .unwrap_or(true)
        }) {
            continue;
        }
        items.push(row.clone());
    }
    Ok(items)
}

/// Derive every row of a project, unfiltered and in catalogue order.
fn derive_all(joints: BTreeMap<(String, String), Joint>) -> Vec<WeldSummaryRowDto> {
    let mut items: Vec<WeldSummaryRowDto> = Vec::new();
    for joint in joints.into_values() {
        let ledger: Vec<(i64, JointStage, JointStageStatus)> = joint
            .events
            .iter()
            .map(|event| (event.id, event.stage, event.status))
            .collect();
        let flow = wms_core::derive_flow(&ledger);

        let mut latest: BTreeMap<JointStage, &StageEvent> = BTreeMap::new();
        let mut last_activity: Option<NaiveDate> = None;
        for event in &joint.events {
            latest.insert(event.stage, event);
            if let Some(date) = event.event_date {
                last_activity = Some(last_activity.map_or(date, |old| old.max(date)));
            }
        }
        let stages: Vec<JointStageStateDto> = JointStage::ALL
            .into_iter()
            .filter_map(|stage| {
                let event = latest.get(&stage)?;
                Some(JointStageStateDto {
                    stage,
                    status: event.status,
                    last_event_id: Some(event.id),
                    event_date: event.event_date,
                    welder_name: None,
                    notes: None,
                })
            })
            .collect();
        let (qc_methods, qc_complete) = evidence(&joint);

        items.push(WeldSummaryRowDto {
            weld_map_drawing_no: joint.drawing_no,
            joint_no: joint.joint_no,
            piece_mark_no: joint.piece_mark_no,
            weld_type: joint.weld_type,
            wps_no: joint.wps_no,
            length_weld: joint.length_weld,
            thickness_weld: joint.thickness_weld,
            inspection_level: joint.inspection_level,
            stages,
            current_stage: flow.current_stage,
            holder: flow.holder.map(Into::into),
            rework: flow.rework,
            all_passed: flow.all_passed,
            any_failed: flow.any_failed,
            last_activity_date: last_activity,
            last_recorded_at: None,
            qc_methods,
            qc_complete,
            open_hold_count: joint.open_holds,
        });
    }
    items
}

/// The Weld Summary page. Filters run AFTER derivation so `holder` and
/// `stage` mean exactly what the Production board means.
pub async fn list(
    pool: &PgPool,
    project: &ProjectRef,
    query: &SummaryQuery,
) -> ApiResult<crate::routes::PagedBody<WeldSummaryRowDto>> {
    let all = collect(pool, project, query).await?;
    let total = all.len() as i64;
    let items = if query.size() == 0 {
        all
    } else {
        let start = (query.page() - 1) * query.size();
        all.into_iter().skip(start).take(query.size()).collect()
    };
    Ok(crate::routes::PagedBody::new(
        items,
        total,
        query.page() as i32,
        query.size() as i32,
    ))
}

/// Every matching row for the report, in the same order as the screen.
pub async fn report_rows(
    pool: &PgPool,
    project: &ProjectRef,
    query: &SummaryQuery,
) -> ApiResult<Vec<WeldSummaryRowDto>> {
    collect(pool, project, query).await
}

/// The Vietnamese Weld Summary report: identity, the derived pipeline picture
/// and the QC roll-up in one structured document.
pub fn report_data(
    project: &ProjectRef,
    rows: &[WeldSummaryRowDto],
    drawing_filter: Option<&str>,
    holder_filter: Option<&str>,
) -> wms_file::ReportData {
    use wms_contract::StageHolder;
    use wms_file::{ReportCell, ReportColumn};

    let headings = [
        "Bản vẽ",
        "Mối hàn",
        "Piece mark",
        "WPS",
        "Bước hiện tại",
        "Người giữ",
        "Cắt",
        "Đo trước hàn",
        "Ráp kiểm",
        "Hàn",
        "Visual",
        "NDT",
        "Đo sau hàn",
        "QC",
        "Hold",
    ];
    let widths = [
        2.2, 1.4, 2.0, 1.6, 2.2, 1.8, 1.8, 2.0, 1.8, 1.8, 1.8, 1.8, 2.0, 1.4, 1.0,
    ];
    let mut data = wms_file::ReportData::new(
        "TỔNG HỢP MỐI HÀN",
        &project.code,
        &project.name,
        chrono::Utc::now(),
    )
    .sheet_name("Tong hop moi han")
    .columns(
        headings
            .into_iter()
            .enumerate()
            .map(|(index, heading)| ReportColumn::new(heading).width(widths[index]).centered()),
    );
    if let Some(drawing) = drawing_filter.filter(|value| !value.trim().is_empty()) {
        data = data.filter("Bản vẽ", drawing);
    }
    if let Some(holder) = holder_filter.filter(|value| !value.trim().is_empty()) {
        data = data.filter("Người giữ", holder);
    }
    for row in rows {
        let verdict = |stage: JointStage| -> String {
            row.stages
                .iter()
                .find(|state| state.stage == stage)
                .map(|state| match state.status {
                    wms_contract::JointStageStatus::Submitted => "Chờ QC".to_string(),
                    wms_contract::JointStageStatus::Passed => "Đạt".to_string(),
                    wms_contract::JointStageStatus::Failed => "Hỏng".to_string(),
                })
                .unwrap_or_else(|| "—".to_string())
        };
        let holder = match row.holder {
            Some(StageHolder::Construction) => "Construction",
            Some(StageHolder::Qc) => "QC",
            None => "Xong",
        };
        let current = row
            .current_stage
            .map(crate::production_report::stage_label)
            .unwrap_or("Xong");
        let current_cell = if row.any_failed {
            ReportCell::failure(current)
        } else {
            current.into()
        };
        data = data.row(vec![
            row.weld_map_drawing_no.clone().into(),
            row.joint_no.clone().into(),
            row.piece_mark_no.clone().unwrap_or_default().into(),
            row.wps_no.clone().unwrap_or_default().into(),
            current_cell,
            holder.into(),
            verdict(JointStage::Cutting).into(),
            verdict(JointStage::Dimension).into(),
            verdict(JointStage::FitUp).into(),
            verdict(JointStage::Welding).into(),
            verdict(JointStage::Visual).into(),
            verdict(JointStage::NDT).into(),
            verdict(JointStage::DimensionAfterWelding).into(),
            (if row.qc_complete {
                "Đầy đủ"
            } else {
                "Chưa đủ"
            })
            .into(),
            row.open_hold_count.to_string().into(),
        ]);
    }
    data
}
