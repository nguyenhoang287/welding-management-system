//! Pure rules for the per-project Weld Map column catalogue.
//!
//! <para>A project with no configuration uses the canonical 34 columns. A stored
//! block that no longer validates falls back to those defaults rather than leaving
//! the grid with a half-readable header set. The parser and the settings endpoint
//! both call this module, so "which columns exist" has one answer.</para>

use std::collections::BTreeSet;

use sha2::{Digest, Sha256};

pub mod field_sets;

use wms_contract::{WeldMapColumn, WeldMapSettings, WeldMapTemplate};

/// The 34 canonical columns, in the order the client writes them.
pub const COLUMNS: [&str; 34] = [
    "ProjectCode",
    "FacilityCode",
    "Priority",
    "AFCDrawingNo",
    "AFCSheet",
    "AFCRev",
    "WeldMapDrawingNo",
    "WMSheet",
    "WMRev",
    "PieceMarkNo",
    "PieceDescription",
    "PieceMat",
    "PartCat",
    "PieceMarkNo02",
    "PieceDescriptionNo02",
    "Piece2Mat",
    "Piece2Cat",
    "InspectionLevel",
    "StructuralCategory",
    "JointNo",
    "WeldType",
    "CAT",
    "CATCAL",
    "UTLAMPercent",
    "UTPercent",
    "MTPercent",
    "RTPercent",
    "PTPercent",
    "PAUTPercent",
    "LengthWeld",
    "ThicknessWeld",
    "WPSNo",
    "Remark",
    "FabricationType",
];

/// The columns a project may not drop. A required COLUMN may still have empty
/// cells — `PieceMarkNo02` is the common case.
pub const REQUIRED: [&str; 24] = [
    "ProjectCode",
    "FacilityCode",
    "AFCDrawingNo",
    "AFCSheet",
    "AFCRev",
    "WeldMapDrawingNo",
    "WMSheet",
    "WMRev",
    "PieceMarkNo",
    "PieceDescription",
    "PieceMat",
    "PieceMarkNo02",
    "PieceDescriptionNo02",
    "Piece2Mat",
    "Piece2Cat",
    "JointNo",
    "WeldType",
    "UTLAMPercent",
    "UTPercent",
    "MTPercent",
    "RTPercent",
    "PTPercent",
    "PAUTPercent",
    "WPSNo",
];

/// Port of WMS.Domain QacDatasetDefaults.Revision for the Weld Map dataset.
/// The .NET import always hashes the DEFAULT mapping (project dataset edits
/// are not consulted), so a fixed literal would silently keep the old dedupe
/// key when the canonical catalogue changes. Deriving it from COLUMNS keeps
/// the two servers on the same snapshot identity.
pub fn weldmap_default_revision() -> String {
    const KEYS: [&str; 4] = ["ProjectCode", "WeldMapDrawingNo", "JointNo", "PieceMarkNo"];
    const PERCENT: [&str; 6] = [
        "UTLAMPercent",
        "UTPercent",
        "MTPercent",
        "RTPercent",
        "PTPercent",
        "PAUTPercent",
    ];
    let mut lines: Vec<String> = COLUMNS
        .iter()
        .map(|name| {
            let value_type = if PERCENT.contains(name) {
                "Decimal"
            } else {
                "Text"
            };
            let key = if KEYS.contains(name) { "K" } else { "" };
            format!("{name}\u{1f}{name}\u{1f}{value_type}\u{1f}{key}")
        })
        .collect();
    lines.sort();
    let payload = format!("WeldMap\n{}", lines.join("\n"));
    let digest = Sha256::digest(payload.as_bytes());
    format!("map-{}", hex::encode(&digest[..6]))
}
/// Canonical Weld Map field name to the real `weld_map_row` column. The
/// workbook field names are display labels, NOT SQL identifiers; using them
/// verbatim produced a 500 on the first non-snake_case column.
pub fn db_column(field: &str) -> Option<&'static str> {
    Some(match field {
        "ProjectCode" => "project_code",
        "FacilityCode" => "facility_code",
        "Priority" => "priority",
        "AFCDrawingNo" => "afc_drawing_no",
        "AFCSheet" => "afc_sheet",
        "AFCRev" => "afc_rev",
        "WeldMapDrawingNo" => "weld_map_drawing_no",
        "WMSheet" => "wm_sheet",
        "WMRev" => "wm_rev",
        "PieceMarkNo" => "piece_mark_no",
        "PieceDescription" => "piece_description",
        "PieceMat" => "piece_mat",
        "PartCat" => "part_cat",
        "PieceMarkNo02" => "piece_mark_no02",
        "PieceDescriptionNo02" => "piece_description_no02",
        "Piece2Mat" => "piece2_mat",
        "Piece2Cat" => "piece2_cat",
        "InspectionLevel" => "inspection_level",
        "StructuralCategory" => "structural_category",
        "JointNo" => "joint_no",
        "WeldType" => "weld_type",
        "CAT" => "cat",
        "CATCAL" => "catcal",
        "UTLAMPercent" => "utlam_percent",
        "UTPercent" => "ut_percent",
        "MTPercent" => "mt_percent",
        "RTPercent" => "rt_percent",
        "PTPercent" => "pt_percent",
        "PAUTPercent" => "paut_percent",
        "LengthWeld" => "length_weld",
        "ThicknessWeld" => "thickness_weld",
        "WPSNo" => "wps_no",
        "Remark" => "remark",
        "FabricationType" => "fabrication_type",
        _ => return None,
    })
}
pub const CURRENT_SCHEMA_VERSION: i32 = 1;

pub fn is_canonical(field: &str) -> bool {
    COLUMNS.iter().any(|name| name.eq_ignore_ascii_case(field))
}

