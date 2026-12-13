//! Wire shapes for the QC Data Control grid.
//!
//! <para>The grid is catalogue-driven: every cell round-trips through the
//! stable `key` of `wms_contract::columns::DATA_CONTROL_COLUMNS`. Keeping the
//! values in a map instead of 104 named fields is deliberate — one catalogue
//! drives the screen, the export and the patch, so adding a column cannot leave
//! two of the three behind.</para>

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Revision of the report document itself, not the joint or its weld map.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReportVersion {
    pub report_id: i64,
    pub version: i32,
}

/// One joint as the Data Control grid sees it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DataControlRowDto {
    /// The newest weld-map row. The patch endpoint checks this id and version
    /// before writing a mutable weld-map field.
    #[serde(rename = "weldMapId")]
    pub weld_map_id: i64,
    #[serde(rename = "drawingNo")]
    pub drawing_no: String,
    #[serde(rename = "jointNo")]
    pub joint_no: String,
    pub version: i32,
    /// Keyed by `DATA_CONTROL_COLUMNS[i].key`. Every catalogue key is present;
    /// an empty string is a blank cell, not a missing column.
    pub values: BTreeMap<String, String>,
    /// Keyed by report kind (for example, Summary); only linked documents.
    #[serde(
        rename = "reportVersions",
        default,
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub report_versions: BTreeMap<String, ReportVersion>,
}

/// The changed cells of one row. A key absent from `values` was not edited;
/// a present key with `null` clears the cell.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DataControlPatch {
    /// The row being edited. Kept in the body because a drawing number may
    /// contain a slash, which a two-segment path could not carry.
    #[serde(rename = "drawingNo")]
    pub drawing_no: String,
    #[serde(rename = "jointNo")]
    pub joint_no: String,
    /// The version the editor read. A mismatch is a 409, not a silent merge.
    pub version: i32,
    pub values: BTreeMap<String, Option<String>>,
    /// The report identities and revisions observed by this editor.
    #[serde(
        rename = "reportVersions",
        default,
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub report_versions: BTreeMap<String, ReportVersion>,
}

/// Many row patches in one request. The server applies them in one transaction
/// and rebuilds the read model once.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DataControlBatchPatch {
    pub rows: Vec<DataControlPatch>,
}
