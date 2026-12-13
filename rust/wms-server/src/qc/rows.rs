use super::*;

// -------------------------------------------------------------------- rows

pub(super) const INSPECTION_SELECT: &str = "i.id, i.request_id, i.project_id, i.weld_map_drawing_no, \
     i.joint_no, i.method, i.request_date, i.request_no, COALESCE(r.amended_coverage, i.coverage_percent) AS coverage_percent, \
     COALESCE(r.result, 'Pending') AS result, r.inspection_date, r.report_no, \
     r.acceptance_standard, r.acceptance_clause, \
     COALESCE(r.inspector, i.inspector) AS inspector, \
     r.notes AS result_notes, i.notes, r.id AS result_inspection_id, i.repair_id, \
     i.created_at, i.created_by, u.display_name AS created_by_name \
     FROM qc_inspection i \
     LEFT JOIN qc_inspection_effective_result r ON r.id = i.result_inspection_id \
     LEFT JOIN app_user u ON u.id = i.created_by";

#[derive(Debug, Clone)]
pub struct InspectionRow {
    pub id: i64,
    pub request_id: String,
    pub project_id: i64,
    pub weld_map_drawing_no: String,
    pub joint_no: String,
    pub method: String,
    pub request_date: NaiveDate,
    pub request_no: Option<String>,
    pub coverage_percent: Option<Decimal>,
    pub result: String,
    pub inspection_date: Option<NaiveDate>,
    pub report_no: Option<String>,
    pub acceptance_standard: Option<String>,
    pub acceptance_clause: Option<String>,
    pub inspector: Option<String>,
    pub notes: Option<String>,
    pub result_inspection_id: Option<i64>,
    pub repair_id: Option<i64>,
    pub created_by: Option<i64>,
    pub created_by_name: Option<String>,
    pub created_at: chrono::DateTime<Utc>,
}

pub(super) fn map_inspection(row: crate::db::PgRow) -> InspectionRow {
    // The DTO prefers the result's notes when a result is linked — the row is
    // "the attempt AND its outcome", and the outcome's notes are the ones a
    // reader is asking about.
    let result_notes: Option<String> = row.get("result_notes");
    let request_notes: Option<String> = row.get("notes");
    InspectionRow {
        id: row.get("id"),
        request_id: row.get("request_id"),
        project_id: row.get("project_id"),
        weld_map_drawing_no: row.get("weld_map_drawing_no"),
        joint_no: row.get("joint_no"),
        method: row.get("method"),
        request_date: row.get("request_date"),
        request_no: row.get("request_no"),
        coverage_percent: row.get("coverage_percent"),
        result: row.get("result"),
        inspection_date: row.get("inspection_date"),
        report_no: row.get("report_no"),
        acceptance_standard: row.get("acceptance_standard"),
        acceptance_clause: row.get("acceptance_clause"),
        inspector: row.get("inspector"),
        notes: result_notes.or(request_notes),
        result_inspection_id: row.get("result_inspection_id"),
        repair_id: row.get("repair_id"),
        created_by: row.get("created_by"),
        created_by_name: row.get("created_by_name"),
        created_at: row.get("created_at"),
    }
}

pub(super) fn to_inspection_dto(row: &InspectionRow) -> ApiResult<InspectionDto> {
    let method = method_of_db(&row.method).ok_or_else(|| {
        ApiError::new_internal("An inspection row carries a method outside the catalogue.")
    })?;
    let result = result_of_db(&row.result).ok_or_else(|| {
        ApiError::new_internal("An inspection row carries a result outside the catalogue.")
    })?;
    Ok(InspectionDto {
        id: row.id,
        weld_map_drawing_no: row.weld_map_drawing_no.clone(),
        joint_no: row.joint_no.clone(),
        method,
        request_date: row.request_date,
        request_no: row.request_no.clone(),
        coverage_percent: row.coverage_percent,
        result,
        inspection_date: row.inspection_date,
        report_no: row.report_no.clone(),
        acceptance_standard: row.acceptance_standard.clone(),
        acceptance_clause: row.acceptance_clause.clone(),
        inspector: row.inspector.clone(),
        notes: row.notes.clone(),
        result_inspection_id: row.result_inspection_id,
        repair_id: row.repair_id,
        created_by: row.created_by,
        created_by_name: row.created_by_name.clone(),
        created_at: row.created_at,
    })
}

