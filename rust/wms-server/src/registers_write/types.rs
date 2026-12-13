use super::*;

// ================================================================== WELDERS

#[derive(Debug, Clone)]
pub struct WelderRow {
    pub id: i64,
    pub org_id: i64,
    pub name: String,
    pub dob: Option<chrono::NaiveDate>,
    pub id_number: Option<String>,
    pub phone: Option<String>,
    pub photo_rel: Option<String>,
    pub notes: Option<String>,
    pub status: String,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub created_by: Option<i64>,
    pub updated_at: chrono::DateTime<chrono::Utc>,
    pub updated_by: Option<i64>,
    pub version: i32,
}

pub(super) const WELDER_COLUMNS: &str = "id, org_id, name, dob, id_number, phone, photo_rel, notes, status, \
     created_at, created_by, updated_at, updated_by, version";

/// The one welder, shaped as the contract's `WelderDto` (api-contract §3.1).
/// Timestamps go through the .NET UTC formatter the read routes use, so a row
/// written and then listed answers with the same wire shape.
#[derive(Debug, Serialize)]
pub struct WelderDto {
    pub id: i64,
    pub name: String,
    pub dob: Option<chrono::NaiveDate>,
    #[serde(rename = "idNumber")]
    pub id_number: Option<String>,
    pub phone: Option<String>,
    #[serde(rename = "photoRel")]
    pub photo_rel: Option<String>,
    pub notes: Option<String>,
    pub status: String,
    #[serde(rename = "createdAt")]
    pub created_at: Value,
    #[serde(rename = "createdBy")]
    pub created_by: Option<i64>,
    #[serde(rename = "updatedAt")]
    pub updated_at: Value,
    #[serde(rename = "updatedBy")]
    pub updated_by: Option<i64>,
    pub version: i32,
}

/// The body of "add a welder to the roster" (api-contract §3.1). The name is
/// the only required field; every field is `Option` because the .NET minimal
/// API binds a missing JSON member of the record as null and the domain rule,
/// not the deserializer, refuses an empty name.
#[derive(Debug, Clone, Deserialize)]
pub struct CreateWelderRequest {
    #[serde(default, alias = "Name")]
    pub name: Option<String>,
    #[serde(default)]
    pub dob: Option<chrono::NaiveDate>,
    #[serde(rename = "idNumber", alias = "IdNumber", default)]
    pub id_number: Option<String>,
    #[serde(default)]
    pub phone: Option<String>,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
}

/// The body of "change a welder". Absent fields stay as they are; a stale
/// `version` is the 409.
#[derive(Debug, Clone, Deserialize)]
pub struct UpdateWelderRequest {
    pub version: i32,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub dob: Option<chrono::NaiveDate>,
    #[serde(rename = "idNumber", default)]
    pub id_number: Option<String>,
    #[serde(default)]
    pub phone: Option<String>,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
}

/// The body of a register DELETE: the version the caller was looking at.
#[derive(Debug, Clone, Deserialize)]
pub struct DeleteRegisterRowRequest {
    pub version: i32,
}

// ============================================================= CERTIFICATES

#[derive(Debug, Clone)]
pub struct CertificateRow {
    pub id: i64,
    pub org_id: i64,
    pub welder_id: i64,
    pub discipline: String,
    pub process: String,
    pub position: String,
    pub code: String,
    pub base_metal: Option<String>,
    pub od_range: Option<String>,
    pub thickness_range: Option<String>,
    pub backing: Option<String>,
    pub consumable_range: Option<String>,
    pub date_of_test: chrono::NaiveDate,
    pub valid_until: chrono::NaiveDate,
    pub expiry_date: Option<chrono::NaiveDate>,
    pub issuer_cert_no: Option<String>,
    pub wqt_ref: Option<String>,
    pub issued_in_project: Option<String>,
    pub origin: String,
    pub qualified_position: Option<String>,
    pub note: Option<String>,
    pub superseded_by: Option<i64>,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub created_by: Option<i64>,
    pub updated_at: chrono::DateTime<chrono::Utc>,
    pub updated_by: Option<i64>,
    pub version: i32,
}

pub(super) const CERT_COLUMNS: &str = "id, org_id, welder_id, discipline, process, \"position\", code, \
     base_metal, od_range, thickness_range, backing, consumable_range, date_of_test, \
     valid_until, expiry_date, issuer_cert_no, wqt_ref, issued_in_project, origin, \
     qualified_position, note, superseded_by, created_at, created_by, updated_at, \
     updated_by, version";

/// One qualification. `status` is COMPUTED from the dates — never stored,
/// because a stored status is a status that can go stale. The precedence is
/// the same SQL CASE the list endpoint runs: Superseded > Expired > Expiring
/// Soon > Active. A company-level certificate has no demob state; that state
/// belongs to a project's register entry.
#[derive(Debug, Serialize)]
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
    pub date_of_test: chrono::NaiveDate,
    #[serde(rename = "validUntil")]
    pub valid_until: chrono::NaiveDate,
    #[serde(rename = "expiryDate")]
    pub expiry_date: Option<chrono::NaiveDate>,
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
    pub created_at: Value,
    #[serde(rename = "createdBy")]
    pub created_by: Option<i64>,
    #[serde(rename = "updatedAt")]
    pub updated_at: Value,
    #[serde(rename = "updatedBy")]
    pub updated_by: Option<i64>,
    pub version: i32,
}

