//! WPS register wire types.
//!
//! <para>A WPS is two levels: `wps_document` is the head (the WPS number), and
//! every `wps_revision` under it is a complete document with its own welding
//! parameters, status and files. At most one revision per document is
//! `Approved`; approving a new one obsoletes the previous one.</para>
//!
//! <para>The register list shows ONE revision per WPS: the approved one when it
//! exists, otherwise the newest. The detail carries every revision.</para>

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

/// One row of the WPS register list.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WpsListRow {
    pub id: i64,
    pub wps_no: String,
    pub subcontractor: Option<String>,
    /// The revision the row displays: approved first, else the newest.
    pub revision_id: Option<i64>,
    pub revision: Option<String>,
    pub process: Option<String>,
    pub discipline: Option<String>,
    pub status: Option<String>,
    pub file_count: i64,
    pub has_primary_pdf: bool,
    pub remark: Option<String>,
    /// Version of the WPS HEAD, the row a rename or a delete addresses.
    pub version: i32,
}

/// One WPS head with every live revision.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WpsDocumentDto {
    pub id: i64,
    pub wps_no: String,
    pub subcontractor: Option<String>,
    pub version: i32,
    pub revisions: Vec<WpsRevisionDto>,
}

/// One revision: a complete WPS document.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WpsRevisionDto {
    pub id: i64,
    pub revision: String,
    pub title: String,
    pub discipline: Option<String>,
    pub standard_code: Option<String>,
    pub process: Option<String>,
    pub position: Option<String>,
    pub joint_type: Option<String>,
    pub base_material: Option<String>,
    pub p_no: Option<String>,
    pub group_no: Option<String>,
    pub thickness_range: Option<String>,
    pub od_range: Option<String>,
    pub backing: Option<String>,
    pub consumable_range: Option<String>,
    pub preheat: Option<String>,
    pub interpass_temperature: Option<String>,
    pub pwht: Option<String>,
    pub shielding_gas: Option<String>,
    pub issued_date: Option<NaiveDate>,
    pub approval_date: Option<NaiveDate>,
    pub effective_date: Option<NaiveDate>,
    pub issuer: Option<String>,
    pub approver: Option<String>,
    pub notes: Option<String>,
    pub status: String,
    pub version: i32,
    pub files: Vec<WpsFileDto>,
}

/// One file attached to a revision. The bytes live on the server's file root;
/// this is the metadata the register lists.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WpsFileDto {
    pub id: i64,
    pub kind: String,
    pub original_name: String,
    pub rel_path: String,
    pub extension: String,
    pub mime_type: Option<String>,
    pub size_bytes: i32,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateWpsDocumentRequest {
    pub wps_no: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subcontractor: Option<String>,
}

/// `None` means "leave it alone"; an empty string clears the value, the same
/// convention the other registers use.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateWpsDocumentRequest {
    pub version: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wps_no: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subcontractor: Option<String>,
}

/// Every field a revision can carry. Used by both create and update; the
/// server merges `None` with the stored value on update.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WpsRevisionFields {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discipline: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub standard_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub joint_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_material: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub p_no: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_no: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thickness_range: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub od_range: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backing: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub consumable_range: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preheat: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interpass_temperature: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pwht: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shielding_gas: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issued_date: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_date: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_date: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issuer: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approver: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateWpsRevisionRequest {
    /// Copy every field of this revision before applying the fields below.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clone_from_revision_id: Option<i64>,
    #[serde(flatten)]
    pub fields: WpsRevisionFields,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateWpsRevisionRequest {
    pub version: i32,
    #[serde(flatten)]
    pub fields: WpsRevisionFields,
}

/// The version the caller saw when it decided to approve or obsolete.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WpsRevisionActionRequest {
    pub version: i32,
}

/// The link between one joint and the WPS revision it uses.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WpsUsageJoint {
    pub drawing_no: String,
    pub joint_no: String,
    pub wps_no_raw: Option<String>,
    pub needs_review: bool,
    /// Filled when the joint is already linked: the revision it uses.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision_status: Option<String>,
}

/// A group of joints whose weld-map WPS number could not be resolved.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WpsReviewGroup {
    pub wps_no_raw: String,
    pub joint_count: i64,
    pub joints: Vec<WpsUsageJoint>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolveWpsReviewRequest {
    pub wps_no_raw: String,
    pub revision_id: i64,
}
