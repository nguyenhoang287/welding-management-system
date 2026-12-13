use crate::time::serialize as wire_time;
use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use crate::JointStage;

/// With serde default on the field, None means absent, Some(None) means null,
/// and Some(Some(value)) means replace. Never use Option::or to merge these.
pub fn deserialize_present<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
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
    pub status: Option<crate::JointStageStatus>,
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
    pub client: String,
    pub location: String,
    pub today: NaiveDate,
    #[serde(rename = "generatedAtUtc")]
    #[serde(serialize_with = "wire_time")]
    pub generated_at_utc: DateTime<Utc>,
    pub pipeline: DashboardPipelineDto,
    pub alerts: DashboardAlertsDto,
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
    pub extra: Option<serde_json::Value>,
    #[serde(rename = "createdAt")]
    #[serde(serialize_with = "wire_time")]
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChangeFeedItem {
    pub id: i64,
    pub entity: String,
    #[serde(rename = "entityId")]
    pub entity_id: i64,
    pub operation: String,
    #[serde(rename = "changedAt")]
    #[serde(serialize_with = "wire_time")]
    pub changed_at: DateTime<Utc>,
    #[serde(rename = "projectCode")]
    pub project_code: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChangeFeedPage {
    pub items: Vec<ChangeFeedItem>,
    pub cursor: Option<String>,
    #[serde(rename = "hasMore")]
    pub has_more: bool,
}

/// Create a welder. The name is the only required field, and the server assigns
/// everything else — including the id the client never guesses.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CreateWelderRequest {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dob: Option<NaiveDate>,
    #[serde(rename = "idNumber", skip_serializing_if = "Option::is_none")]
    pub id_number: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phone: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
}

/// Change a welder. `version` is the version the client is looking at; a stale one
/// is refused with 409.
///
/// <para>Every field is `Option` and `None` means "leave it as it is" — the server
/// treats an absent field as "not mentioned", so a form that only edits the phone
/// number cannot wipe the notes. This is Presence-based on purpose; see AGENTS.md
/// on why `SET col = EXCLUDED.col` across the board was a data-loss bug.</para>
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UpdateWelderRequest {
    pub version: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dob: Option<NaiveDate>,
    #[serde(rename = "idNumber", skip_serializing_if = "Option::is_none")]
    pub id_number: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phone: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
}

