pub mod audit;
pub mod client_foundation;
pub mod columns;
pub mod data_control;
pub mod field_sets;
pub mod qc;
pub mod registers;
pub mod time;
pub mod users;
pub mod workforce;
pub mod wps;

pub use client_foundation::{ChangeEntry, ChangesResult, MeCapabilities, MeResponse};
pub use field_sets::{CustomFieldPayload, FieldSetPayload, FieldSetResponse};

use crate::time::{serialize as wire_time, serialize_opt as opt_wire_time};
use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub enum UserRole {
    Admin,
    Operator,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignInRequest {
    pub username: String,
    pub password: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device_label: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionTokens {
    #[serde(rename = "accessToken")]
    pub access_token: String,
    #[serde(rename = "refreshToken")]
    pub refresh_token: String,
    #[serde(rename = "accessExpiresAt")]
    #[serde(serialize_with = "wire_time")]
    pub access_expires_at: DateTime<Utc>,
    #[serde(rename = "refreshExpiresAt")]
    #[serde(serialize_with = "wire_time")]
    pub refresh_expires_at: DateTime<Utc>,
    #[serde(rename = "orgId")]
    pub org_id: i64,
    #[serde(rename = "userId")]
    pub user_id: i64,
    pub username: String,
    #[serde(rename = "displayName")]
    pub display_name: String,
    pub role: UserRole,
    #[serde(rename = "projectCodes")]
    pub project_codes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CurrentUser {
    pub id: i64,
    #[serde(rename = "orgId")]
    pub org_id: i64,
    pub username: String,
    #[serde(rename = "displayName")]
    pub display_name: String,
    pub role: UserRole,
    #[serde(rename = "authenticationMethod")]
    pub authentication_method: String,
    #[serde(rename = "projectCodes")]
    pub project_codes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProjectSummary {
    pub id: i64,
    pub code: String,
    pub name: String,
    pub client: String,
    pub location: String,
    pub site: String,
    pub timezone: String,
    #[serde(rename = "idPrefix")]
    pub id_prefix: String,
    #[serde(rename = "idWidth")]
    pub id_width: i32,
    #[serde(rename = "certNoPrefix")]
    pub cert_no_prefix: String,
    #[serde(rename = "certNoWidth")]
    pub cert_no_width: i32,
    pub version: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum JointStage {
    Cutting,
    Dimension,
    FitUp,
    Welding,
    Visual,
    NDT,
    /// The final dimensional check AFTER NDT. The earlier `Dimension` keeps its
    /// stored spelling because rows, workbooks and reports already carry it;
    /// only the display label becomes "Dim Before Welding".
    DimensionAfterWelding,
}

impl JointStage {
    pub const ALL: [Self; 7] = [
        Self::Cutting,
        Self::Dimension,
        Self::FitUp,
        Self::Welding,
        Self::Visual,
        Self::NDT,
        Self::DimensionAfterWelding,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Cutting => "Cutting",
            Self::Dimension => "Dimension",
            Self::FitUp => "FitUp",
            Self::Welding => "Welding",
            Self::Visual => "Visual",
            Self::NDT => "NDT",
            Self::DimensionAfterWelding => "DimensionAfterWelding",
        }
    }

    /// The words the screen and the reports use. `label()` stays the STORED
    /// spelling, because existing workbooks and rows spell the first dimension
    /// check "Dimension"; renaming it there would stop those files importing.
    pub fn display_label(self) -> &'static str {
        match self {
            Self::Dimension => "Dim Before Welding",
            Self::FitUp => "Fit-up",
            Self::DimensionAfterWelding => "Dim After Welding",
            other => other.label(),
        }
    }

    /// The stored ledger spelling, not the display label. Keeping this conversion in
    /// the contract lets every reader reject unknown stages before they enter the
    /// pipeline rather than silently changing the six-step rule.
    pub fn parse(stored: &str) -> Option<Self> {
        match stored {
            "Cutting" => Some(Self::Cutting),
            "Dimension" => Some(Self::Dimension),
            "FitUp" => Some(Self::FitUp),
            "Welding" => Some(Self::Welding),
            "Visual" => Some(Self::Visual),
            "NDT" => Some(Self::NDT),
            "DimensionAfterWelding" => Some(Self::DimensionAfterWelding),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum JointStageStatus {
    /// Construction has finished the step and handed it to QC. It is a fact of
    /// the hand-over, not a verdict: only QC may move it to Passed or Failed.
    Submitted,
    Passed,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JointStageStateDto {
    pub stage: JointStage,
    pub status: JointStageStatus,
    /// The id of the newest event for this stage. The client needs it to order
    /// a hand-over against the rejection that preceded it when it replays the
    /// outbox offline; the server always sets it.
    #[serde(
        rename = "lastEventId",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub last_event_id: Option<i64>,
    #[serde(rename = "eventDate")]
    pub event_date: Option<NaiveDate>,
    #[serde(rename = "welderName")]
    pub welder_name: Option<String>,
    pub notes: Option<String>,
}

/// Whose turn it is on a joint. This is derived from the ledger, never stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StageHolder {
    Construction,
    Qc,
}

/// One required inspection method in the Weld Summary roll-up.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WeldSummaryMethodDto {
    pub method: String,
    pub required: bool,
    /// The newest result for this method is an Accept.
    pub complete: bool,
    /// At least one attempt is still waiting for a result.
    pub pending: bool,
    #[serde(rename = "reportNo")]
    pub report_no: Option<String>,
}

/// One row of the read-only Weld Summary: weld-map identity, the derived
/// pipeline picture and the evidence roll-up in one shape.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WeldSummaryRowDto {
    #[serde(rename = "weldMapDrawingNo")]
    pub weld_map_drawing_no: String,
    #[serde(rename = "jointNo")]
    pub joint_no: String,
    #[serde(rename = "pieceMarkNo")]
    pub piece_mark_no: Option<String>,
    #[serde(rename = "weldType")]
    pub weld_type: Option<String>,
    #[serde(rename = "wpsNo")]
    pub wps_no: Option<String>,
    #[serde(rename = "lengthWeld")]
    pub length_weld: Option<String>,
    #[serde(rename = "thicknessWeld")]
    pub thickness_weld: Option<String>,
    #[serde(rename = "inspectionLevel")]
    pub inspection_level: Option<String>,
    pub stages: Vec<JointStageStateDto>,
    #[serde(rename = "currentStage")]
    pub current_stage: Option<JointStage>,
    pub holder: Option<StageHolder>,
    pub rework: bool,
    #[serde(rename = "allPassed")]
    pub all_passed: bool,
    #[serde(rename = "anyFailed")]
    pub any_failed: bool,
    #[serde(rename = "lastActivityDate")]
    pub last_activity_date: Option<NaiveDate>,
    #[serde(rename = "lastRecordedAt")]
    #[serde(serialize_with = "opt_wire_time")]
    pub last_recorded_at: Option<DateTime<Utc>>,
    #[serde(rename = "qcMethods")]
    pub qc_methods: Vec<WeldSummaryMethodDto>,
    #[serde(rename = "qcComplete")]
    pub qc_complete: bool,
    #[serde(rename = "openHoldCount")]
    pub open_hold_count: i32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JointProductionDto {
    #[serde(rename = "weldMapDrawingNo")]
    pub weld_map_drawing_no: String,
    #[serde(rename = "jointNo")]
    pub joint_no: String,
    #[serde(rename = "pieceMarkNo")]
    pub piece_mark_no: Option<String>,
    #[serde(rename = "weldType")]
    pub weld_type: Option<String>,
    #[serde(rename = "wpsNo")]
    pub wps_no: Option<String>,
    #[serde(rename = "inspectionLevel")]
    pub inspection_level: Option<String>,
    pub stages: Vec<JointStageStateDto>,
    #[serde(rename = "currentStage")]
    pub current_stage: Option<JointStage>,
    #[serde(rename = "allPassed")]
    pub all_passed: bool,
    #[serde(rename = "anyFailed")]
    pub any_failed: bool,
    #[serde(rename = "lastActivityDate")]
    pub last_activity_date: Option<NaiveDate>,
    #[serde(rename = "lastRecordedAt")]
    #[serde(serialize_with = "opt_wire_time")]
    pub last_recorded_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecordStageRequest {
    #[serde(rename = "weldMapDrawingNo")]
    pub weld_map_drawing_no: String,
    #[serde(rename = "jointNo")]
    pub joint_no: String,
    pub stage: JointStage,
    pub status: JointStageStatus,
    #[serde(rename = "eventDate", skip_serializing_if = "Option::is_none")]
    pub event_date: Option<NaiveDate>,
    #[serde(rename = "welderId", skip_serializing_if = "Option::is_none")]
    pub welder_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
}

/// One joint in a bulk hand-over from the Weld Map screen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JointKey {
    #[serde(rename = "weldMapDrawingNo")]
    pub weld_map_drawing_no: String,
    #[serde(rename = "jointNo")]
    pub joint_no: String,
}

/// "Start fabrication" on a selection of joints: one request, one transaction,
/// one audit entry. A joint already past the requested step is reported in
/// `skipped` instead of failing the whole batch — the person selected a block,
/// and one stale row must not undo the rest.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SubmitStageBatchRequest {
    pub stage: JointStage,
    pub joints: Vec<JointKey>,
    #[serde(rename = "eventDate", skip_serializing_if = "Option::is_none")]
    pub event_date: Option<NaiveDate>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SubmitStageSkip {
    #[serde(rename = "weldMapDrawingNo")]
    pub weld_map_drawing_no: String,
    #[serde(rename = "jointNo")]
    pub joint_no: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SubmitStageBatchResult {
    pub submitted: i32,
    pub skipped: Vec<SubmitStageSkip>,
}

/// One row of a joint stage history, oldest first. Mirrors the .NET
/// later repair overcame, so this is NOT the derived pipeline state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JointStageEventDto {
    pub id: i64,
    pub stage: String,
    pub status: String,
    #[serde(rename = "eventDate")]
    pub event_date: NaiveDate,
    #[serde(rename = "welderName")]
    pub welder_name: Option<String>,
    pub notes: Option<String>,
    #[serde(rename = "createdAt", serialize_with = "wire_time")]
    pub created_at: DateTime<Utc>,
    #[serde(rename = "createdByName")]
    pub created_by_name: Option<String>,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DashboardStageDto {
    pub stage: JointStage,
    pub passed: i32,
    pub failed: i32,
    pub current: i32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DashboardJointDto {
    #[serde(rename = "weldMapDrawingNo")]
    pub weld_map_drawing_no: String,
    #[serde(rename = "jointNo")]
    pub joint_no: String,
    #[serde(rename = "pieceMarkNo")]
    pub piece_mark_no: Option<String>,
    pub stage: Option<JointStage>,
    pub status: Option<JointStageStatus>,
    #[serde(rename = "lastActivityDate")]
    pub last_activity_date: Option<NaiveDate>,
    #[serde(rename = "daysIdle")]
    pub days_idle: Option<i32>,
    pub notes: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DashboardPipelineDto {
    #[serde(rename = "totalJoints")]
    pub total_joints: i32,
    #[serde(rename = "notStarted")]
    pub not_started: i32,
    #[serde(rename = "inProgress")]
    pub in_progress: i32,
    pub done: i32,
    #[serde(rename = "unresolvedFailures")]
    pub unresolved_failures: i32,
    pub stalled: i32,
    pub stages: Vec<DashboardStageDto>,
    #[serde(rename = "stalledJoints")]
    pub stalled_joints: Vec<DashboardJointDto>,
    #[serde(rename = "unresolvedFailureJoints")]
    pub unresolved_failure_joints: Vec<DashboardJointDto>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DashboardAlertsDto {
    #[serde(rename = "certificatesExpired")]
    pub certificates_expired: i32,
    #[serde(rename = "certificatesExpiringSoon")]
    pub certificates_expiring_soon: i32,
    #[serde(rename = "expiringSoonDays")]
    pub expiring_soon_days: i32,
    #[serde(rename = "tasksOverdue")]
    pub tasks_overdue: i32,
    #[serde(rename = "tasksOpen")]
    pub tasks_open: i32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProjectDashboardDto {
    #[serde(rename = "projectCode")]
    pub project_code: String,
    #[serde(rename = "projectName")]
    pub project_name: String,
    #[serde(rename = "client", default)]
    pub client: String,
    #[serde(rename = "location", default)]
    pub location: String,
    pub today: NaiveDate,
    #[serde(rename = "generatedAtUtc")]
    #[serde(serialize_with = "wire_time")]
    pub generated_at_utc: DateTime<Utc>,
    pub pipeline: DashboardPipelineDto,
    pub alerts: DashboardAlertsDto,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PagedResult<T> {
    pub items: Vec<T>,
    pub total: i32,
    pub page: i32,
    #[serde(rename = "pageSize")]
    pub page_size: i32,
    #[serde(rename = "pageCount")]
    pub page_count: i64,
    #[serde(rename = "hasMore")]
    pub has_more: bool,
    #[serde(rename = "isEmpty")]
    pub is_empty: bool,
}

impl<T> PagedResult<T> {
    pub fn new(items: Vec<T>, total: i32, page: i32, page_size: i32) -> Self {
        let page_count = if page_size <= 0 {
            i64::from(total > 0)
        } else {
            (i64::from(total) + i64::from(page_size) - 1) / i64::from(page_size)
        };
        Self {
            is_empty: items.is_empty(),
            items,
            total,
            page,
            page_size,
            page_count,
            has_more: page_size > 0 && i64::from(page) * i64::from(page_size) < i64::from(total),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApiError {
    pub code: String,
    pub message: String,
    #[serde(
        rename = "fieldErrors",
        default,
        deserialize_with = "deserialize_nullable_map"
    )]
    pub field_errors: std::collections::BTreeMap<String, String>,
    #[serde(
        rename = "rowErrors",
        default,
        deserialize_with = "deserialize_nullable_map"
    )]
    pub row_errors: std::collections::BTreeMap<String, String>,
    /// Present only on a 409 version conflict (api-contract §1.3). It travels
    /// back through the outbox entry so the "Waiting to be sent" screen can name
    /// who changed the row and offer "keep mine" without another round trip.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conflict: Option<ConflictBody>,
}

/// What the server knows about a version conflict. `current` is the WHOLE row —
/// not a patch — so a client can redraw its form from the refusal alone.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConflictBody {
    pub resource: String,
    pub id: i64,
    #[serde(rename = "expectedVersion")]
    pub expected_version: i32,
    #[serde(rename = "currentVersion")]
    pub current_version: i32,
    #[serde(rename = "changedBy", default, skip_serializing_if = "Option::is_none")]
    pub changed_by: Option<UserRef>,
    #[serde(rename = "changedAt", default, skip_serializing_if = "Option::is_none")]
    #[serde(serialize_with = "opt_wire_time")]
    pub changed_at: Option<DateTime<Utc>>,
    #[serde(rename = "changedFields", default)]
    pub changed_fields: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current: Option<Value>,
}

/// Who changed a row, for the body of a 409.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserRef {
    #[serde(rename = "userId")]
    pub user_id: i64,
    #[serde(rename = "displayName")]
    pub display_name: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ErrorEnvelope {
    pub error: ApiError,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MutationResult<T> {
    #[serde(rename = "outcome")]
    pub outcome: String,
    #[serde(rename = "operationId")]
    pub operation_id: String,
    #[serde(rename = "data")]
    pub entity: T,
}

fn deserialize_nullable_map<'de, D>(
    deserializer: D,
) -> Result<std::collections::BTreeMap<String, String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(
        Option::<std::collections::BTreeMap<String, String>>::deserialize(deserializer)?
            .unwrap_or_default(),
    )
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WeldMapRowDto {
    pub id: i64,
    #[serde(rename = "batchId")]
    pub batch_id: i64,
    #[serde(rename = "projectCode")]
    pub project_code: String,
    #[serde(rename = "facilityCode")]
    pub facility_code: String,
    pub priority: String,
    #[serde(rename = "afcDrawingNo")]
    pub afc_drawing_no: String,
    #[serde(rename = "afcSheet")]
    pub afc_sheet: String,
    #[serde(rename = "afcRev")]
    pub afc_rev: String,
    #[serde(rename = "weldMapDrawingNo")]
    pub weld_map_drawing_no: String,
    #[serde(rename = "wmSheet")]
    pub wm_sheet: String,
    #[serde(rename = "wmRev")]
    pub wm_rev: String,
    #[serde(rename = "pieceMarkNo")]
    pub piece_mark_no: String,
    #[serde(rename = "pieceDescription")]
    pub piece_description: String,
    #[serde(rename = "pieceMat")]
    pub piece_mat: String,
    #[serde(rename = "partCat")]
    pub part_cat: String,
    #[serde(rename = "pieceMarkNo02")]
    pub piece_mark_no02: String,
    #[serde(rename = "pieceDescriptionNo02")]
    pub piece_description_no02: String,
    #[serde(rename = "piece2Mat")]
    pub piece2_mat: String,
    #[serde(rename = "piece2Cat")]
    pub piece2_cat: String,
    #[serde(rename = "inspectionLevel")]
    pub inspection_level: String,
    #[serde(rename = "structuralCategory")]
    pub structural_category: String,
    #[serde(rename = "jointNo")]
    pub joint_no: String,
    #[serde(rename = "weldType")]
    pub weld_type: String,
    pub cat: String,
    pub catcal: String,
    #[serde(rename = "utlamPercent")]
    pub utlam_percent: String,
    #[serde(rename = "utPercent")]
    pub ut_percent: String,
    #[serde(rename = "mtPercent")]
    pub mt_percent: String,
    #[serde(rename = "rtPercent")]
    pub rt_percent: String,
    #[serde(rename = "ptPercent")]
    pub pt_percent: String,
    #[serde(rename = "pautPercent")]
    pub paut_percent: String,
    #[serde(rename = "lengthWeld")]
    pub length_weld: String,
    #[serde(rename = "thicknessWeld")]
    pub thickness_weld: String,
    #[serde(rename = "wpsNo")]
    pub wps_no: String,
    pub remark: String,
    #[serde(rename = "fabricationType")]
    pub fabrication_type: String,
    pub extra: Option<Value>,
    #[serde(rename = "createdAt")]
    #[serde(serialize_with = "wire_time")]
    pub created_at: DateTime<Utc>,
}

/// One import batch — where a workbook entered the system and with what checksum.
/// Append-only: an import never edits an earlier batch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WeldMapBatchDto {
    pub id: i64,
    #[serde(rename = "datasetKind")]
    pub dataset_kind: String,
    #[serde(rename = "sourceName")]
    pub source_name: String,
    #[serde(rename = "sourceSha256")]
    pub source_sha256: String,
    #[serde(rename = "sourceSheet")]
    pub source_sheet: String,
    #[serde(rename = "projectCode")]
    pub project_code: String,
    #[serde(rename = "rowCount")]
    pub row_count: i32,
    #[serde(rename = "mappingRevision")]
    pub mapping_revision: String,
    #[serde(rename = "importedAt")]
    #[serde(serialize_with = "wire_time")]
    pub imported_at: DateTime<Utc>,
    #[serde(rename = "createdBy")]
    pub created_by: Option<i64>,
}

/// The verbatim snapshot of one workbook row. `fields` is the original JSON
/// document, not a re-derived weld-map row: an import can be corrected later
/// without rewriting history.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QacSourceRowDto {
    pub id: i64,
    #[serde(rename = "batchId")]
    pub batch_id: i64,
    #[serde(rename = "sourceRow")]
    pub source_row: i32,
    #[serde(rename = "pieceMarkNo")]
    pub piece_mark_no: String,
    #[serde(rename = "weldMapDrawingNo")]
    pub weld_map_drawing_no: Option<String>,
    #[serde(rename = "jointNo")]
    pub joint_no: Option<String>,
    pub fields: Value,
    #[serde(rename = "createdAt")]
    #[serde(serialize_with = "wire_time")]
    pub created_at: DateTime<Utc>,
}

/// The per-project Weld Map column configuration as the settings endpoint returns
/// it: the settings plus the project row's version, because the settings ARE
/// project configuration and a write must carry that version.
///
/// `settings` is null only if the server ever answers with no configuration block
/// at all — the endpoint currently always materialises the canonical default, so
/// callers should treat `None` as "use the default columns", never as an error.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WeldMapSettingsEnvelope {
    pub version: i32,
    pub settings: Option<WeldMapSettings>,
}

/// Which columns the client's workbook has, in what order, and under which of
/// their own header names. Matched by header text, never by position.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WeldMapSettings {
    #[serde(rename = "schemaVersion")]
    pub schema_version: i32,
    /// The client's own workbook, imported once and filled on export. Null means
    /// "no template chosen" — the app then writes a plain register.
    pub template: Option<WeldMapTemplate>,
    pub columns: Vec<WeldMapColumn>,
}

/// Provenance of the workbook a project exports into. The file itself lives on
/// the server; the client only learns the name and the sheet to fill.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WeldMapTemplate {
    /// Original file name, kept for provenance only.
    pub source: String,
    /// Worksheet to fill. Null means "the sheet the parser found the columns on".
    pub sheet: Option<String>,
}

/// One column of the Weld Map grid. `field` is a canonical name or a name the
/// project chose for a column the app does not know; `header` is the text as
/// written in the client's workbook.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WeldMapColumn {
    pub field: String,
    pub header: String,
    pub order: i32,
    /// Hidden columns stay imported and exported — hiding is a grid concern only.
    pub hidden: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_tokens_are_the_shared_cross_host_wire_shape() {
        let json = serde_json::json!({
            "accessToken": "access",
            "refreshToken": "refresh",
            "accessExpiresAt": "2026-11-30T09:45:37Z",
            "refreshExpiresAt": "2026-12-30T09:45:37Z",
            "orgId": 1,
            "userId": 7,
            "username": "admin",
            "displayName": "Administrator",
            "role": "Admin",
            "projectCodes": ["W2M-DEMO"]
        });
        let tokens: SessionTokens = serde_json::from_value(json).unwrap();
        assert_eq!(tokens.access_token, "access");
        assert_eq!(tokens.refresh_token, "refresh");
        assert_eq!(tokens.user_id, 7);
        assert_eq!(tokens.role, UserRole::Admin);
        assert_eq!(tokens.project_codes, vec!["W2M-DEMO"]);

        let wire = serde_json::to_value(&tokens).unwrap();
        for key in [
            "accessToken",
            "refreshToken",
            "accessExpiresAt",
            "refreshExpiresAt",
            "orgId",
            "userId",
            "username",
            "displayName",
            "role",
            "projectCodes",
        ] {
            assert!(wire.get(key).is_some(), "missing cross-host wire key {key}");
        }
        assert!(wire.get("access_token").is_none());
        assert_eq!(wire["displayName"], "Administrator");
    }

    #[test]
    fn weld_map_settings_use_the_dotnet_camel_case_shape() {
        let envelope: WeldMapSettingsEnvelope = serde_json::from_value(serde_json::json!({
            "version": 7,
            "settings": {
                "schemaVersion": 1,
                "template": { "source": "client.xlsx", "sheet": "WeldMap" },
                "columns": [
                    { "field": "jointNo", "header": "Joint No.", "order": 0, "hidden": false },
                    { "field": "custom1", "header": "Client Code", "order": 1, "hidden": true }
                ]
            }
        }))
        .unwrap();

        assert_eq!(envelope.version, 7);
        let settings = envelope.settings.unwrap();
        assert_eq!(settings.schema_version, 1);
        let template = settings.template.unwrap();
        assert_eq!(template.source, "client.xlsx");
        assert_eq!(template.sheet.as_deref(), Some("WeldMap"));
        assert_eq!(settings.columns.len(), 2);
        assert_eq!(settings.columns[1].header, "Client Code");
        assert!(settings.columns[1].hidden);
    }

    #[test]
    fn weld_map_settings_tolerate_a_missing_block_template_or_sheet() {
        // The endpoint always materialises defaults today; a client must still
        // cope with a bare envelope without inventing configuration.
        let envelope: WeldMapSettingsEnvelope =
            serde_json::from_value(serde_json::json!({ "version": 3, "settings": null })).unwrap();
        assert_eq!(envelope.version, 3);
        assert!(envelope.settings.is_none());

        let settings: WeldMapSettings = serde_json::from_value(serde_json::json!({
            "schemaVersion": 1,
            "template": { "source": "client.xlsx", "sheet": null },
            "columns": []
        }))
        .unwrap();
        assert!(settings.template.unwrap().sheet.is_none());
    }
}