/// The body of "add a qualification to a welder" (api-contract §3.1).
#[derive(Debug, Clone, Deserialize)]
pub struct CreateCertificateRequest {
    #[serde(default)]
    pub discipline: Option<String>,
    #[serde(default)]
    pub process: Option<String>,
    #[serde(default)]
    pub position: Option<String>,
    #[serde(default)]
    pub code: Option<String>,
    #[serde(rename = "dateOfTest", default)]
    pub date_of_test: Option<chrono::NaiveDate>,
    #[serde(rename = "validUntil", default)]
    pub valid_until: Option<chrono::NaiveDate>,
    #[serde(rename = "baseMetal", default)]
    pub base_metal: Option<String>,
    #[serde(rename = "odRange", default)]
    pub od_range: Option<String>,
    #[serde(rename = "thicknessRange", default)]
    pub thickness_range: Option<String>,
    #[serde(default)]
    pub backing: Option<String>,
    #[serde(rename = "consumableRange", default)]
    pub consumable_range: Option<String>,
    #[serde(rename = "expiryDate", default)]
    pub expiry_date: Option<chrono::NaiveDate>,
    #[serde(rename = "issuerCertNo", default)]
    pub issuer_cert_no: Option<String>,
    #[serde(rename = "wqtRef", default)]
    pub wqt_ref: Option<String>,
    #[serde(rename = "issuedInProject", default)]
    pub issued_in_project: Option<String>,
    #[serde(default)]
    pub origin: Option<String>,
    #[serde(rename = "qualifiedPosition", default)]
    pub qualified_position: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
}

/// The body of "change a qualification". Absent fields stay as they are.
#[derive(Debug, Clone, Deserialize)]
pub struct UpdateCertificateRequest {
    pub version: i32,
    #[serde(default)]
    pub discipline: Option<String>,
    #[serde(default)]
    pub process: Option<String>,
    #[serde(default)]
    pub position: Option<String>,
    #[serde(default)]
    pub code: Option<String>,
    #[serde(rename = "dateOfTest", default)]
    pub date_of_test: Option<chrono::NaiveDate>,
    #[serde(rename = "validUntil", default)]
    pub valid_until: Option<chrono::NaiveDate>,
    #[serde(rename = "baseMetal", default)]
    pub base_metal: Option<String>,
    #[serde(rename = "odRange", default)]
    pub od_range: Option<String>,
    #[serde(rename = "thicknessRange", default)]
    pub thickness_range: Option<String>,
    #[serde(default)]
    pub backing: Option<String>,
    #[serde(rename = "consumableRange", default)]
    pub consumable_range: Option<String>,
    #[serde(rename = "expiryDate", default)]
    pub expiry_date: Option<chrono::NaiveDate>,
    #[serde(rename = "issuerCertNo", default)]
    pub issuer_cert_no: Option<String>,
    #[serde(rename = "wqtRef", default)]
    pub wqt_ref: Option<String>,
    #[serde(rename = "issuedInProject", default)]
    pub issued_in_project: Option<String>,
    #[serde(default)]
    pub origin: Option<String>,
    #[serde(rename = "qualifiedPosition", default)]
    pub qualified_position: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
}

/// When the certificate expires, and whether the value the client sent is the
/// one the policy allows — the port of `PeopleService.ResolveValidUntil`. Two
/// rules, and they are NOT the same rule: Valid Until is the policy date for
/// a qualification EARNED here (date of test + 180, exactly), while the
/// printed expiry date is the issuing body's own suggestion.
#[allow(clippy::type_complexity)]
// ================================================================ DRAWINGS
#[derive(Debug, Clone)]
pub struct DrawingRow {
    pub id: i64,
    pub project_id: i64,
    pub number: String,
    pub revision: String,
    pub title: Option<String>,
    pub discipline: Option<String>,
    pub status: String,
    pub issue_date: Option<chrono::NaiveDate>,
    pub received_date: Option<chrono::NaiveDate>,
    pub supersedes_id: Option<i64>,
    pub file_rel: Option<String>,
    pub file_blob_sha256: Option<String>,
    pub file_bytes: Option<i32>,
    pub notes: Option<String>,
    pub extra_json: Option<Value>,
    pub updated_at: chrono::DateTime<chrono::Utc>,
    pub updated_by: Option<i64>,
    pub version: i32,
}

pub(super) const DRAWING_COLUMNS: &str = "id, project_id, number, revision, title, discipline, status, \
     issue_date, received_date, supersedes_id, file_rel, file_blob_sha256, file_bytes, notes, \
     extra_json, updated_at, updated_by, version";