pub fn is_required(field: &str) -> bool {
    REQUIRED.iter().any(|name| name.eq_ignore_ascii_case(field))
}

pub fn default_settings() -> WeldMapSettings {
    WeldMapSettings {
        schema_version: CURRENT_SCHEMA_VERSION,
        template: None,
        columns: COLUMNS
            .iter()
            .enumerate()
            .map(|(order, name)| WeldMapColumn {
                field: (*name).to_string(),
                header: (*name).to_string(),
                order: order as i32,
                hidden: false,
            })
            .collect(),
    }
}

/// A stored block is used only when it is complete and unambiguous; anything
/// else is a failed configuration, and the canonical default keeps the project
/// usable while the editor shows what to fix.
pub fn effective_settings(stored: Option<&WeldMapSettings>) -> WeldMapSettings {
    match stored {
        Some(settings) if validate(settings).is_empty() => settings.clone(),
        _ => default_settings(),
    }
}

pub fn validate(settings: &WeldMapSettings) -> Vec<String> {
    let mut errors = Vec::new();
    if settings.schema_version != CURRENT_SCHEMA_VERSION {
        errors.push(format!(
            "Unsupported Weld Map settings version {}.",
            settings.schema_version
        ));
    }
    if settings.columns.is_empty() {
        errors.push("The project needs at least one Weld Map column.".into());
        return errors;
    }

    let mut fields: BTreeSet<String> = BTreeSet::new();
    let mut headers: BTreeSet<String> = BTreeSet::new();
    let mut orders: BTreeSet<i32> = BTreeSet::new();
    for column in &settings.columns {
        let field = column.field.trim();
        if field.is_empty() {
            errors.push("A Weld Map column has no field name.".into());
            continue;
        }
        if !fields.insert(field.to_ascii_lowercase()) {
            errors.push(format!("Column '{field}' is listed more than once."));
        }
        // A project-defined column is allowed; a misspelled canonical one is
        // not a new column, it is a typo that would silently stop matching.
        let canonical = COLUMNS.iter().find(|name| name.eq_ignore_ascii_case(field));
        if canonical.is_none() && REQUIRED.iter().any(|name| name.eq_ignore_ascii_case(field)) {
            errors.push(format!("'{field}' is not a Weld Map column."));
        }
        let header = column.header.trim();
        if header.is_empty() {
            errors.push(format!("Column '{field}' has no header text."));
        } else if !headers.insert(header.to_ascii_lowercase()) {
            errors.push(format!("Two columns share the header '{header}'."));
        }
        if !orders.insert(column.order) {
            errors.push(format!(
                "Two columns share the order {}; each column needs its own position.",
                column.order
            ));
        }
    }
    for required in REQUIRED {
        if !fields.contains(&required.to_ascii_lowercase()) {
            errors.push(format!(
                "Required column '{required}' is missing; it cannot be removed from this project."
            ));
        }
    }
    if let Some(template) = &settings.template {
        let source = template.source.trim();
        if source.is_empty() {
            errors.push("The Weld Map template has no source file name.".into());
        } else if std::path::Path::new(source).is_absolute() {
            errors.push(
                "The Weld Map template must be a file name inside the project, not an absolute path."
                    .into(),
            );
        }
    }
    errors
}

/// Parse the stored project JSON block. A corrupt or empty block is not an
/// error to the reader — it is the same as "never configured".
pub fn parse_stored(raw: Option<&serde_json::Value>) -> Option<WeldMapSettings> {
    let value = raw?;
    let settings: WeldMapSettings = serde_json::from_value(value.clone()).ok()?;
    (!settings.columns.is_empty()).then_some(settings)
}

pub fn template(source: &str, sheet: Option<String>) -> WeldMapTemplate {
    WeldMapTemplate {
        source: source.to_string(),
        sheet,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn weldmap_revision_matches_dotnet_default_mapping() {
        // Reference value from a WeldMap batch written by WMS.Server.
        assert_eq!(weldmap_default_revision(), "map-a4ebe409d742");
    }

    #[test]
    fn default_columns_cover_the_catalogue_without_duplicates() {
        let settings = default_settings();
        assert_eq!(settings.columns.len(), COLUMNS.len());
        assert!(validate(&settings).is_empty());
        let mut orders: BTreeSet<_> = BTreeSet::new();
        for column in &settings.columns {
            assert!(orders.insert(column.order));
            assert_eq!(column.field, column.header);
        }
    }

    #[test]
    fn a_removed_required_column_falls_back_to_the_default() {
        let mut settings = default_settings();
        settings.columns.retain(|column| column.field != "WeldType");
        let errors = validate(&settings);
        assert!(
            errors
                .iter()
                .any(|error| error.contains("Required column 'WeldType'"))
        );
        assert_eq!(
            effective_settings(Some(&settings)).columns.len(),
            COLUMNS.len()
        );
    }

    #[test]
    fn a_custom_column_is_allowed_but_duplicate_headers_are_not() {
        let mut settings = default_settings();
        let last = settings.columns.last().unwrap().order + 1;
        settings.columns.push(WeldMapColumn {
            field: "MyField".into(),
            header: "My header".into(),
            order: last,
            hidden: false,
        });
        assert!(validate(&settings).is_empty());
        settings.columns.push(WeldMapColumn {
            field: "OtherField".into(),
            header: "MY HEADER".into(),
            order: last + 1,
            hidden: false,
        });
        assert!(
            validate(&settings)
                .iter()
                .any(|error| error.contains("Two columns share the header"))
        );
    }

    #[test]
    fn a_corrupt_stored_block_reads_as_unconfigured() {
        let raw = serde_json::json!({ "schemaVersion": "wrong" });
        assert!(parse_stored(Some(&raw)).is_none());
        assert!(parse_stored(None).is_none());
    }
}
