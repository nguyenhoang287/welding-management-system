//! The shared, project-wide read model behind QC Data Control and Weld
//! Summary.
//!
//! <para>One load answers both screens: weld-map identity/design fields, the
//! seven-step ledger, every QC inspection attempt with its result, defects,
//! NDT request headers, report documents linked to the joint, open holds and
//! the editor names. The queries are per PROJECT, not per row — a workshop
//! with four thousand joints must not pay four thousand round trips — and the
//! same facts feed the 104-column Data Control grid and the 36-column Weld
//! Summary so the two cannot disagree.</para>
//!
//! <para>This module reads only. It never derives a status the domain owns;
//! the projection modules apply the pure rules in `wms-core`.</para>

use std::collections::BTreeMap;

use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use wms_contract::{JointStage, JointStageStatus};

use crate::db::{PgPool, Row};
use crate::error::ApiResult;

/// One stage event from the append-only ledger. The newest event per stage is
/// what the pipeline rules see; this vector keeps every event in id order.
#[derive(Debug, Clone)]
pub struct StageEvent {
    pub stage: JointStage,
    pub status: JointStageStatus,
    pub event_date: Option<NaiveDate>,
    pub welder_name: Option<String>,
    pub created_at: DateTime<Utc>,
    pub created_by_name: Option<String>,
}

/// One QC inspection attempt. `result` is the current linked result; a repair
/// re-exam is a NEW inspection row, so every attempt survives in this vector.
#[derive(Debug, Clone)]
pub struct Inspection {
    pub id: i64,
    pub method: String,
    pub request_no: Option<String>,
    pub request_date: Option<NaiveDate>,
    pub request_notes: Option<String>,
    pub ndt_request_id: Option<i64>,
    pub result: Option<String>,
    pub report_no: Option<String>,
    pub inspection_date: Option<NaiveDate>,
    pub result_notes: Option<String>,
    pub inspector: Option<String>,
    pub result_created_at: Option<DateTime<Utc>>,
    pub result_created_by_name: Option<String>,
    pub created_at: DateTime<Utc>,
    pub created_by_name: Option<String>,
}

/// One defect row, tied to the inspection result that found it.
#[derive(Debug, Clone)]
pub struct Defect {
    pub id: i64,
    pub inspection_id: i64,
    pub defect_type: String,
    pub location: String,
    pub size: Option<Decimal>,
    pub length: Option<Decimal>,
    pub unit: Option<String>,
    pub notes: Option<String>,
    pub created_at: DateTime<Utc>,
    pub created_by_name: Option<String>,
}

/// The NDT request header a set of inspection lines belongs to.
#[derive(Debug, Clone)]
pub struct NdtRequest {
    pub id: i64,
    pub request_no: String,
    pub request_date: NaiveDate,
    pub issued_to: Option<String>,
    pub notes: Option<String>,
    pub created_at: DateTime<Utc>,
    pub created_by_name: Option<String>,
}

/// One report document linked to the joint (Traceability, Summary, IRN,
/// Hardness, Lamination). The link table is many-to-many: the customer's
/// workbook shows one Summary number over six joints.
#[derive(Debug, Clone)]
pub struct ReportDoc {
    pub id: i64,
    pub kind: String,
    pub report_no: String,
    pub report_date: Option<NaiveDate>,
    pub notes: Option<String>,
    pub updated_at: DateTime<Utc>,
    pub updated_by_name: Option<String>,
}

/// Everything the two projections need about one joint.
#[derive(Debug, Clone)]
pub struct JointFacts {
    pub weld_map_id: i64,
    pub version: i32,
    pub drawing_no: String,
    pub joint_no: String,
    pub facility_code: Option<String>,
    pub weld_type: Option<String>,
    pub structural_category: Option<String>,
    pub cat: Option<String>,
    pub wm_rev: Option<String>,
    pub rev: Option<String>,
    pub afc_rev: Option<String>,
    pub wm_sheet: Option<String>,
    pub afc_sheet: Option<String>,
    pub weld_location: Option<String>,
    pub drawing_location: Option<String>,
    pub weld_position: Option<String>,
    pub wps_no: Option<String>,
    pub inspection_level: Option<String>,
    pub utlam_percent: Option<String>,
    pub ut_percent: Option<String>,
    pub paut_percent: Option<String>,
    pub rt_percent: Option<String>,
    pub mt_percent: Option<String>,
    pub pt_percent: Option<String>,
    pub pwht_percent: Option<String>,
    pub length_weld: Option<String>,
    pub thickness_weld: Option<String>,
    pub size: Option<String>,
    pub length_ndt: Option<String>,
    pub lam_thickness_mm: Option<String>,
    pub consumable_lot_no: Option<String>,
    pub is_subcontractor: Option<String>,
    pub deck: Option<String>,
    pub sub_deck: Option<String>,
    pub piece_mark_no: Option<String>,
    pub piece_description: Option<String>,
    pub piece_mark_no02: Option<String>,
    pub piece_description_no02: Option<String>,
    pub updated_at: DateTime<Utc>,
    pub updated_by_name: Option<String>,
    pub events: Vec<StageEvent>,
    pub inspections: Vec<Inspection>,
    pub defects: Vec<Defect>,
    pub ndt_requests: BTreeMap<i64, NdtRequest>,
    pub reports: Vec<ReportDoc>,
    pub open_holds: i32,
}