pub(super) const REPAIR_SELECT: &str = "rp.id, rp.result_id AS inspection_id, rp.project_id, rp.weld_map_drawing_no, \
     rp.joint_no, rp.repair_date, rp.welder_id, w.name AS welder_name, rp.wps_revision_id, \
     d.wps_no, rev.revision AS wps_revision, rp.certificate_id, c.code AS certificate_code, \
     rp.required_reexam_method, rp.reexam_inspection_id, rp.notes, rp.created_at, \
     rp.created_by, u.display_name AS created_by_name \
     FROM qc_repair rp \
     LEFT JOIN welder w ON w.id = rp.welder_id \
     LEFT JOIN wps_revision rev ON rev.id = rp.wps_revision_id \
     LEFT JOIN wps_document d ON d.id = rev.wps_document_id \
     LEFT JOIN certificate c ON c.id = rp.certificate_id \
     LEFT JOIN app_user u ON u.id = rp.created_by";

#[derive(Debug, Clone)]
pub struct RepairRow {
    pub id: i64,
    pub inspection_id: i64,
    pub weld_map_drawing_no: String,
    pub joint_no: String,
    pub repair_date: NaiveDate,
    pub welder_id: Option<i64>,
    pub welder_name: Option<String>,
    pub wps_revision_id: Option<i64>,
    pub wps_no: Option<String>,
    pub wps_revision: Option<String>,
    pub certificate_id: Option<i64>,
    pub certificate_code: Option<String>,
    pub required_reexam_method: String,
    pub reexam_inspection_id: Option<i64>,
    pub notes: Option<String>,
    pub created_by: Option<i64>,
    pub created_by_name: Option<String>,
    pub created_at: chrono::DateTime<Utc>,
}

pub(super) fn map_repair(row: crate::db::PgRow) -> RepairRow {
    RepairRow {
        id: row.get("id"),
        inspection_id: row.get("inspection_id"),
        weld_map_drawing_no: row.get("weld_map_drawing_no"),
        joint_no: row.get("joint_no"),
        repair_date: row.get("repair_date"),
        welder_id: row.get("welder_id"),
        welder_name: row.get("welder_name"),
        wps_revision_id: row.get("wps_revision_id"),
        wps_no: row.get("wps_no"),
        wps_revision: row.get("wps_revision"),
        certificate_id: row.get("certificate_id"),
        certificate_code: row.get("certificate_code"),
        required_reexam_method: row.get("required_reexam_method"),
        reexam_inspection_id: row.get("reexam_inspection_id"),
        notes: row.get("notes"),
        created_by: row.get("created_by"),
        created_by_name: row.get("created_by_name"),
        created_at: row.get("created_at"),
    }
}

pub(super) fn to_repair_dto(row: &RepairRow) -> ApiResult<RepairDto> {
    let method = method_of_db(&row.required_reexam_method).ok_or_else(|| {
        ApiError::new_internal("A repair row carries a re-exam method outside the catalogue.")
    })?;
    Ok(RepairDto {
        id: row.id,
        inspection_id: row.inspection_id,
        repair_date: row.repair_date,
        welder_id: row.welder_id,
        welder_name: row.welder_name.clone(),
        wps_revision_id: row.wps_revision_id,
        wps_no: row.wps_no.clone(),
        wps_revision: row.wps_revision.clone(),
        certificate_id: row.certificate_id,
        certificate_code: row.certificate_code.clone(),
        required_reexam_method: method,
        reexam_inspection_id: row.reexam_inspection_id,
        notes: strip_job_requirements(row.notes.as_deref()),
        created_by: row.created_by,
        created_by_name: row.created_by_name.clone(),
        created_at: row.created_at,
    })
}

pub(super) const HOLD_SELECT: &str = "h.id, h.target_type, h.spool_code, h.weld_map_drawing_no, h.joint_no, \
     h.hold_id, h.action, h.reason, h.actor_id, u.display_name AS actor_name, h.created_at \
     FROM qc_hold_event h LEFT JOIN app_user u ON u.id = h.actor_id";