/// The body of a DELETE. A delete carries the version the client saw, so deleting
/// a row somebody else changed is refused rather than done.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeleteRegisterRowRequest {
    pub version: i32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CreateMaterialRequest {
    #[serde(rename = "heatNo")]
    pub heat_no: String,
    #[serde(rename = "mtcNo", skip_serializing_if = "Option::is_none")]
    pub mtc_no: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub grade: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spec: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub qty: Option<rust_decimal::Decimal>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    #[serde(rename = "receivedDate", skip_serializing_if = "Option::is_none")]
    pub received_date: Option<NaiveDate>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UpdateMaterialRequest {
    pub version: i32,
    #[serde(rename = "heatNo", skip_serializing_if = "Option::is_none")]
    pub heat_no: Option<String>,
    #[serde(rename = "mtcNo", skip_serializing_if = "Option::is_none")]
    pub mtc_no: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub grade: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spec: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<String>,
    #[serde(
        default,
        deserialize_with = "deserialize_present",
        skip_serializing_if = "Option::is_none"
    )]
    pub qty: Option<Option<rust_decimal::Decimal>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    #[serde(
        rename = "receivedDate",
        default,
        deserialize_with = "deserialize_present",
        skip_serializing_if = "Option::is_none"
    )]
    pub received_date: Option<Option<NaiveDate>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CreateDrawingRequest {
    pub number: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub discipline: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(rename = "issueDate", skip_serializing_if = "Option::is_none")]
    pub issue_date: Option<NaiveDate>,
    #[serde(rename = "receivedDate", skip_serializing_if = "Option::is_none")]
    pub received_date: Option<NaiveDate>,
    #[serde(rename = "supersedesId", skip_serializing_if = "Option::is_none")]
    pub supersedes_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UpdateDrawingRequest {
    pub version: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub number: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub discipline: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(
        rename = "issueDate",
        default,
        deserialize_with = "deserialize_present",
        skip_serializing_if = "Option::is_none"
    )]
    pub issue_date: Option<Option<NaiveDate>>,
    #[serde(
        rename = "receivedDate",
        default,
        deserialize_with = "deserialize_present",
        skip_serializing_if = "Option::is_none"
    )]
    pub received_date: Option<Option<NaiveDate>>,
    #[serde(
        rename = "supersedesId",
        default,
        deserialize_with = "deserialize_present",
        skip_serializing_if = "Option::is_none"
    )]
    pub supersedes_id: Option<Option<i64>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CreateCertificateRequest {
    pub discipline: String,
    pub process: String,
    pub position: String,
    pub code: String,
    #[serde(rename = "dateOfTest")]
    pub date_of_test: NaiveDate,
    #[serde(rename = "validUntil", skip_serializing_if = "Option::is_none")]
    pub valid_until: Option<NaiveDate>,
    #[serde(rename = "baseMetal", skip_serializing_if = "Option::is_none")]
    pub base_metal: Option<String>,
    #[serde(rename = "odRange", skip_serializing_if = "Option::is_none")]
    pub od_range: Option<String>,
    #[serde(rename = "thicknessRange", skip_serializing_if = "Option::is_none")]
    pub thickness_range: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backing: Option<String>,
    #[serde(rename = "consumableRange", skip_serializing_if = "Option::is_none")]
    pub consumable_range: Option<String>,
    #[serde(rename = "expiryDate", skip_serializing_if = "Option::is_none")]
    pub expiry_date: Option<NaiveDate>,
    #[serde(rename = "issuerCertNo", skip_serializing_if = "Option::is_none")]
    pub issuer_cert_no: Option<String>,
    #[serde(rename = "wqtRef", skip_serializing_if = "Option::is_none")]
    pub wqt_ref: Option<String>,
    #[serde(rename = "issuedInProject", skip_serializing_if = "Option::is_none")]
    pub issued_in_project: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    #[serde(rename = "qualifiedPosition", skip_serializing_if = "Option::is_none")]
    pub qualified_position: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UpdateCertificateRequest {
    pub version: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub discipline: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub process: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub position: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(rename = "dateOfTest", skip_serializing_if = "Option::is_none")]
    pub date_of_test: Option<NaiveDate>,
    #[serde(rename = "validUntil", skip_serializing_if = "Option::is_none")]
    pub valid_until: Option<NaiveDate>,
    #[serde(rename = "baseMetal", skip_serializing_if = "Option::is_none")]
    pub base_metal: Option<String>,
    #[serde(rename = "odRange", skip_serializing_if = "Option::is_none")]
    pub od_range: Option<String>,
    #[serde(rename = "thicknessRange", skip_serializing_if = "Option::is_none")]
    pub thickness_range: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backing: Option<String>,
    #[serde(rename = "consumableRange", skip_serializing_if = "Option::is_none")]
    pub consumable_range: Option<String>,
    #[serde(rename = "expiryDate", skip_serializing_if = "Option::is_none")]
    pub expiry_date: Option<NaiveDate>,
    #[serde(rename = "issuerCertNo", skip_serializing_if = "Option::is_none")]
    pub issuer_cert_no: Option<String>,
    #[serde(rename = "wqtRef", skip_serializing_if = "Option::is_none")]
    pub wqt_ref: Option<String>,
    #[serde(rename = "issuedInProject", skip_serializing_if = "Option::is_none")]
    pub issued_in_project: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    #[serde(rename = "qualifiedPosition", skip_serializing_if = "Option::is_none")]
    pub qualified_position: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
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
pub struct MaterialDto {
    pub id: i64,
    #[serde(rename = "heatNo")]
    pub heat_no: String,
    #[serde(rename = "mtcNo")]
    pub mtc_no: Option<String>,
    pub description: Option<String>,
    pub grade: Option<String>,
    pub spec: Option<String>,
    pub size: Option<String>,
    pub qty: Option<rust_decimal::Decimal>,
    pub unit: Option<String>,
    #[serde(rename = "receivedDate")]
    pub received_date: Option<NaiveDate>,
    pub location: Option<String>,
    pub extra: Option<serde_json::Value>,
    pub version: i32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DrawingDto {
    pub id: i64,
    pub number: String,
    pub revision: String,
    pub title: Option<String>,
    pub discipline: Option<String>,
    pub status: String,
    #[serde(rename = "issueDate")]
    pub issue_date: Option<NaiveDate>,
    #[serde(rename = "receivedDate")]
    pub received_date: Option<NaiveDate>,
    #[serde(rename = "supersedesId")]
    pub supersedes_id: Option<i64>,
    #[serde(rename = "fileRel")]
    pub file_rel: Option<String>,
    #[serde(rename = "fileBlobSha256")]
    pub file_blob_sha256: Option<String>,
    #[serde(rename = "fileBytes")]
    pub file_bytes: Option<i32>,
    pub notes: Option<String>,
    pub extra: Option<serde_json::Value>,
    pub version: i32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WelderDto {
    pub id: i64,
    pub name: String,
    pub dob: Option<NaiveDate>,
    #[serde(rename = "idNumber")]
    pub id_number: Option<String>,
    pub phone: Option<String>,
    #[serde(rename = "photoRel")]
    pub photo_rel: Option<String>,
    pub notes: Option<String>,
    pub status: String,
    #[serde(rename = "createdAt")]
    #[serde(serialize_with = "wire_time")]
    pub created_at: DateTime<Utc>,
    #[serde(rename = "createdBy")]
    pub created_by: Option<i64>,
    #[serde(rename = "updatedAt")]
    #[serde(serialize_with = "wire_time")]
    pub updated_at: DateTime<Utc>,
    #[serde(rename = "updatedBy")]
    pub updated_by: Option<i64>,
    pub version: i32,
}

/// The certificate register is COMPANY-wide, so it names the welder by id and
/// carries `validUntil` as the date the register shows. `status` is derived by the
/// server (dates + overrides); the client must never compute its own copy.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CertificateDto {
    pub id: i64,
    #[serde(rename = "welderId")]
    pub welder_id: i64,
    pub discipline: String,
    pub process: String,
    pub position: String,
    pub code: String,
    #[serde(rename = "baseMetal")]
    pub base_metal: Option<String>,
    #[serde(rename = "odRange")]
    pub od_range: Option<String>,
    #[serde(rename = "thicknessRange")]
    pub thickness_range: Option<String>,
    pub backing: Option<String>,
    #[serde(rename = "consumableRange")]
    pub consumable_range: Option<String>,
    #[serde(rename = "dateOfTest")]
    pub date_of_test: NaiveDate,
    #[serde(rename = "validUntil")]
    pub valid_until: NaiveDate,
    #[serde(rename = "expiryDate")]
    pub expiry_date: Option<NaiveDate>,
    #[serde(rename = "issuerCertNo")]
    pub issuer_cert_no: Option<String>,
    #[serde(rename = "wqtRef")]
    pub wqt_ref: Option<String>,
    #[serde(rename = "issuedInProject")]
    pub issued_in_project: Option<String>,
    pub origin: String,
    #[serde(rename = "qualifiedPosition")]
    pub qualified_position: Option<String>,
    pub note: Option<String>,
    #[serde(rename = "supersededBy")]
    pub superseded_by: Option<i64>,
    pub status: String,
    #[serde(rename = "createdAt")]
    #[serde(serialize_with = "wire_time")]
    pub created_at: DateTime<Utc>,
    #[serde(rename = "createdBy")]
    pub created_by: Option<i64>,
    #[serde(rename = "updatedAt")]
    #[serde(serialize_with = "wire_time")]
    pub updated_at: DateTime<Utc>,
    #[serde(rename = "updatedBy")]
    pub updated_by: Option<i64>,
    pub version: i32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImportReport {
    #[serde(rename = "rowCount")]
    pub row_count: i32,
    pub created: i32,
    pub updated: i32,
    pub warnings: Vec<String>,
}

/// The weld-map endpoint merges a workbook into an existing dataset; it does not
/// report created/updated counts like the register imports do.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WeldMapImportReport {
    #[serde(rename = "batchId")]
    pub batch_id: i64,
    #[serde(rename = "sourceName")]
    pub source_name: String,
    #[serde(rename = "rowCount")]
    pub row_count: i32,
    #[serde(rename = "sheetName")]
    pub sheet_name: String,
    #[serde(rename = "headerRow")]
    pub header_row: i32,
    pub warnings: Vec<String>,
}

pub type ExtraMap = BTreeMap<String, serde_json::Value>;

#[cfg(test)]
mod tests {
    use super::WeldMapImportReport;

    #[test]
    fn the_weld_map_import_result_uses_the_server_shape() {
        let report: WeldMapImportReport = serde_json::from_value(serde_json::json!({
            "batchId": 42,
            "sourceName": "weld-map.xlsx",
            "rowCount": 6,
            "sheetName": "WeldMap",
            "headerRow": 4,
            "warnings": ["missing optional column"]
        }))
        .unwrap();
        assert_eq!(report.batch_id, 42);
        assert_eq!(report.row_count, 6);
        assert_eq!(report.header_row, 4);
        assert_eq!(report.warnings, ["missing optional column"]);
    }
}

#[cfg(test)]
mod nullable_patch_tests {
    use super::*;
    use serde_json::{from_value, json, to_value};

    #[test]
    fn absent_clear_and_set_are_distinct_on_the_wire() {
        let absent: UpdateMaterialRequest = from_value(json!({"version":1})).unwrap();
        let cleared: UpdateMaterialRequest =
            from_value(json!({"version":1,"qty":null,"receivedDate":null})).unwrap();
        let set: UpdateMaterialRequest =
            from_value(json!({"version":1,"qty":12.5,"receivedDate":"2026-12-13"})).unwrap();
        assert_eq!((absent.qty, absent.received_date), (None, None));
        assert_eq!(
            (cleared.qty, cleared.received_date),
            (Some(None), Some(None))
        );
        assert_eq!(set.qty.unwrap().unwrap().to_string(), "12.5");
        assert_eq!(
            set.received_date.unwrap().unwrap().to_string(),
            "2026-12-13"
        );
        assert!(to_value(absent).unwrap().get("qty").is_none());
        assert!(to_value(cleared).unwrap().get("qty").unwrap().is_null());

        let drawing: UpdateDrawingRequest =
            from_value(json!({"version":1,"issueDate":null,"supersedesId":null})).unwrap();
        assert_eq!(drawing.issue_date, Some(None));
        assert_eq!(drawing.received_date, None);
        assert_eq!(drawing.supersedes_id, Some(None));
        assert!(
            to_value(drawing)
                .unwrap()
                .get("supersedesId")
                .unwrap()
                .is_null()
        );
    }
}