fn stage_status(value: &str) -> JointStageStatus {
    match value {
        "Submitted" => JointStageStatus::Submitted,
        "Passed" => JointStageStatus::Passed,
        _ => JointStageStatus::Failed,
    }
}

/// Load every joint of one project and attach its events, inspections,
/// defects, report documents and open holds. All queries are project-wide.
pub async fn load(
    pool: &PgPool,
    project_id: i64,
) -> ApiResult<BTreeMap<(String, String), JointFacts>> {
    let mut joints: BTreeMap<(String, String), JointFacts> = BTreeMap::new();

    let rows = crate::db::query(
        "SELECT DISTINCT ON (m.weld_map_drawing_no, m.joint_no)
                m.id, m.version, m.weld_map_drawing_no, m.joint_no, m.facility_code,
                m.weld_type, m.structural_category, m.cat, m.wm_rev, m.rev, m.afc_rev,
                m.wm_sheet, m.afc_sheet, m.weld_location, m.drawing_location, m.weld_position,
                m.wps_no, m.inspection_level, m.utlam_percent, m.ut_percent, m.paut_percent,
                m.rt_percent, m.mt_percent, m.pt_percent, m.pwht_percent,
                m.length_weld, m.thickness_weld, m.size, m.length_ndt, m.lam_thickness_mm,
                m.consumable_lot_no, m.is_subcontractor, m.deck, m.sub_deck,
                m.piece_mark_no, m.piece_description, m.piece_mark_no02, m.piece_description_no02,
                m.updated_at, u.username AS updated_by_name
         FROM weld_map_row m
         LEFT JOIN app_user u ON u.id = m.updated_by
         WHERE m.project_id = $1
           AND m.weld_map_drawing_no IS NOT NULL AND m.joint_no IS NOT NULL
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
            JointFacts {
                weld_map_id: row.get("id"),
                version: row.get("version"),
                drawing_no,
                joint_no,
                facility_code: row.get("facility_code"),
                weld_type: row.get("weld_type"),
                structural_category: row.get("structural_category"),
                cat: row.get("cat"),
                wm_rev: row.get("wm_rev"),
                rev: row.get("rev"),
                afc_rev: row.get("afc_rev"),
                wm_sheet: row.get("wm_sheet"),
                afc_sheet: row.get("afc_sheet"),
                weld_location: row.get("weld_location"),
                drawing_location: row.get("drawing_location"),
                weld_position: row.get("weld_position"),
                wps_no: row.get("wps_no"),
                inspection_level: row.get("inspection_level"),
                utlam_percent: row.get("utlam_percent"),
                ut_percent: row.get("ut_percent"),
                paut_percent: row.get("paut_percent"),
                rt_percent: row.get("rt_percent"),
                mt_percent: row.get("mt_percent"),
                pt_percent: row.get("pt_percent"),
                pwht_percent: row.get("pwht_percent"),
                length_weld: row.get("length_weld"),
                thickness_weld: row.get("thickness_weld"),
                size: row.get("size"),
                length_ndt: row.get("length_ndt"),
                lam_thickness_mm: row.get("lam_thickness_mm"),
                consumable_lot_no: row.get("consumable_lot_no"),
                is_subcontractor: row.get("is_subcontractor"),
                deck: row.get("deck"),
                sub_deck: row.get("sub_deck"),
                piece_mark_no: row.get("piece_mark_no"),
                piece_description: row.get("piece_description"),
                piece_mark_no02: row.get("piece_mark_no02"),
                piece_description_no02: row.get("piece_description_no02"),
                updated_at: row.get("updated_at"),
                updated_by_name: row.get("updated_by_name"),
                events: Vec::new(),
                inspections: Vec::new(),
                defects: Vec::new(),
                ndt_requests: BTreeMap::new(),
                reports: Vec::new(),
                open_holds: 0,
            },
        );
    }

    let rows = crate::db::query(
        "SELECT e.weld_map_drawing_no, e.joint_no, e.stage, e.status, e.event_date,
                w.name AS welder_name, e.created_at, u.username AS created_by_name
         FROM joint_stage_event e
         LEFT JOIN welder w ON w.id = e.welder_id
         LEFT JOIN app_user u ON u.id = e.created_by
         WHERE e.project_id = $1
         ORDER BY e.id",
    )
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    for row in rows {
        let drawing_no: String = row.get("weld_map_drawing_no");
        let joint_no: String = row.get("joint_no");
        let stage_text: String = row.get("stage");
        let Some(stage) = JointStage::parse(&stage_text) else {
            continue;
        };
        let status_text: String = row.get("status");
        if let Some(joint) = joints.get_mut(&(drawing_no, joint_no)) {
            joint.events.push(StageEvent {
                stage,
                status: stage_status(&status_text),
                event_date: row.get("event_date"),
                welder_name: row.get("welder_name"),
                created_at: row.get("created_at"),
                created_by_name: row.get("created_by_name"),
            });
        }
    }

    let rows = crate::db::query(
        "SELECT i.id, i.weld_map_drawing_no, i.joint_no, i.method, i.request_no,
                i.request_date, i.notes AS request_notes, i.ndt_request_id,
                i.created_at, iu.username AS created_by_name,
                r.result, r.report_no, r.inspection_date, r.notes AS result_notes,
                r.inspector, r.created_at AS result_created_at,
                ru.username AS result_created_by_name
         FROM qc_inspection i
         LEFT JOIN qc_inspection_result r ON r.id = i.result_inspection_id
         LEFT JOIN app_user iu ON iu.id = i.created_by
         LEFT JOIN app_user ru ON ru.id = r.created_by
         WHERE i.project_id = $1
         ORDER BY i.id",
    )
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    for row in rows {
        let drawing_no: String = row.get("weld_map_drawing_no");
        let joint_no: String = row.get("joint_no");
        if let Some(joint) = joints.get_mut(&(drawing_no, joint_no)) {
            joint.inspections.push(Inspection {
                id: row.get("id"),
                method: row.get("method"),
                request_no: row.get("request_no"),
                request_date: row.get("request_date"),
                request_notes: row.get("request_notes"),
                ndt_request_id: row.get("ndt_request_id"),
                result: row.get("result"),
                report_no: row.get("report_no"),
                inspection_date: row.get("inspection_date"),
                result_notes: row.get("result_notes"),
                inspector: row.get("inspector"),
                result_created_at: row.get("result_created_at"),
                result_created_by_name: row.get("result_created_by_name"),
                created_at: row.get("created_at"),
                created_by_name: row.get("created_by_name"),
            });
        }
    }

    let rows = crate::db::query(
        "SELECT d.id, d.inspection_id, d.defect_type, d.location, d.size, d.length,
                d.unit, d.notes, d.created_at, u.username AS created_by_name,
                r.weld_map_drawing_no, r.joint_no
         FROM qc_inspection_defect d
         JOIN qc_inspection_result r ON r.id = d.inspection_id
         LEFT JOIN app_user u ON u.id = d.created_by
         WHERE d.project_id = $1
         ORDER BY d.id",
    )
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    for row in rows {
        let drawing_no: String = row.get("weld_map_drawing_no");
        let joint_no: String = row.get("joint_no");
        if let Some(joint) = joints.get_mut(&(drawing_no, joint_no)) {
            joint.defects.push(Defect {
                id: row.get("id"),
                inspection_id: row.get("inspection_id"),
                defect_type: row.get("defect_type"),
                location: row.get("location"),
                size: row.get("size"),
                length: row.get("length"),
                unit: row.get("unit"),
                notes: row.get("notes"),
                created_at: row.get("created_at"),
                created_by_name: row.get("created_by_name"),
            });
        }
    }

    let rows = crate::db::query(
        "SELECT q.id, q.request_no, q.request_date, q.issued_to, q.notes,
                q.created_at, u.username AS created_by_name
         FROM qc_ndt_request q
         LEFT JOIN app_user u ON u.id = q.created_by
         WHERE q.project_id = $1
         ORDER BY q.id",
    )
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    let mut ndt_requests: BTreeMap<i64, NdtRequest> = BTreeMap::new();
    for row in rows {
        let id: i64 = row.get("id");
        ndt_requests.insert(
            id,
            NdtRequest {
                id,
                request_no: row.get("request_no"),
                request_date: row.get("request_date"),
                issued_to: row.get("issued_to"),
                notes: row.get("notes"),
                created_at: row.get("created_at"),
                created_by_name: row.get("created_by_name"),
            },
        );
    }

    let rows = crate::db::query(
        "SELECT d.id, d.kind, d.report_no, d.report_date, d.notes, d.updated_at,
                u.username AS updated_by_name, l.weld_map_drawing_no, l.joint_no
         FROM report_document_joint l
         JOIN report_document d ON d.id = l.report_id
         LEFT JOIN app_user u ON u.id = d.updated_by
         WHERE l.project_id = $1
         ORDER BY d.id DESC",
    )
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    for row in rows {
        let drawing_no: String = row.get("weld_map_drawing_no");
        let joint_no: String = row.get("joint_no");
        if let Some(joint) = joints.get_mut(&(drawing_no, joint_no)) {
            joint.reports.push(ReportDoc {
                id: row.get("id"),
                kind: row.get("kind"),
                report_no: row.get("report_no"),
                report_date: row.get("report_date"),
                notes: row.get("notes"),
                updated_at: row.get("updated_at"),
                updated_by_name: row.get("updated_by_name"),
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
            let count: i64 = row.get("n");
            joint.open_holds = count as i32;
        }
    }

    // Attach only the request headers the joint's inspections actually cite.
    for joint in joints.values_mut() {
        let ids: Vec<i64> = joint
            .inspections
            .iter()
            .filter_map(|inspection| inspection.ndt_request_id)
            .collect();
        joint.ndt_requests = ids
            .into_iter()
            .filter_map(|id| ndt_requests.get(&id).cloned().map(|request| (id, request)))
            .collect();
    }

    Ok(joints)
}