#[derive(Debug, Clone)]
pub struct HoldRow {
    pub id: i64,
    pub target_type: String,
    pub spool_code: Option<String>,
    pub weld_map_drawing_no: Option<String>,
    pub joint_no: Option<String>,
    pub hold_id: Option<i64>,
    pub action: String,
    pub reason: String,
    pub actor_id: Option<i64>,
    pub actor_name: Option<String>,
    pub created_at: chrono::DateTime<Utc>,
}

pub(super) fn map_hold(row: crate::db::PgRow) -> HoldRow {
    HoldRow {
        id: row.get("id"),
        target_type: row.get("target_type"),
        spool_code: row.get("spool_code"),
        weld_map_drawing_no: row.get("weld_map_drawing_no"),
        joint_no: row.get("joint_no"),
        hold_id: row.get("hold_id"),
        action: row.get("action"),
        reason: row.get("reason"),
        actor_id: row.get("actor_id"),
        actor_name: row.get("actor_name"),
        created_at: row.get("created_at"),
    }
}

pub(super) fn to_hold_dto(row: &HoldRow) -> HoldDto {
    HoldDto {
        id: row.id,
        target_type: row.target_type.clone(),
        spool_code: row.spool_code.clone(),
        weld_map_drawing_no: row.weld_map_drawing_no.clone(),
        joint_no: row.joint_no.clone(),
        hold_id: row.hold_id,
        action: row.action.clone(),
        reason: row.reason.clone(),
        actor_id: row.actor_id,
        actor_name: row.actor_name.clone(),
        created_at: row.created_at,
    }
}

#[derive(Debug, Clone)]
pub struct DefectRow {
    pub id: i64,
    pub inspection_id: i64,
    pub defect_type: String,
    pub location: String,
    pub size: Option<Decimal>,
    pub length: Option<Decimal>,
    pub unit: Option<String>,
    pub notes: Option<String>,
    pub created_by: Option<i64>,
    pub created_by_name: Option<String>,
    pub created_at: chrono::DateTime<Utc>,
}

pub(super) fn map_defect(row: crate::db::PgRow) -> DefectRow {
    DefectRow {
        id: row.get("id"),
        inspection_id: row.get("inspection_id"),
        defect_type: row.get("defect_type"),
        location: row.get("location"),
        size: row.get("size"),
        length: row.get("length"),
        unit: row.get("unit"),
        notes: row.get("notes"),
        created_by: row.get("created_by"),
        created_by_name: row.get("created_by_name"),
        created_at: row.get("created_at"),
    }
}

pub(super) fn to_defect_dto(row: &DefectRow) -> DefectDto {
    DefectDto {
        id: row.id,
        inspection_id: row.inspection_id,
        defect_type: row.defect_type.clone(),
        location: row.location.clone(),
        size: row.size.map(f64_of),
        length: row.length.map(f64_of),
        unit: row.unit.clone(),
        notes: row.notes.clone(),
        created_by: row.created_by,
        created_by_name: row.created_by_name.clone(),
        created_at: row.created_at,
    }
}

// ------------------------------------------------------ qualification reads

/// One qualification document as it stood beside a repair: the certificate
/// first, the WPS revision filling every blank the certificate leaves — the
/// exact fallback order `QcQualificationMapping.ToRange` applies.
pub(super) struct QualificationRow {
    pub(super) repair_id: i64,
    pub(super) weld_map_drawing_no: String,
    pub(super) joint_no: String,
    pub(super) repair_date: NaiveDate,
    pub(super) welder_id: Option<i64>,
    pub(super) wps_revision_id: Option<i64>,
    pub(super) certificate_id: Option<i64>,
    pub(super) cert_process: Option<String>,
    pub(super) cert_position: Option<String>,
    pub(super) cert_material: Option<String>,
    pub(super) cert_thickness_range: Option<String>,
    pub(super) cert_od_range: Option<String>,
    pub(super) cert_backing: Option<String>,
    pub(super) cert_issued: Option<NaiveDate>,
    pub(super) cert_valid_until: Option<NaiveDate>,
    pub(super) wps_process: Option<String>,
    pub(super) wps_position: Option<String>,
    pub(super) wps_material: Option<String>,
    pub(super) wps_thickness_range: Option<String>,
    pub(super) wps_od_range: Option<String>,
    pub(super) wps_backing: Option<String>,
    pub(super) wps_status: Option<String>,
    pub(super) notes: Option<String>,
}

