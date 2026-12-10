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
use serde_json::Value;
use wms_contract::{JointStage, JointStageStatus};
use wms_core::quality::NdtRequirement;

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
    pub acceptance_standard: Option<String>,
    pub acceptance_clause: Option<String>,
    pub coverage_percent: Option<Decimal>,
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
    pub requirements: Vec<NdtRequirement>,
    pub wps_revision_id: Option<i64>,
    pub wps_needs_review: bool,
    pub spool_code: Option<String>,
    pub open_repair: bool,
    pub open_holds: i32,
}

fn stage_status(value: &str) -> JointStageStatus {
    match value {
        "Submitted" => JointStageStatus::Submitted,
        "Passed" => JointStageStatus::Passed,
        _ => JointStageStatus::Failed,
    }
}

/// Apply the newest applied amendment. The base fact is never edited, so the
/// read model is the single place where the effective value is composed.
fn apply_amendment(inspection: &mut Inspection, amendment: Option<&Value>) {
    let Some(value) = amendment else {
        return;
    };
    let text = |key: &str| value.get(key).and_then(Value::as_str).map(str::to_string);
    if let Some(result) = text("result") {
        inspection.result = Some(result);
    }
    if let Some(report_no) = text("reportNo") {
        inspection.report_no = Some(report_no);
    }
    if let Some(standard) = text("acceptanceStandard") {
        inspection.acceptance_standard = Some(standard);
    }
    if let Some(clause) = text("acceptanceClause") {
        inspection.acceptance_clause = Some(clause);
    }
    if let Some(inspector) = text("inspector") {
        inspection.inspector = Some(inspector);
    }
    if let Some(notes) = text("notes") {
        inspection.result_notes = Some(notes);
    }
    if let Some(date) = text("inspectionDate") {
        inspection.inspection_date = chrono::NaiveDate::parse_from_str(&date, "%Y-%m-%d").ok();
    }
    if let Some(coverage) = text("coveragePercent") {
        inspection.coverage_percent = coverage.parse::<Decimal>().ok();
    }
}

/// Project read-model cache with per-project generation tracking.
///
/// <para>Data Control, the four QC grids, and Weld Summary all derive from the
/// same project-wide facts. Cache invalidation is scoped per project: writes
/// under `/api/v1/projects/{code}/...` bump ONLY that project's generation,
/// while unrelated writes (auth, tasks, notifications, users, attachments)
/// leave every project cache warm. Company-wide writes that can affect joint
/// projections (welders, certificates, drawings, materials, WPS by id) still
/// bump the global generation.</para>
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

#[derive(Default)]
struct CacheState {
    global_gen: u64,
    project_gen: HashMap<i64, u64>,
    entries: HashMap<i64, (u64, Arc<JointFactsMap>)>,
    /// Lowercase project code -> cached project ids (a code can exist in more
    /// than one org, so invalidating by code drops every matching project_id).
    code_to_ids: HashMap<String, Vec<i64>>,
}

impl CacheState {
    fn generation_for(&self, project_id: i64) -> u64 {
        self.global_gen
            .wrapping_add(self.project_gen.get(&project_id).copied().unwrap_or(0))
    }

    fn register_code(&mut self, project_id: i64, code: &str) {
        let key = code.trim().to_ascii_lowercase();
        if key.is_empty() {
            return;
        }
        let ids = self.code_to_ids.entry(key).or_default();
        if !ids.contains(&project_id) {
            ids.push(project_id);
        }
    }

    fn invalidate_project_code(&mut self, code: &str) {
        let key = code.trim().to_ascii_lowercase();
        let Some(ids) = self.code_to_ids.get(&key).cloned() else {
            return;
        };
        for project_id in ids {
            let entry = self.project_gen.entry(project_id).or_insert(0);
            *entry = entry.wrapping_add(1);
            self.entries.remove(&project_id);
        }
    }

    fn invalidate_all(&mut self) {
        self.global_gen = self.global_gen.wrapping_add(1);
        self.entries.clear();
    }
}

static CACHE: OnceLock<Mutex<CacheState>> = OnceLock::new();

