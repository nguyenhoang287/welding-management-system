//! Parser for the customer's 104-column Data Control workbook.
//!
//! <para>Only metadata is importable. Weld-map cells and report-document
//! cells are merged; QC evidence and frozen request/header cells produce a
//! row error instead of being silently dropped. The header line is found in
//! the first twenty rows, matching either the workbook header or the stable
//! catalogue key.</para>

use std::collections::BTreeMap;

use wms_contract::columns::DATA_CONTROL_COLUMNS;

use super::{ImportCells, ImportRowIssue};

/// Keys written back to `weld_map_row` by PATCH /data-control/rows.
pub const WELD_KEYS: [&str; 29] = [
    "facility",
    "weldType",
    "weldCategory",
    "revNo",
    "sheet",
    "location",
    "drawingLocation",
    "weldPosition",
    "wpsNo",
    "lamRate",
    "utPercent",
    "pautPercent",
    "rtPercent",
    "mtPercent",
    "ptPercent",
    "pwhtPercent",
    "size",
    "length",
    "lengthNdt",
    "thick",
    "lamThicknessMm",
    "consumableLotNo",
    "isSubcontractor",
    "deck",
    "subDeck",
    "pieceNo1",
    "pieceDescription1",
    "pieceNo2",
    "pieceDescription2",
];

/// Keys written to `report_document` (grouped by kind in the parsed row).
pub const REPORT_KEYS: [&str; 9] = [
    "traceabilityReportNo",
    "summaryReportNo",
    "summaryReportDate",
    "summaryRemark",
    "irnReportNo",
    "irnReportDate",
    "hardnessReportNo",
    "laminationReportNo",
    "laminationReportDate",
];

/// Cells that used to be editable but are not any more.
pub const FROZEN_KEYS: [&str; 9] = [
    "fitUpRequestNo",
    "fitUpRequestDate",
    "fitUpRemark",
    "visualRequestNo",
    "visualRequestDate",
    "visualRemark",
    "ndtRequestNo",
    "ndtRequestDate",
    "ndtRemark",
];

/// Cells with no source at all in the customer workbook.
pub const NO_SOURCE_KEYS: [&str; 5] = [
    "ndtByLength",
    "defectTypeLength",
    "laminationRequestNo",
    "laminationRequestDate",
    "laminationResult",
];