impl QualificationRow {
    pub(super) fn to_range(&self) -> QualificationRangeInput {
        QualificationRangeInput {
            process: self.cert_process.clone().or(self.wps_process.clone()),
            position: self.cert_position.clone().or(self.wps_position.clone()),
            base_material: self.cert_material.clone().or(self.wps_material.clone()),
            thickness_range: self
                .cert_thickness_range
                .clone()
                .or(self.wps_thickness_range.clone()),
            outside_diameter_range: self.cert_od_range.clone().or(self.wps_od_range.clone()),
            backing: self.cert_backing.clone().or(self.wps_backing.clone()),
            issued_date: self.cert_issued,
            valid_until: self.cert_valid_until,
            wps_status: self.wps_status.clone(),
        }
    }

    pub(super) fn job_requirements(&self) -> QualificationJobInput {
        parse_job_requirements(self.notes.as_deref(), self.repair_date)
    }
}

pub(super) fn map_qualification(row: crate::db::PgRow) -> QualificationRow {
    QualificationRow {
        repair_id: row.get("id"),
        weld_map_drawing_no: row.get("weld_map_drawing_no"),
        joint_no: row.get("joint_no"),
        repair_date: row.get("repair_date"),
        welder_id: row.get("welder_id"),
        wps_revision_id: row.get("wps_revision_id"),
        certificate_id: row.get("certificate_id"),
        cert_process: row.get("cert_process"),
        cert_position: row.get("cert_position"),
        cert_material: row.get("cert_material"),
        cert_thickness_range: row.get("cert_thickness"),
        cert_od_range: row.get("cert_od"),
        cert_backing: row.get("cert_backing"),
        cert_issued: row.get("cert_issued"),
        cert_valid_until: row.get("cert_valid"),
        wps_process: row.get("wps_process"),
        wps_position: row.get("wps_position"),
        wps_material: row.get("wps_base_material"),
        wps_thickness_range: row.get("wps_thickness"),
        wps_od_range: row.get("wps_od"),
        wps_backing: row.get("wps_backing"),
        wps_status: row.get("wps_status"),
        notes: row.get("notes"),
    }
}

/// The weld-map job requirements for one joint: the row's own custom columns
/// first, the newest Approved WPS revision filling the blanks —
/// `QcRepository.GetJointRequirements`. An unparsable number is NO value, not
/// zero: zero thickness would qualify a repair that a missing one must leave
/// NotJudged.
pub(super) struct RequirementRow {
    pub(super) process: Option<String>,
    pub(super) position: Option<String>,
    pub(super) base_material: Option<String>,
    pub(super) thickness: Option<Decimal>,
    pub(super) outside_diameter: Option<Decimal>,
    pub(super) backing: Option<String>,
}

pub(super) fn parse_invariant_decimal(text: Option<&str>) -> Option<Decimal> {
    let text = text?.trim();
    if text.is_empty() {
        return None;
    }
    text.parse().ok()
}