pub type JointFactsMap = BTreeMap<(String, String), JointFacts>;

fn cache() -> &'static Mutex<CacheState> {
    CACHE.get_or_init(|| Mutex::new(CacheState::default()))
}

/// Which cached projects a successful mutating request can affect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InvalidationScope {
    /// Auth, tasks, notifications, accounts, attachments: never affect QC or
    /// Weld Summary projections.
    None,
    /// Project-scoped write: affects only the named project code.
    Project(String),
    /// Company-wide or id-addressed write (materials/drawings/wps/welders/certs):
    /// invalidates every cached project.
    Global,
}

/// Pure routing rule deciding cache invalidation scope from a request path.
pub fn invalidation_scope(path: &str) -> InvalidationScope {
    let route = path.split('?').next().unwrap_or(path);
    if route.starts_with("/api/v1/auth/")
        || route == "/api/v1/auth"
        || route.starts_with("/api/v1/tasks")
        || route.starts_with("/api/v1/notifications")
        || route.starts_with("/api/v1/users")
        || route.starts_with("/api/v1/attachments")
    {
        return InvalidationScope::None;
    }
    if let Some(code) = crate::permission_gate::project_code_from_path(route) {
        return InvalidationScope::Project(code);
    }
    InvalidationScope::Global
}

/// The current write generation for one project. Read models that derive from
/// the same facts (Weld Summary) key their cache on this generation so a write
/// invalidates both views together without disturbing other projects.
pub fn generation_for(project_id: i64) -> u64 {
    cache()
        .lock()
        .map(|guard| guard.generation_for(project_id))
        .unwrap_or(0)
}

/// Record the mapping from project code to project id so path-based
/// invalidation knows which cached project to evict.
pub fn register_project_code(project_id: i64, code: &str) {
    if let Ok(mut guard) = cache().lock() {
        guard.register_code(project_id, code);
    }
}

/// Drop every cached project. Used for company-wide / id-addressed writes.
pub fn invalidate_all() {
    if let Ok(mut guard) = cache().lock() {
        guard.invalidate_all();
    }
}

/// Invalidate only what a successful write to `path` could have changed.
pub fn invalidate_for_write(path: &str) {
    match invalidation_scope(path) {
        InvalidationScope::None => {}
        InvalidationScope::Project(code) => {
            if let Ok(mut guard) = cache().lock() {
                guard.invalidate_project_code(&code);
            }
        }
        InvalidationScope::Global => invalidate_all(),
    }
}