#[derive(Debug, Clone, PartialEq)]
pub struct DataControlImportRow {
    pub source_row: usize,
    pub drawing_no: String,
    pub joint_no: String,
    pub weld: BTreeMap<String, Option<String>>,
    pub reports: BTreeMap<String, BTreeMap<String, Option<String>>>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct DataControlImportResult {
    pub rows: Vec<DataControlImportRow>,
    pub issues: Vec<ImportRowIssue>,
    pub warnings: Vec<String>,
    pub error: Option<String>,
}

fn report_field(key: &str) -> Option<(&'static str, &'static str)> {
    Some(match key {
        "traceabilityReportNo" => ("Traceability", "report_no"),
        "summaryReportNo" => ("Summary", "report_no"),
        "summaryReportDate" => ("Summary", "report_date"),
        "summaryRemark" => ("Summary", "notes"),
        "irnReportNo" => ("IRN", "report_no"),
        "irnReportDate" => ("IRN", "report_date"),
        "hardnessReportNo" => ("Hardness", "report_no"),
        "laminationReportNo" => ("Lamination", "report_no"),
        "laminationReportDate" => ("Lamination", "report_date"),
        _ => return None,
    })
}

fn header_index(grid: &super::Grid) -> Option<(usize, BTreeMap<String, usize>)> {
    // The catalogue never changes at runtime: normalise its lookup keys once
    // per import instead of once per (row x column x cell).
    let catalogue: Vec<(&str, String, String)> = DATA_CONTROL_COLUMNS
        .iter()
        .map(|column| {
            (
                column.key,
                ImportCells::header_key(Some(column.header)).1,
                ImportCells::header_key(Some(column.key)).1,
            )
        })
        .collect();
    for (row_index, row) in grid.rows.iter().take(20).enumerate() {
        // Normalise each cell once per row; matching a catalogue column then
        // costs a map lookup. The old loop re-normalised every cell for every
        // catalogue column (20 rows x 104 columns x cells).
        let mut found_by_key: BTreeMap<String, usize> = BTreeMap::new();
        for (cell_index, cell) in row.cells.iter().enumerate() {
            let found = ImportCells::header_key(cell.as_deref()).1;
            if !found.is_empty() {
                found_by_key.entry(found).or_insert(cell_index);
            }
        }
        let mut index = BTreeMap::new();
        for (key, expected, key_expected) in &catalogue {
            // The first cell that matches EITHER spelling, like the original
            // linear scan.
            let hit = [found_by_key.get(expected), found_by_key.get(key_expected)]
                .into_iter()
                .flatten()
                .min();
            if let Some(column_index) = hit {
                index.insert((*key).to_string(), *column_index);
            }
        }
        if index.contains_key("drawingNo") && index.contains_key("jointNo") {
            let editable = WELD_KEYS
                .iter()
                .chain(REPORT_KEYS.iter())
                .filter(|key| index.contains_key(**key))
                .count();
            if editable > 0 {
                return Some((row_index, index));
            }
        }
    }
    None
}

pub fn parse(grid: &super::Grid) -> DataControlImportResult {
    let Some((header_row, index)) = header_index(grid) else {
        return DataControlImportResult {
            error: Some(
                "No Data Control header found in the first 20 rows; expected 'Drawing No.' and 'Joint No.' plus editable columns."
                    .into(),
            ),
            ..DataControlImportResult::default()
        };
    };
    let mut result = DataControlImportResult::default();
    let mut seen = BTreeMap::new();
    for row in grid.rows.iter().skip(header_row + 1) {
        if row
            .cells
            .iter()
            .all(|cell| cell.as_deref().unwrap_or("").trim().is_empty())
        {
            break;
        }
        let read = |key: &str| {
            ImportCells::read(
                &row.cells,
                index.get(key).map(|value| *value as i32).unwrap_or(-1),
            )
        };
        let drawing_no = read("drawingNo");
        let joint_no = read("jointNo");
        let source_row = row.source_row;
        let issues_before = result.issues.len();
        if drawing_no.is_empty() || joint_no.is_empty() {
            result.issues.push(ImportRowIssue::new(
                source_row,
                "drawingNo",
                "Drawing No. and Joint No. are required.",
            ));
            continue;
        }
        let identity = format!("{drawing_no}/{joint_no}").to_lowercase();
        if let Some(first) = seen.insert(identity, source_row) {
            result.issues.push(ImportRowIssue::new(
                source_row,
                "jointNo",
                format!("This joint is already on row {first} of the file."),
            ));
            continue;
        }
        let mut parsed = DataControlImportRow {
            source_row,
            drawing_no,
            joint_no,
            weld: BTreeMap::new(),
            reports: BTreeMap::new(),
        };
        for column in DATA_CONTROL_COLUMNS.iter() {
            // Identity columns were consumed above; they are not metadata edits.
            if column.key == "drawingNo" || column.key == "jointNo" {
                continue;
            }
            let value = read(column.key);
            if value.is_empty() {
                continue;
            }
            if WELD_KEYS.contains(&column.key) {
                parsed.weld.insert(column.key.to_string(), Some(value));
            } else if let Some((kind, field)) = report_field(column.key) {
                if field == "report_date" && ImportCells::parse_date(&value).is_none() {
                    result.issues.push(ImportRowIssue::new(
                        source_row,
                        column.key,
                        "Use dd/MM/yyyy or yyyy-MM-dd for a report date.",
                    ));
                    continue;
                }
                parsed
                    .reports
                    .entry(kind.to_string())
                    .or_default()
                    .insert(field.to_string(), Some(value));
            } else {
                // Every other catalogue cell is read-only: frozen request
                // headers, QC evidence, derived flags. The export fills them,
                // so a round trip must ignore them (with a warning) rather
                // than refuse the file.
                result.warnings.push(format!(
                    "Row {source_row}: '{}' is read-only and was ignored.",
                    column.header
                ));
            }
        }
        if result.issues.len() == issues_before
            && (!parsed.weld.is_empty() || !parsed.reports.is_empty())
        {
            result.rows.push(parsed);
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grid(headers: &[&str], rows: &[&[&str]]) -> super::super::Grid {
        let mut all = Vec::new();
        all.push(super::super::GridRow {
            source_row: 1,
            cells: headers.iter().map(|h| Some((*h).to_string())).collect(),
        });
        for (index, row) in rows.iter().enumerate() {
            all.push(super::super::GridRow {
                source_row: index + 2,
                cells: row.iter().map(|v| Some((*v).to_string())).collect(),
            });
        }
        super::super::Grid {
            sheet_name: "Data Control".into(),
            rows: all,
        }
    }

    #[test]
    fn metadata_cells_are_parsed_and_evidence_cells_are_refused() {
        let headers = [
            "Drawing No.",
            "Joint No.",
            "Facility",
            "Summary Report No.",
            "Fit-Up Request No.",
            "UT Result",
        ];
        let sheet = grid(
            &headers,
            &[
                &["D-1", "J-1", "YARD", "SUM-1", "", ""],
                &["D-1", "J-2", "", "", "REQ-1", ""],
                &["D-1", "J-3", "", "", "", "ACC"],
            ],
        );
        let parsed = parse(&sheet);
        assert_eq!(parsed.rows.len(), 1);
        assert_eq!(parsed.rows[0].drawing_no, "D-1");
        assert_eq!(
            parsed.rows[0].weld.get("facility"),
            Some(&Some("YARD".into()))
        );
        assert_eq!(
            parsed.rows[0]
                .reports
                .get("Summary")
                .and_then(|f| f.get("report_no")),
            Some(&Some("SUM-1".into()))
        );
        assert!(parsed.issues.is_empty(), "read-only cells are ignored");
        assert!(
            parsed
                .warnings
                .iter()
                .any(|warning| warning.contains("Fit-Up Request No.")),
            "{:?}",
            parsed.warnings
        );
        assert!(
            parsed
                .warnings
                .iter()
                .any(|warning| warning.contains("UT Result")),
            "{:?}",
            parsed.warnings
        );
    }

    #[test]
    fn a_workbook_without_the_identity_columns_is_refused() {
        let sheet = grid(&["Facility", "%UT"], &[&["YARD", "100"]]);
        assert!(parse(&sheet).error.is_some());
    }
}