pub(super) async fn joint_requirements(
    executor: &mut PgConnection,
    project_id: i64,
    drawing_no: &str,
    joint_no: &str,
) -> ApiResult<RequirementRow> {
    let row = crate::db::query(
        "SELECT m.wps_no, m.thickness_weld,
                m.extra_json->>'Process' AS process,
                m.extra_json->>'Position' AS position,
                m.extra_json->>'BaseMaterial' AS base_material,
                m.extra_json->>'OutsideDiameter' AS outside_diameter,
                m.extra_json->>'Backing' AS backing,
                rev.process AS wps_process, rev.\"position\" AS wps_position,
                rev.base_material AS wps_base_material,
                rev.thickness_range AS wps_thickness, rev.od_range AS wps_od,
                rev.backing AS wps_backing
         FROM weld_map_row m
         LEFT JOIN wps_document d ON d.wps_no = m.wps_no
             AND d.project_id = m.project_id AND d.deleted_at IS NULL
         LEFT JOIN wps_revision rev ON rev.wps_document_id = d.id
             AND rev.status = 'Approved' AND rev.deleted_at IS NULL
         WHERE m.project_id = $1 AND m.weld_map_drawing_no = $2::citext
           AND m.joint_no = $3::citext
         ORDER BY m.id DESC LIMIT 1",
    )
    .bind(project_id)
    .bind(drawing_no)
    .bind(joint_no)
    .fetch_optional(&mut *executor)
    .await?;
    Ok(row
        .map(|row| RequirementRow {
            process: row
                .get::<Option<String>, _>("process")
                .or(row.get::<Option<String>, _>("wps_process")),
            position: row
                .get::<Option<String>, _>("position")
                .or(row.get::<Option<String>, _>("wps_position")),
            base_material: row
                .get::<Option<String>, _>("base_material")
                .or(row.get::<Option<String>, _>("wps_base_material")),
            thickness: parse_invariant_decimal(row.get::<Option<&str>, _>("thickness_weld")),
            outside_diameter: parse_invariant_decimal(
                row.get::<Option<&str>, _>("outside_diameter"),
            ),
            backing: row
                .get::<Option<String>, _>("backing")
                .or(row.get::<Option<String>, _>("wps_backing")),
        })
        .unwrap_or(RequirementRow {
            process: None,
            position: None,
            base_material: None,
            thickness: None,
            outside_diameter: None,
            backing: None,
        }))
}

// ------------------------------------------------------------ job approvals

#[derive(Debug, Clone)]
pub struct JobRow {
    pub id: i64,
    pub project_id: i64,
    pub job_no: String,
    pub target_type: String,
    pub spool_code: Option<String>,
    pub weld_map_drawing_no: Option<String>,
    pub joint_no: Option<String>,
    pub note: Option<String>,
    pub status: String,
    pub prepared_by: i64,
    pub prepared_by_name: Option<String>,
    pub prepared_at: chrono::DateTime<Utc>,
    pub approved_by: Option<i64>,
    pub approved_by_name: Option<String>,
    pub approved_at: Option<chrono::DateTime<Utc>>,
    pub decision_note: Option<String>,
    pub rule_version: Option<String>,
    pub snapshot_json: String,
}

pub(super) const JOB_SELECT: &str = "j.id, j.project_id, j.job_no, j.target_type, j.spool_code, \
     j.weld_map_drawing_no, j.joint_no, j.note, j.status, \
     j.prepared_by, pu.display_name AS prepared_by_name, j.prepared_at, \
     j.approved_by, au.display_name AS approved_by_name, j.approved_at, \
     j.decision_note, j.rule_version, j.snapshot_json::text AS snapshot_json, j.updated_at \
     FROM qc_job_approval j \
     LEFT JOIN app_user pu ON pu.id = j.prepared_by \
     LEFT JOIN app_user au ON au.id = j.approved_by";

/// One evidence row: an inspection attempt with its result (when one is
/// linked), its defects' totals, and the repair (if any) hanging off the
/// result — the read `QcRepository.ReportRows` serves and an approval
/// snapshot freezes.
#[derive(Debug, Clone)]
pub struct EvidenceRow {
    pub request_id: String,
    pub weld_map_drawing_no: String,
    pub joint_no: String,
    pub method: String,
    pub request_date: NaiveDate,
    pub request_no: Option<String>,
    pub coverage_percent: Option<Decimal>,
    pub result: String,
    pub inspection_date: Option<NaiveDate>,
    pub report_no: Option<String>,
    pub acceptance_standard: Option<String>,
    pub acceptance_clause: Option<String>,
    pub inspector: Option<String>,
    pub defect_count: i32,
    pub total_defect_length: Option<Decimal>,
    pub defect_unit: Option<String>,
    pub repair_id: Option<i64>,
    pub welder_id: Option<i64>,
    pub welder_name: Option<String>,
    pub wps_revision_id: Option<i64>,
    pub wps_no: Option<String>,
    pub certificate_id: Option<i64>,
}