/// The cached facts of one project, rebuilt on a miss.
pub async fn load(pool: &PgPool, project_id: i64) -> ApiResult<Arc<JointFactsMap>> {
    let generation = generation_for(project_id);
    if let Ok(guard) = cache().lock()
        && let Some((stored_generation, facts)) = guard.entries.get(&project_id)
        && *stored_generation == generation
    {
        return Ok(Arc::clone(facts));
    }
    let project_code: Option<String> =
        crate::db::query_scalar("SELECT code FROM project WHERE id = $1")
            .bind(project_id)
            .fetch_optional(pool)
            .await?;
    let facts = load_uncached(pool, project_id).await?;
    let facts = Arc::new(facts);
    // Only publish when no write invalidated this project while we were loading.
    if let Ok(mut guard) = cache().lock() {
        if let Some(code) = project_code.as_deref() {
            guard.register_code(project_id, code);
        }
        if guard.generation_for(project_id) == generation {
            guard
                .entries
                .insert(project_id, (generation, Arc::clone(&facts)));
        }
    }
    Ok(facts)
}
/// Load every joint of one project and attach its events, inspections,
/// defects, report documents and open holds. All queries are project-wide.
async fn load_uncached(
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
                m.updated_at, u.username AS updated_by_name,
                COALESCE(NULLIF(m.extra_json->>'SpoolCode', ''), m.piece_mark_no::text) AS spool_code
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
                requirements: Vec::new(),
                wps_revision_id: None,
                wps_needs_review: false,
                spool_code: row.get("spool_code"),
                open_repair: false,
                open_holds: 0,
            },
        );
    }

    let rows = crate::db::query(
        "SELECT j.weld_map_drawing_no, j.joint_no, j.wps_revision_id, j.wps_needs_review
         FROM joint j
         WHERE j.project_id = $1",
    )
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    for row in rows {
        let drawing_no: String = row.get("weld_map_drawing_no");
        let joint_no: String = row.get("joint_no");
        if let Some(joint) = joints.get_mut(&(drawing_no, joint_no)) {
            joint.wps_revision_id = row.get("wps_revision_id");
            joint.wps_needs_review = row.get("wps_needs_review");
        }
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
                r.acceptance_standard, r.acceptance_clause, i.coverage_percent,
                COALESCE(riu.username, r.inspector) AS inspector,
                ru.username AS result_created_by_name,
                am.after_json AS amendment
         FROM qc_inspection i
         LEFT JOIN qc_inspection_result r ON r.id = i.result_inspection_id
         LEFT JOIN app_user iu ON iu.id = i.created_by
         LEFT JOIN app_user ru ON ru.id = r.created_by
         LEFT JOIN app_user riu ON riu.id = r.inspector_user_id
         LEFT JOIN LATERAL (
             SELECT a.after_json
             FROM qc_inspection_result_amendment a
             WHERE a.result_id = i.result_inspection_id AND a.status = 'Applied'
             ORDER BY a.decided_at DESC, a.id DESC LIMIT 1
         ) am ON true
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
            let mut inspection = Inspection {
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
                acceptance_standard: row.get("acceptance_standard"),
                acceptance_clause: row.get("acceptance_clause"),
                coverage_percent: row.get("coverage_percent"),
                result_created_at: row.get("result_created_at"),
                result_created_by_name: row.get("result_created_by_name"),
                created_at: row.get("created_at"),
                created_by_name: row.get("created_by_name"),
            };
            apply_amendment(
                &mut inspection,
                row.get::<Option<Value>, _>("amendment").as_ref(),
            );
            joint.inspections.push(inspection);
        }
    }

    let rows = crate::db::query(
        "SELECT d.id, d.result_id AS inspection_id, d.defect_type, d.location, d.size, d.length,
                d.unit, d.notes, d.created_at, u.username AS created_by_name,
                r.weld_map_drawing_no, r.joint_no
         FROM qc_inspection_defect d
         JOIN qc_inspection_result r ON r.id = d.result_id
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

    // Numeric requirements are the single source for "which methods are
    // mandatory". Ambiguous legacy cells stay flagged and are never inferred.
    let rows = crate::db::query(
        "SELECT r.method, r.percent, r.needs_review, j.weld_map_drawing_no, j.joint_no
         FROM joint_ndt_requirement r
         JOIN joint j ON j.id = r.joint_id
         WHERE r.project_id = $1",
    )
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    for row in rows {
        let drawing_no: String = row.get("weld_map_drawing_no");
        let joint_no: String = row.get("joint_no");
        if let Some(joint) = joints.get_mut(&(drawing_no, joint_no)) {
            joint.requirements.push(NdtRequirement {
                method: row.get("method"),
                percent: row.get("percent"),
                needs_review: row.get("needs_review"),
            });
        }
    }

    // A repair that has no passing re-exam still blocks completion.
    let rows = crate::db::query(
        "SELECT DISTINCT rp.weld_map_drawing_no, rp.joint_no
         FROM qc_repair rp
         LEFT JOIN qc_inspection ri ON ri.id = rp.reexam_inspection_id
         LEFT JOIN qc_inspection_result rr ON rr.id = ri.result_inspection_id
         WHERE rp.project_id = $1
           AND (rp.reexam_inspection_id IS NULL
                OR rr.result IS NULL OR rr.result <> 'Accept')",
    )
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    for row in rows {
        let drawing_no: String = row.get("weld_map_drawing_no");
        let joint_no: String = row.get("joint_no");
        if let Some(joint) = joints.get_mut(&(drawing_no, joint_no)) {
            joint.open_repair = true;
        }
    }

    // Count both kinds of hold. A spool hold stops every joint of that spool;
    // resolve the spool exactly like qc::hold::joint_open_holds does, otherwise
    // Data Control would say "Completed" while the QC summary says "held".
    let rows = crate::db::query(
        "WITH j AS (
             SELECT DISTINCT ON (weld_map_drawing_no, joint_no)
                    project_id, weld_map_drawing_no, joint_no,
                    COALESCE(NULLIF(extra_json->>'SpoolCode', ''), piece_mark_no::text) AS spool_code
             FROM weld_map_row
             WHERE project_id = $1
               AND weld_map_drawing_no IS NOT NULL AND joint_no IS NOT NULL
             ORDER BY weld_map_drawing_no, joint_no, id DESC
         )
         SELECT j.weld_map_drawing_no::text AS drawing_no, j.joint_no::text AS joint_no,
                count(*) AS n
         FROM j
         JOIN qc_hold_event h ON h.project_id = j.project_id AND h.action = 'Set'
         LEFT JOIN qc_hold_event rel ON rel.hold_id = h.id AND rel.action = 'Release'
         WHERE rel.id IS NULL
           AND ((h.target_type = 'Joint'
                 AND h.weld_map_drawing_no = j.weld_map_drawing_no
                 AND h.joint_no = j.joint_no)
                OR (h.target_type = 'Spool'
                    AND j.spool_code IS NOT NULL AND h.spool_code = j.spool_code::citext))
         GROUP BY j.weld_map_drawing_no, j.joint_no",
    )
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    for row in rows {
        let drawing_no: String = row.get("drawing_no");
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalidation_scope_distinguishes_unrelated_project_and_global_writes() {
        for path in [
            "/api/v1/auth/login",
            "/api/v1/auth/refresh",
            "/api/v1/auth/logout",
            "/api/v1/tasks",
            "/api/v1/tasks/7:done",
            "/api/v1/notifications/3:acknowledge",
            "/api/v1/users/2",
            "/api/v1/attachments/9",
        ] {
            assert_eq!(invalidation_scope(path), InvalidationScope::None, "{path}");
        }
        assert_eq!(
            invalidation_scope("/api/v1/projects/PROJ-A/data-control/rows"),
            InvalidationScope::Project("PROJ-A".into())
        );
        assert_eq!(
            invalidation_scope("/api/v1/projects/PROJ-B/qc/inspections?dryRun=false"),
            InvalidationScope::Project("PROJ-B".into())
        );
        for path in [
            "/api/v1/projects",
            "/api/v1/welders/1",
            "/api/v1/certificates/4",
            "/api/v1/materials/5",
            "/api/v1/drawings/6",
            "/api/v1/wps/8",
            "/api/v1/wps/revisions/12:approve",
        ] {
            assert_eq!(
                invalidation_scope(path),
                InvalidationScope::Global,
                "{path}"
            );
        }
    }

    #[test]
    fn per_project_invalidation_leaves_other_projects_warm() {
        let mut state = CacheState::default();
        state.register_code(10, "PROJ-A");
        state.register_code(20, "PROJ-B");

        let gen_a0 = state.generation_for(10);
        let gen_b0 = state.generation_for(20);
        state
            .entries
            .insert(10, (gen_a0, Arc::new(BTreeMap::new())));
        state
            .entries
            .insert(20, (gen_b0, Arc::new(BTreeMap::new())));

        // Case-insensitive match drops ONLY Project A.
        state.invalidate_project_code("proj-a");
        assert_ne!(state.generation_for(10), gen_a0);
        assert!(!state.entries.contains_key(&10));
        assert_eq!(state.generation_for(20), gen_b0);
        assert!(state.entries.contains_key(&20));

        // Global invalidation bumps both and clears remaining entries.
        let gen_a1 = state.generation_for(10);
        state.invalidate_all();
        assert_ne!(state.generation_for(10), gen_a1);
        assert_ne!(state.generation_for(20), gen_b0);
        assert!(state.entries.is_empty());
    }
}
