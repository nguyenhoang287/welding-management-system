use crate::time::serialize as wire_time;
use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub enum InspectionMethod {
    FitUp,
    VT,
    RT,
    UT,
    MT,
    PT,
    PMI,
    PWHT,
    PAUT,
    MTAG,
}

impl InspectionMethod {
    pub const ALL: [Self; 10] = [
        Self::FitUp,
        Self::VT,
        Self::RT,
        Self::UT,
        Self::MT,
        Self::PT,
        Self::PMI,
        Self::PWHT,
        Self::PAUT,
        Self::MTAG,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::FitUp => "Fit-up",
            Self::VT => "Visual",
            Self::RT => "RT",
            Self::UT => "UT",
            Self::MT => "MT",
            Self::PT => "PT",
            Self::PMI => "PMI",
            Self::PWHT => "PWHT",
            Self::PAUT => "PAUT",
            Self::MTAG => "MT (AG)",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub enum InspectionResult {
    Pending,
    Accept,
    Reject,
    Repair,
    Rework,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateInspectionRequest {
    #[serde(rename = "weldMapDrawingNo")]
    pub weld_map_drawing_no: String,
    #[serde(rename = "jointNo")]
    pub joint_no: String,
    pub method: InspectionMethod,
    #[serde(rename = "requestDate")]
    pub request_date: NaiveDate,
    #[serde(rename = "requestNo", skip_serializing_if = "Option::is_none")]
    pub request_no: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inspector: Option<String>,
    #[serde(rename = "coveragePercent", skip_serializing_if = "Option::is_none")]
    pub coverage_percent: Option<Decimal>,
    #[serde(rename = "reexamRepairId", skip_serializing_if = "Option::is_none")]
    pub reexam_repair_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordInspectionResultRequest {
    #[serde(rename = "inspectionId")]
    pub inspection_id: i64,
    #[serde(rename = "inspectionDate")]
    pub inspection_date: NaiveDate,
    #[serde(rename = "reportNo", skip_serializing_if = "Option::is_none")]
    pub report_no: Option<String>,
    #[serde(rename = "acceptanceStandard", skip_serializing_if = "Option::is_none")]
    pub acceptance_standard: Option<String>,
    #[serde(rename = "acceptanceClause", skip_serializing_if = "Option::is_none")]
    pub acceptance_clause: Option<String>,
    pub result: InspectionResult,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inspector: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordInspectionReportRequest {
    #[serde(rename = "weldMapDrawingNo")]
    pub weld_map_drawing_no: String,
    #[serde(rename = "jointNo")]
    pub joint_no: String,
    pub method: InspectionMethod,
    #[serde(rename = "inspectionDate")]
    pub inspection_date: NaiveDate,
    #[serde(rename = "requestDate", skip_serializing_if = "Option::is_none")]
    pub request_date: Option<NaiveDate>,
    #[serde(rename = "requestNo", skip_serializing_if = "Option::is_none")]
    pub request_no: Option<String>,
    #[serde(rename = "reportNo", skip_serializing_if = "Option::is_none")]
    pub report_no: Option<String>,
    #[serde(rename = "acceptanceStandard", skip_serializing_if = "Option::is_none")]
    pub acceptance_standard: Option<String>,
    #[serde(rename = "acceptanceClause", skip_serializing_if = "Option::is_none")]
    pub acceptance_clause: Option<String>,
    pub result: InspectionResult,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inspector: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    #[serde(rename = "coveragePercent", skip_serializing_if = "Option::is_none")]
    pub coverage_percent: Option<Decimal>,
    #[serde(default)]
    pub defects: Vec<NewInspectionDefect>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NewInspectionDefect {
    #[serde(rename = "defectType")]
    pub defect_type: String,
    pub location: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub length: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AddDefectRequest {
    #[serde(rename = "inspectionId")]
    pub inspection_id: i64,
    #[serde(rename = "defectType")]
    pub defect_type: String,
    pub location: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub length: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateRepairRequest {
    #[serde(rename = "inspectionId")]
    pub inspection_id: i64,
    #[serde(rename = "repairDate")]
    pub repair_date: NaiveDate,
    #[serde(rename = "requiredReexamMethod")]
    pub required_reexam_method: InspectionMethod,
    #[serde(rename = "welderId", skip_serializing_if = "Option::is_none")]
    pub welder_id: Option<i64>,
    #[serde(rename = "wpsRevisionId", skip_serializing_if = "Option::is_none")]
    pub wps_revision_id: Option<i64>,
    #[serde(rename = "certificateId", skip_serializing_if = "Option::is_none")]
    pub certificate_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub process: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub position: Option<String>,
    #[serde(rename = "baseMaterial", skip_serializing_if = "Option::is_none")]
    pub base_material: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thickness: Option<f64>,
    #[serde(rename = "outsideDiameter", skip_serializing_if = "Option::is_none")]
    pub outside_diameter: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backing: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SetHoldRequest {
    #[serde(rename = "targetType")]
    pub target_type: String,
    #[serde(rename = "spoolCode", skip_serializing_if = "Option::is_none")]
    pub spool_code: Option<String>,
    #[serde(rename = "weldMapDrawingNo", skip_serializing_if = "Option::is_none")]
    pub weld_map_drawing_no: Option<String>,
    #[serde(rename = "jointNo", skip_serializing_if = "Option::is_none")]
    pub joint_no: Option<String>,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReleaseHoldRequest {
    #[serde(rename = "holdId")]
    pub hold_id: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InspectionDto {
    pub id: i64,
    #[serde(rename = "weldMapDrawingNo")]
    pub weld_map_drawing_no: String,
    #[serde(rename = "jointNo")]
    pub joint_no: String,
    pub method: InspectionMethod,
    #[serde(rename = "requestDate")]
    pub request_date: NaiveDate,
    #[serde(rename = "requestNo")]
    pub request_no: Option<String>,
    #[serde(
        rename = "coveragePercent",
        with = "rust_decimal::serde::arbitrary_precision_option"
    )]
    pub coverage_percent: Option<Decimal>,
    pub result: InspectionResult,
    #[serde(rename = "inspectionDate")]
    pub inspection_date: Option<NaiveDate>,
    #[serde(rename = "reportNo")]
    pub report_no: Option<String>,
    #[serde(rename = "acceptanceStandard")]
    pub acceptance_standard: Option<String>,
    #[serde(rename = "acceptanceClause")]
    pub acceptance_clause: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inspector: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    #[serde(rename = "resultInspectionId")]
    pub result_inspection_id: Option<i64>,
    #[serde(rename = "repairId")]
    pub repair_id: Option<i64>,
    #[serde(rename = "createdBy")]
    pub created_by: Option<i64>,
    #[serde(rename = "createdByName")]
    pub created_by_name: Option<String>,
    #[serde(rename = "createdAt")]
    #[serde(serialize_with = "crate::time::serialize")]
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DefectDto {
    pub id: i64,
    /// Result fact id, not the inspection request id.
    #[serde(rename = "inspectionId")]
    pub inspection_id: i64,
    #[serde(rename = "defectType")]
    pub defect_type: String,
    pub location: String,
    pub size: Option<f64>,
    pub length: Option<f64>,
    pub unit: Option<String>,
    pub notes: Option<String>,
    #[serde(rename = "createdBy")]
    pub created_by: Option<i64>,
    #[serde(rename = "createdByName")]
    pub created_by_name: Option<String>,
    #[serde(rename = "createdAt")]
    #[serde(serialize_with = "wire_time")]
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RepairDto {
    pub id: i64,
    /// Result fact id that this repair addresses.
    #[serde(rename = "inspectionId")]
    pub inspection_id: i64,
    #[serde(rename = "repairDate")]
    pub repair_date: NaiveDate,
    #[serde(rename = "welderId")]
    pub welder_id: Option<i64>,
    #[serde(rename = "welderName")]
    pub welder_name: Option<String>,
    #[serde(rename = "wpsRevisionId")]
    pub wps_revision_id: Option<i64>,
    #[serde(rename = "wpsNo")]
    pub wps_no: Option<String>,
    #[serde(rename = "wpsRevision")]
    pub wps_revision: Option<String>,
    #[serde(rename = "certificateId")]
    pub certificate_id: Option<i64>,
    #[serde(rename = "certificateCode")]
    pub certificate_code: Option<String>,
    #[serde(rename = "requiredReexamMethod")]
    pub required_reexam_method: InspectionMethod,
    #[serde(rename = "reexamInspectionId")]
    pub reexam_inspection_id: Option<i64>,
    pub notes: Option<String>,
    #[serde(rename = "createdBy")]
    pub created_by: Option<i64>,
    #[serde(rename = "createdByName")]
    pub created_by_name: Option<String>,
    #[serde(rename = "createdAt")]
    #[serde(serialize_with = "wire_time")]
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HoldDto {
    pub id: i64,
    #[serde(rename = "targetType")]
    pub target_type: String,
    #[serde(rename = "spoolCode")]
    pub spool_code: Option<String>,
    #[serde(rename = "weldMapDrawingNo")]
    pub weld_map_drawing_no: Option<String>,
    #[serde(rename = "jointNo")]
    pub joint_no: Option<String>,
    #[serde(rename = "holdId")]
    pub hold_id: Option<i64>,
    pub action: String,
    pub reason: String,
    #[serde(rename = "actorId")]
    pub actor_id: Option<i64>,
    #[serde(rename = "actorName")]
    pub actor_name: Option<String>,
    #[serde(rename = "createdAt")]
    #[serde(serialize_with = "wire_time")]
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MethodSummaryDto {
    pub method: InspectionMethod,
    pub required: bool,
    pub complete: bool,
    pub pending: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JointQcSummaryDto {
    #[serde(rename = "weldMapDrawingNo")]
    pub weld_map_drawing_no: String,
    #[serde(rename = "jointNo")]
    pub joint_no: String,
    pub complete: bool,
    #[serde(rename = "hasUnresolvedRejectOrRepair")]
    pub has_unresolved_reject_or_repair: bool,
    #[serde(rename = "hasHold")]
    pub has_hold: bool,
    #[serde(rename = "openHoldCount")]
    pub open_hold_count: i32,
    pub methods: Vec<MethodSummaryDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckQualificationRequest {
    #[serde(rename = "repairId")]
    pub repair_id: i64,
    #[serde(rename = "actionDate")]
    pub action_date: NaiveDate,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub process: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub position: Option<String>,
    #[serde(rename = "baseMaterial", skip_serializing_if = "Option::is_none")]
    pub base_material: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thickness: Option<f64>,
    #[serde(rename = "outsideDiameter", skip_serializing_if = "Option::is_none")]
    pub outside_diameter: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backing: Option<String>,
    #[serde(
        rename = "useJointRequirements",
        default,
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub use_joint_requirements: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QualificationDto {
    #[serde(rename = "repairId")]
    pub repair_id: i64,
    #[serde(rename = "actionDate")]
    pub action_date: NaiveDate,
    pub decision: String,
    #[serde(rename = "ruleVersion")]
    pub rule_version: String,
    #[serde(rename = "welderId")]
    pub welder_id: Option<i64>,
    #[serde(rename = "wpsRevisionId")]
    pub wps_revision_id: Option<i64>,
    #[serde(rename = "certificateId")]
    pub certificate_id: Option<i64>,
    #[serde(rename = "certificateIssuedDate")]
    pub certificate_issued_date: Option<NaiveDate>,
    #[serde(rename = "certificateValidUntil")]
    pub certificate_valid_until: Option<NaiveDate>,
    #[serde(rename = "wpsStatus")]
    pub wps_status: Option<String>,
    pub reasons: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateJobApprovalRequest {
    #[serde(rename = "targetType")]
    pub target_type: String,
    #[serde(rename = "spoolCode", skip_serializing_if = "Option::is_none")]
    pub spool_code: Option<String>,
    #[serde(rename = "weldMapDrawingNo", skip_serializing_if = "Option::is_none")]
    pub weld_map_drawing_no: Option<String>,
    #[serde(rename = "jointNo", skip_serializing_if = "Option::is_none")]
    pub joint_no: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApproveJobRequest {
    pub note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobApprovalDto {
    pub id: i64,
    #[serde(rename = "projectId")]
    pub project_id: i64,
    #[serde(rename = "jobNo")]
    pub job_no: String,
    #[serde(rename = "targetType")]
    pub target_type: String,
    #[serde(rename = "spoolCode")]
    pub spool_code: Option<String>,
    #[serde(rename = "weldMapDrawingNo")]
    pub weld_map_drawing_no: Option<String>,
    #[serde(rename = "jointNo")]
    pub joint_no: Option<String>,
    pub note: Option<String>,
    pub status: String,
    #[serde(rename = "preparedBy")]
    pub prepared_by: i64,
    #[serde(rename = "preparedByName")]
    pub prepared_by_name: Option<String>,
    #[serde(rename = "preparedAt")]
    #[serde(serialize_with = "wire_time")]
    pub prepared_at: DateTime<Utc>,
    #[serde(rename = "approvedBy")]
    pub approved_by: Option<i64>,
    #[serde(rename = "approvedByName")]
    pub approved_by_name: Option<String>,
    #[serde(rename = "approvedAt")]
    #[serde(serialize_with = "crate::time::serialize_opt")]
    pub approved_at: Option<DateTime<Utc>>,
    #[serde(rename = "decisionNote", skip_serializing_if = "Option::is_none")]
    pub decision_note: Option<String>,
    #[serde(rename = "ruleVersion")]
    pub rule_version: Option<String>,
    pub snapshot: Vec<JobApprovalSnapshotJointDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobApprovalSnapshotJointDto {
    #[serde(rename = "weldMapDrawingNo")]
    pub weld_map_drawing_no: String,
    #[serde(rename = "jointNo")]
    pub joint_no: String,
    #[serde(rename = "spoolCode", skip_serializing_if = "Option::is_none")]
    pub spool_code: Option<String>,
    pub complete: bool,
    #[serde(rename = "hasUnresolvedRejectOrRepair")]
    pub has_unresolved_reject_or_repair: bool,
    #[serde(rename = "openHoldCount")]
    pub open_hold_count: i32,
    pub methods: Vec<MethodSummaryDto>,
    pub evidence: Vec<JobApprovalEvidenceDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobApprovalEvidenceDto {
    #[serde(rename = "requestId")]
    pub request_id: String,
    pub method: InspectionMethod,
    #[serde(rename = "requestDate")]
    pub request_date: NaiveDate,
    pub result: InspectionResult,
    #[serde(rename = "requestNo", skip_serializing_if = "Option::is_none")]
    pub request_no: Option<String>,
    #[serde(
        rename = "coveragePercent",
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::arbitrary_precision_option"
    )]
    pub coverage_percent: Option<Decimal>,
    #[serde(rename = "inspectionDate", skip_serializing_if = "Option::is_none")]
    pub inspection_date: Option<NaiveDate>,
    #[serde(rename = "reportNo", skip_serializing_if = "Option::is_none")]
    pub report_no: Option<String>,
    #[serde(rename = "acceptanceStandard", skip_serializing_if = "Option::is_none")]
    pub acceptance_standard: Option<String>,
    #[serde(rename = "acceptanceClause", skip_serializing_if = "Option::is_none")]
    pub acceptance_clause: Option<String>,
    pub inspector: Option<String>,
    #[serde(rename = "defectCount")]
    pub defect_count: i32,
    #[serde(rename = "totalDefectLength", skip_serializing_if = "Option::is_none")]
    pub total_defect_length: Option<f64>,
    #[serde(rename = "defectUnit", skip_serializing_if = "Option::is_none")]
    pub defect_unit: Option<String>,
    #[serde(rename = "qualificationDecision")]
    pub qualification_decision: String,
    #[serde(rename = "qualificationRuleVersion")]
    pub qualification_rule_version: String,
    #[serde(rename = "repairId", skip_serializing_if = "Option::is_none")]
    pub repair_id: Option<i64>,
    #[serde(rename = "welderId", skip_serializing_if = "Option::is_none")]
    pub welder_id: Option<i64>,
    #[serde(rename = "welderName", skip_serializing_if = "Option::is_none")]
    pub welder_name: Option<String>,
    #[serde(rename = "wpsRevisionId", skip_serializing_if = "Option::is_none")]
    pub wps_revision_id: Option<i64>,
    #[serde(rename = "wpsNo", skip_serializing_if = "Option::is_none")]
    pub wps_no: Option<String>,
    #[serde(rename = "certificateId", skip_serializing_if = "Option::is_none")]
    pub certificate_id: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QualificationDecision {
    Eligible,
    NotEligible,
    NotJudged,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalBlocker {
    Incomplete,
    OpenWork,
    OpenHold,
    SelfApproval,
    EmptyTarget,
}

/// Shared client-side explanation only. The server rechecks every joint under
/// lock before approval; this function never grants permission or release.
pub fn approval_blockers(
    complete: bool,
    has_open_work: bool,
    open_holds: i32,
    prepared_by: i64,
    approved_by: i64,
    joint_count: usize,
) -> Vec<ApprovalBlocker> {
    let mut blockers = Vec::new();
    if joint_count == 0 {
        blockers.push(ApprovalBlocker::EmptyTarget);
    }
    if !complete {
        blockers.push(ApprovalBlocker::Incomplete);
    }
    if has_open_work {
        blockers.push(ApprovalBlocker::OpenWork);
    }
    if open_holds > 0 {
        blockers.push(ApprovalBlocker::OpenHold);
    }
    if prepared_by == approved_by {
        blockers.push(ApprovalBlocker::SelfApproval);
    }
    blockers
}

/// Propose a correction to an existing result. The old fact stays untouched;
/// a checker must apply the amendment in a second, separate step.
#[derive(Debug, Clone, Deserialize)]
pub struct CreateAmendmentRequest {
    #[serde(rename = "inspectionId")]
    pub inspection_id: i64,
    pub reason: String,
    #[serde(rename = "reportNo", default)]
    pub report_no: Option<String>,
    #[serde(rename = "inspectionDate", default)]
    pub inspection_date: Option<NaiveDate>,
    #[serde(default)]
    pub result: Option<String>,
    #[serde(rename = "acceptanceStandard", default)]
    pub acceptance_standard: Option<String>,
    #[serde(rename = "acceptanceClause", default)]
    pub acceptance_clause: Option<String>,
    #[serde(rename = "inspectorUserId", default)]
    pub inspector_user_id: Option<i64>,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(rename = "coveragePercent", default)]
    pub coverage_percent: Option<Decimal>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct DecideAmendmentRequest {
    pub note: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct AmendmentDto {
    pub id: i64,
    #[serde(rename = "inspectionId")]
    pub inspection_id: i64,
    #[serde(rename = "resultId")]
    pub result_id: i64,
    pub status: String,
    pub reason: String,
    #[serde(rename = "proposedBy")]
    pub proposed_by: i64,
    #[serde(rename = "proposedAt", serialize_with = "wire_time")]
    pub proposed_at: DateTime<Utc>,
    #[serde(rename = "decidedBy", skip_serializing_if = "Option::is_none")]
    pub decided_by: Option<i64>,
    #[serde(
        rename = "decidedAt",
        serialize_with = "crate::time::serialize_opt",
        skip_serializing_if = "Option::is_none"
    )]
    pub decided_at: Option<DateTime<Utc>>,
    #[serde(rename = "decisionNote", skip_serializing_if = "Option::is_none")]
    pub decision_note: Option<String>,
    pub before: serde_json::Value,
    pub after: serde_json::Value,
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qc_enums_use_the_dotnet_wire_names() {
        let method = serde_json::to_string(&InspectionMethod::RT).unwrap();
        let result = serde_json::to_string(&InspectionResult::Accept).unwrap();
        assert_eq!(method, "\"RT\"");
        assert_eq!(result, "\"Accept\"");
    }

    #[test]
    fn qc_read_dtos_keep_the_dotnet_wire_names() {
        let stamp = DateTime::from_timestamp(1_700_000_000, 0).unwrap();
        let inspection = serde_json::to_value(InspectionDto {
            id: 5,
            weld_map_drawing_no: "WM-1".into(),
            joint_no: "J-2".into(),
            method: InspectionMethod::RT,
            request_date: NaiveDate::from_ymd_opt(2026, 1, 15).unwrap(),
            request_no: Some("REQ-1".into()),
            coverage_percent: Some(Decimal::new(10_000, 2)),
            result: InspectionResult::Pending,
            inspection_date: None,
            report_no: None,
            acceptance_standard: None,
            acceptance_clause: None,
            inspector: None,
            notes: None,
            result_inspection_id: None,
            repair_id: None,
            created_by: Some(3),
            created_by_name: Some("Inspector".into()),
            created_at: stamp,
        })
        .unwrap();
        assert_eq!(inspection["weldMapDrawingNo"], "WM-1");
        assert_eq!(inspection["jointNo"], "J-2");
        assert_eq!(inspection["method"], "RT");
        assert_eq!(inspection["result"], "Pending");
        assert_eq!(inspection["requestNo"], "REQ-1");
        assert_eq!(inspection["coveragePercent"].to_string(), "100.00");
        assert_eq!(inspection["resultInspectionId"], serde_json::Value::Null);
        assert_eq!(inspection["createdByName"], "Inspector");
        assert!(inspection.get("weld_map_drawing_no").is_none());

        let summary = serde_json::to_value(JointQcSummaryDto {
            weld_map_drawing_no: "WM-1".into(),
            joint_no: "J-2".into(),
            complete: false,
            has_unresolved_reject_or_repair: true,
            has_hold: false,
            open_hold_count: 0,
            methods: vec![MethodSummaryDto {
                method: InspectionMethod::RT,
                required: true,
                complete: false,
                pending: true,
            }],
        })
        .unwrap();
        assert_eq!(summary["hasUnresolvedRejectOrRepair"], true);
        assert_eq!(summary["openHoldCount"], 0);
        assert_eq!(summary["methods"][0]["method"], "RT");
        assert_eq!(summary["methods"][0]["pending"], true);
        assert!(summary.get("has_hold").is_none());
    }

    #[test]
    fn approval_explanation_never_hides_open_work_or_self_approval() {
        let blockers = approval_blockers(false, true, 1, 7, 7, 2);
        assert!(blockers.contains(&ApprovalBlocker::Incomplete));
        assert!(blockers.contains(&ApprovalBlocker::OpenWork));
        assert!(blockers.contains(&ApprovalBlocker::OpenHold));
        assert!(blockers.contains(&ApprovalBlocker::SelfApproval));
        assert!(approval_blockers(true, false, 0, 7, 8, 1).is_empty());
    }
}

/// One line of an NDT Request: the inspection is created Pending, and the
/// vendor fills Result/ReportNo into the same workbook that comes back.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NdtRequestLineDto {
    #[serde(rename = "weldMapDrawingNo")]
    pub weld_map_drawing_no: String,
    #[serde(rename = "jointNo")]
    pub joint_no: String,
    pub method: String,
    #[serde(rename = "coveragePercent")]
    #[serde(with = "rust_decimal::serde::arbitrary_precision_option")]
    pub coverage_percent: Option<Decimal>,
    #[serde(rename = "requestId")]
    pub request_id: String,
    pub result: Option<String>,
    #[serde(rename = "reportNo")]
    pub report_no: Option<String>,
}

/// The Request document: header plus its Pending inspection lines.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NdtRequestDto {
    pub id: i64,
    #[serde(rename = "requestNo")]
    pub request_no: String,
    #[serde(rename = "requestDate")]
    pub request_date: NaiveDate,
    #[serde(rename = "issuedTo")]
    pub issued_to: Option<String>,
    pub notes: Option<String>,
    #[serde(rename = "createdAt", serialize_with = "wire_time")]
    pub created_at: DateTime<Utc>,
    pub lines: Vec<NdtRequestLineDto>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CreateNdtRequestRequest {
    pub joints: Vec<crate::JointKey>,
    #[serde(rename = "requestDate", skip_serializing_if = "Option::is_none")]
    pub request_date: Option<NaiveDate>,
    #[serde(rename = "requestNo", skip_serializing_if = "Option::is_none")]
    pub request_no: Option<String>,
    #[serde(rename = "issuedTo", skip_serializing_if = "Option::is_none")]
    pub issued_to: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CreateNdtRequestResult {
    pub request: NdtRequestDto,
    pub skipped: Vec<crate::SubmitStageSkip>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApplyNdtRequestResult {
    pub passed: i32,
    pub failed: i32,
    #[serde(rename = "notReady")]
    pub not_ready: Vec<String>,
}

/// One joint that still carries QC evidence without a row in the canonical
/// `joint` catalogue. The QC tables are append-only and predate the parent
/// table (`0026`); the parent trigger now refuses new orphans, so this queue
/// is a review list that only shrinks — never something a write creates.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct OrphanJointDto {
    #[serde(rename = "weldMapDrawingNo")]
    pub weld_map_drawing_no: String,
    #[serde(rename = "jointNo")]
    pub joint_no: String,
    /// The QC tables that still hold rows for this natural key, sorted.
    pub sources: Vec<String>,
    #[serde(rename = "recordCount")]
    pub record_count: i64,
}