/// One drawing, as the contract's `DrawingDto` (api-contract §3.4). The extra
/// values are the project's custom columns — present only when the row holds
/// some.
#[derive(Debug, Serialize)]
pub struct DrawingDto {
    pub id: i64,
    pub number: String,
    pub revision: String,
    pub title: Option<String>,
    pub discipline: Option<String>,
    pub status: String,
    #[serde(rename = "issueDate")]
    pub issue_date: Option<chrono::NaiveDate>,
    #[serde(rename = "receivedDate")]
    pub received_date: Option<chrono::NaiveDate>,
    #[serde(rename = "supersedesId")]
    pub supersedes_id: Option<i64>,
    #[serde(rename = "fileRel")]
    pub file_rel: Option<String>,
    #[serde(rename = "fileBlobSha256")]
    pub file_blob_sha256: Option<String>,
    #[serde(rename = "fileBytes")]
    pub file_bytes: Option<i32>,
    pub notes: Option<String>,
    pub extra: Option<Value>,
    pub version: i32,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CreateDrawingRequest {
    #[serde(default)]
    pub number: Option<String>,
    #[serde(default)]
    pub revision: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub discipline: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(rename = "issueDate", default)]
    pub issue_date: Option<chrono::NaiveDate>,
    #[serde(rename = "receivedDate", default)]
    pub received_date: Option<chrono::NaiveDate>,
    #[serde(rename = "supersedesId", default)]
    pub supersedes_id: Option<i64>,
    #[serde(rename = "fileRel", default)]
    pub file_rel: Option<String>,
    #[serde(rename = "fileBlobSha256", default)]
    pub file_blob_sha256: Option<String>,
    #[serde(rename = "fileBytes", default)]
    pub file_bytes: Option<i32>,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default)]
    pub extra: Option<serde_json::Map<String, Value>>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct UpdateDrawingRequest {
    pub version: i32,
    #[serde(default)]
    pub number: Option<String>,
    #[serde(default)]
    pub revision: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub discipline: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(
        rename = "issueDate",
        default,
        deserialize_with = "wms_contract::registers::deserialize_present"
    )]
    pub issue_date: Option<Option<chrono::NaiveDate>>,
    #[serde(
        rename = "receivedDate",
        default,
        deserialize_with = "wms_contract::registers::deserialize_present"
    )]
    pub received_date: Option<Option<chrono::NaiveDate>>,
    #[serde(
        rename = "supersedesId",
        default,
        deserialize_with = "wms_contract::registers::deserialize_present"
    )]
    pub supersedes_id: Option<Option<i64>>,
    #[serde(rename = "fileRel", default)]
    pub file_rel: Option<String>,
    #[serde(rename = "fileBlobSha256", default)]
    pub file_blob_sha256: Option<String>,
    #[serde(rename = "fileBytes", default)]
    pub file_bytes: Option<i32>,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default)]
    pub extra: Option<serde_json::Map<String, Value>>,
}

// ================================================================ PROJECTS

/// The full project row the write path needs: the summary fields plus the
/// bookkeeping a 409 body names. `ProjectRef` (the read pilot's shape) does
/// not carry them, so this is the write's own row.
#[derive(Debug, Clone)]
pub struct ProjectRow {
    pub id: i64,
    pub org_id: i64,
    pub code: String,
    pub name: String,
    pub client: String,
    pub location: String,
    pub site: String,
    pub timezone: String,
    pub id_prefix: String,
    pub id_width: i32,
    pub cert_no_prefix: String,
    pub cert_no_width: i32,
    pub updated_at: chrono::DateTime<chrono::Utc>,
    pub updated_by: Option<i64>,
    pub version: i32,
}

pub(super) const PROJECT_COLUMNS: &str = "id, org_id, code, name, client, location, site, timezone, \
     id_prefix, id_width, cert_no_prefix, cert_no_width, updated_at, updated_by, version";

#[derive(Debug, Clone, Deserialize)]
pub struct CreateProjectRequest {
    #[serde(default)]
    pub code: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub client: Option<String>,
    #[serde(default)]
    pub location: Option<String>,
    #[serde(default)]
    pub site: Option<String>,
    #[serde(rename = "idPrefix", default)]
    pub id_prefix: Option<String>,
    #[serde(rename = "idWidth", default)]
    pub id_width: Option<i32>,
    #[serde(rename = "certNoPrefix", default)]
    pub cert_no_prefix: Option<String>,
    #[serde(rename = "certNoWidth", default)]
    pub cert_no_width: Option<i32>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct UpdateProjectRequest {
    pub version: i32,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub client: Option<String>,
    #[serde(default)]
    pub location: Option<String>,
    #[serde(default)]
    pub site: Option<String>,
    #[serde(rename = "idPrefix", default)]
    pub id_prefix: Option<String>,
    #[serde(rename = "idWidth", default)]
    pub id_width: Option<i32>,
    #[serde(rename = "certNoPrefix", default)]
    pub cert_no_prefix: Option<String>,
    #[serde(rename = "certNoWidth", default)]
    pub cert_no_width: Option<i32>,
}

// The two project lookups the id-addressed routes need are the write pilot's:
// `find_project_by_code` (org-scoped 404) and `find_project_by_id` (the row's
// own project, org-scoped) — imported from `crate::materials` above, one copy
// of the fence, never two.
