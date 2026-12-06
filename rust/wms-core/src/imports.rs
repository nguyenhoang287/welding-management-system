//! Spreadsheet-neutral import primitives shared by the parsers.
//!
//! <para>The FILE is not the DOMAIN. `wms-file` turns an .xlsx into this grid;
//! every rule about headers, source rows, decimal separators and dates lives
//! here. Ports of the .NET `ExcelGrid`/`ImportCells` helpers so an import
//! refuses the same rows with the same numbers the operator sees in Excel.</para>

use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::str::FromStr;

pub mod certificate_parser;
pub mod data_control_import;
pub mod parsers;
pub mod qc_import;
pub mod stage_import;
pub mod weldmap_parser;
pub mod wps_import;
pub use certificate_parser::{CertificateImportRow, parse_certificates};
pub use parsers::{
    DRAWING_COLUMNS, DrawingImportRow, MATERIAL_COLUMNS, MaterialImportRow, ParseResult,
    parse_drawings, parse_materials,
};
pub use wps_import::{WPS_COLUMNS, WpsImportRow, parse_wps};

/// One cell as text. Empty cells are `None`, as in .NET's `ExcelGrid`.
pub type Cell = Option<String>;

/// One worksheet reduced to rows with their real Excel row numbers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Grid {
    pub sheet_name: String,
    pub rows: Vec<GridRow>,
}

/// A row with its 1-based Excel number. Keeping the number here is what lets a
/// refusal say "row 4" even when blank title rows precede the header.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GridRow {
    pub source_row: usize,
    pub cells: Vec<Cell>,
}

/// One field-level problem on one spreadsheet row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportRowIssue {
    pub source_row: usize,
    pub field: String,
    pub message: String,
}

impl ImportRowIssue {
    pub fn new(source_row: usize, field: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            source_row,
            field: field.into(),
            message: message.into(),
        }
    }
}

/// One custom column a project added to an entity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomFieldDef {
    pub key: String,
    pub label: String,
    #[serde(rename = "type")]
    pub field_type: String,
    pub order: i32,
}

impl CustomFieldDef {
    pub const TEXT: &'static str = "Text";
    pub const NUMBER: &'static str = "Number";
    pub const DATE: &'static str = "Date";
}

/// The column shape of one entity in one project.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntityFieldSet {
    #[serde(rename = "hiddenColumns", default)]
    pub hidden_columns: Vec<String>,
    #[serde(rename = "customFields", default)]
    pub custom_fields: Vec<CustomFieldDef>,
}

impl EntityFieldSet {
    pub const DRAWING: &'static str = "Drawing";
    pub const MATERIAL: &'static str = "Material";
}

/// Header/date/decimal helpers ported from `ImportCells`.
pub struct ImportCells;

impl ImportCells {
    /// Lowercase, remove apostrophes, punctuation to spaces, collapse spaces.
    pub fn normalize_header(raw: Option<&str>) -> String {
        let mut out = String::new();
        let mut in_space = false;
        for character in raw.unwrap_or_default().trim().chars() {
            let lower = character.to_ascii_lowercase();
            if lower.is_ascii_alphanumeric() {
                if in_space && !out.is_empty() {
                    out.push(' ');
                }
                out.push(lower);
                in_space = false;
            } else if lower == '\'' {
                continue;
            } else {
                in_space = true;
            }
        }
        out.trim().to_string()
    }

    /// `(spaced, joined)` keys: "Heat no" → ("heat no", "heatno").
    pub fn header_key(raw: Option<&str>) -> (String, String) {
        let spaced = Self::normalize_header(raw);
        let joined = spaced.replace(' ', "");
        (spaced, joined)
    }

    /// Borrow the cell text. Trimming and owning happen at the caller, so a
    /// parser that only tests emptiness pays nothing.
    pub fn text(cell: Option<&String>) -> &str {
        cell.map_or("", |value| value.as_str())
    }

    pub fn read(cells: &[Cell], index: i32) -> String {
        if index < 0 {
            return String::new();
        }
        // Trim at the boundary, once. Without it " Current " passed the pure
        // validator (which trims) and then violated the database CHECK, turning
        // an import into an opaque 500; " H-1" created a second heat beside
        // "H-1"; and a cell holding one space counted as a present value and
        // overwrote the old description with blank-looking text.
        // One allocation: trim the borrowed cell and own only the trimmed text.
        cells
            .get(index as usize)
            .map(|cell| Self::text(cell.as_ref()).trim())
            .unwrap_or_default()
            .to_string()
    }

    /// Invariant decimal with a DOT separator. A comma is refused outright:
    /// the invariant parser would read "1,234" as one thousand two hundred
    /// thirty-four, while the person typing it almost certainly meant 1.234.
    pub fn parse_quantity(raw: &str) -> Option<Decimal> {
        let value = raw.trim();
        if value.is_empty() || value.contains(',') {
            return None;
        }
        Decimal::from_str(value).ok()
    }

    /// The date shapes the export uses. `yyyy-MM-dd` first; the rest match the
    /// .NET `ImportCells.TryParseDate` fallbacks.
    pub fn parse_date(raw: &str) -> Option<NaiveDate> {
        let value = raw.trim();
        let formats = [
            "%Y-%m-%d",
            "%d-%m-%Y",
            "%-d-%-m-%Y",
            "%d/%m/%Y",
            "%-d/%-m/%Y",
            "%d-%b-%Y",
            "%-d-%b-%Y",
            "%b %-d, %Y",
            "%-m/%-d/%Y",
            "%m/%d/%Y",
        ];
        formats
            .iter()
            .find_map(|format| NaiveDate::parse_from_str(value, format).ok())
    }

    pub fn blank(value: String) -> Option<String> {
        let trimmed = value.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headers_normalize_like_dotnet() {
        assert_eq!(
            ImportCells::normalize_header(Some(" Heat no's ")),
            "heat nos"
        );
        assert_eq!(
            ImportCells::header_key(Some("Welders Name")),
            ("welders name".into(), "weldersname".into())
        );
    }

    #[test]
    fn decimal_uses_dot_and_date_accepts_the_export_shape() {
        assert_eq!(
            ImportCells::parse_quantity("1.25"),
            Some(Decimal::from_str("1.25").unwrap())
        );
        assert_eq!(ImportCells::parse_quantity("1,25"), None);
        assert_eq!(
            ImportCells::parse_date("2026-02-28"),
            NaiveDate::from_ymd_opt(2026, 2, 28)
        );
        assert!(ImportCells::parse_date("28/02/2026").is_some());
    }
}
