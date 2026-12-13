//! Production stage workbook parser.
//!
//! <para>One row is one stage verdict for one joint. Stage/status spellings are
//! canonicalised ("fit up" → `FitUp`, "passed" → `Passed`) before the same
//! `JointStageRules::validate` used by the Record dialog runs on them. The
//! welder cell stays a NAME: only the service may resolve it against the roster.</para>

use std::collections::{BTreeMap, BTreeSet};

use chrono::NaiveDate;

use super::{Grid, ImportCells, ImportRowIssue};
use wms_contract::JointStage;

use crate::validate_identity;

pub const COLUMNS: [(&str, &str); 7] = [
    ("weldMapDrawingNo", "Weld map drawing"),
    ("jointNo", "Joint no"),
    ("stage", "Stage"),
    ("status", "Result"),
    ("eventDate", "Event date"),
    ("welder", "Welder"),
    ("notes", "Notes"),
];

#[derive(Debug, Clone, PartialEq)]
pub struct StageImportRow {
    pub source_row: usize,
    pub weld_map_drawing_no: String,
    pub joint_no: String,
    pub stage: JointStage,
    pub status: wms_contract::JointStageStatus,
    pub event_date: Option<NaiveDate>,
    pub welder_name: Option<String>,
    pub notes: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StageImportParseResult {
    pub sheet_name: String,
    pub header_row: usize,
    pub rows: Vec<StageImportRow>,
    pub issues: Vec<ImportRowIssue>,
    pub warnings: Vec<String>,
    pub error: Option<String>,
}

impl StageImportParseResult {
    pub fn can_commit(&self) -> bool {
        self.error.is_none() && self.issues.is_empty() && !self.rows.is_empty()
    }
}

fn canonical_stage(text: &str) -> Option<JointStage> {
    let wanted = text.replace([' ', '_'], "").to_ascii_lowercase();
    // Match BOTH the stored spelling ("Dimension") and the display label
    // ("Dim Before Welding"), because an operator types what the screen shows
    // while old workbooks still carry the stored spelling.
    JointStage::ALL.into_iter().find(|stage| {
        stage.label().replace([' ', '_'], "").to_ascii_lowercase() == wanted
            || stage
                .display_label()
                .replace([' ', '_'], "")
                .to_ascii_lowercase()
                == wanted
    })
}

fn canonical_status(text: &str) -> Option<wms_contract::JointStageStatus> {
    let wanted = text.replace([' ', '_'], "").to_ascii_lowercase();
    match wanted.as_str() {
        "passed" => Some(wms_contract::JointStageStatus::Passed),
        "failed" => Some(wms_contract::JointStageStatus::Failed),
        _ => None,
    }
}

pub fn parse(grid: &Grid) -> StageImportParseResult {
    let failed = |error: &str| StageImportParseResult {
        sheet_name: grid.sheet_name.clone(),
        header_row: 0,
        rows: Vec::new(),
        issues: Vec::new(),
        warnings: Vec::new(),
        error: Some(error.to_string()),
    };
    if grid.rows.len() < 2 {
        return failed("The sheet needs a header row and at least one data row.");
    }

    let mut header_index = None;
    for (row_index, row) in grid.rows.iter().take(20).enumerate() {
        let cells: Vec<(usize, (String, String))> = row
            .cells
            .iter()
            .enumerate()
            .filter_map(|(column, cell)| {
                let key = ImportCells::header_key(cell.as_deref());
                (!key.0.is_empty()).then_some((column, key))
            })
            .collect();
        let mut claimed = BTreeSet::new();
        let mut index = BTreeMap::new();
        for (field, header) in COLUMNS {
            let (spaced, joined) = ImportCells::header_key(Some(header));
            let (field_spaced, field_joined) = ImportCells::header_key(Some(field));
            for (column, key) in &cells {
                if claimed.contains(column) {
                    continue;
                }
                if key.0 == spaced
                    || key.1 == joined
                    || key.0 == field_spaced
                    || key.1 == field_joined
                {
                    claimed.insert(*column);
                    index.insert(field.to_string(), *column);
                    break;
                }
            }
        }
        if ["weldMapDrawingNo", "jointNo", "stage", "status"]
            .iter()
            .all(|field| index.contains_key(*field))
        {
            header_index = Some((row_index, index));
            break;
        }
    }
    let Some((header_row, index)) = header_index else {
        return failed(
            "No header row found — expected one row in the first 20 rows carrying 'Weld map drawing', 'Joint no', 'Stage' and 'Result'. Export the joint list from the production screen and fill it in.",
        );
    };

    let mapped: BTreeSet<usize> = index.values().copied().collect();
    let unmapped: Vec<String> = grid.rows[header_row]
        .cells
        .iter()
        .enumerate()
        .filter(|(column, _)| !mapped.contains(column))
        .map(|(_, cell)| ImportCells::text(cell.as_ref()).trim().to_string())
        .filter(|text| !text.is_empty())
        .collect();
    let mut warnings = Vec::new();
    if !unmapped.is_empty() {
        warnings.push(format!(
            "Columns not recognised are left out of the data: {}",
            unmapped.join(", ")
        ));
    }

    let read = |cells: &[super::Cell], field: &str| {
        ImportCells::read(
            cells,
            index.get(field).map(|value| *value as i32).unwrap_or(-1),
        )
    };
    let mut issues = Vec::new();
    let mut rows = Vec::new();
    let mut seen = BTreeSet::new();
    for row in grid.rows.iter().skip(header_row + 1) {
        let blank = mapped.iter().all(|column| {
            ImportCells::text(row.cells.get(*column).and_then(|cell| cell.as_ref())).is_empty()
        });
        if blank {
            continue;
        }
        let source_row = row.source_row;
        let drawing = read(&row.cells, "weldMapDrawingNo");
        let joint = read(&row.cells, "jointNo");
        let stage_text = read(&row.cells, "stage");
        let status_text = read(&row.cells, "status");
        let stage = canonical_stage(&stage_text);
        let status = canonical_status(&status_text);
        if stage_text.is_empty() {
            issues.push(ImportRowIssue::new(
                source_row,
                "stage",
                "Stage is required.",
            ));
        } else if stage.is_none() {
            issues.push(ImportRowIssue::new(
                source_row,
                "stage",
                format!(
                    "'{stage_text}' is not a stage. Use one of: {}.",
                    JointStage::ALL
                        .into_iter()
                        .map(|item| item.label())
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            ));
        }
        if status_text.is_empty() {
            issues.push(ImportRowIssue::new(
                source_row,
                "status",
                "Result is required.",
            ));
        } else if status.is_none() {
            issues.push(ImportRowIssue::new(
                source_row,
                "status",
                format!("'{status_text}' is not a result. Use Passed or Failed."),
            ));
        }
        let date_text = read(&row.cells, "eventDate");
        let event_date = if date_text.is_empty() {
            None
        } else if let Some(date) = ImportCells::parse_date(&date_text) {
            Some(date)
        } else {
            issues.push(ImportRowIssue::new(
                source_row,
                "eventDate",
                format!("'{date_text}' is not a date. Write it as yyyy-MM-dd — or leave it empty for today."),
            ));
            None
        };
        if let Err(fields) = validate_identity(&drawing, &joint) {
            for (field, message) in fields {
                issues.push(ImportRowIssue::new(source_row, field, message));
            }
        }
        let key = format!(
            "{drawing}/{joint}/{}",
            stage.map(|s| s.label()).unwrap_or(stage_text.as_str())
        );
        if !drawing.is_empty() && !joint.is_empty() && stage.is_some() && !seen.insert(key) {
            issues.push(ImportRowIssue::new(
                source_row,
                "stage",
                format!("Joint {drawing}/{joint} already has that stage earlier in this file — one verdict per stage per file."),
            ));
        }
        if let (Some(stage), Some(status)) = (stage, status) {
            rows.push(StageImportRow {
                source_row,
                weld_map_drawing_no: drawing,
                joint_no: joint,
                stage,
                status,
                event_date,
                welder_name: ImportCells::blank(read(&row.cells, "welder")),
                notes: ImportCells::blank(read(&row.cells, "notes")),
            });
        }
    }

    StageImportParseResult {
        sheet_name: grid.sheet_name.clone(),
        header_row,
        rows,
        issues,
        warnings,
        error: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::imports::GridRow;

    #[test]
    fn rows_missing_a_verdict_field_are_reported_even_after_a_blank_row() {
        let row = |source_row, values: &[&str]| GridRow {
            source_row,
            cells: values
                .iter()
                .map(|value| (!value.is_empty()).then(|| (*value).to_string()))
                .collect(),
        };
        let parsed = parse(&Grid {
            sheet_name: "Stage".into(),
            rows: vec![
                row(1, &["Weld map drawing", "Joint no", "Stage", "Result"]),
                row(2, &["DRAW-1", "001", "Cutting", "Passed"]),
                row(3, &[]),
                row(4, &["DRAW-1", "002", "", "Passed"]),
                row(5, &["DRAW-1", "003", "Cutting", ""]),
            ],
        });
        assert_eq!(parsed.rows.len(), 1, "{parsed:?}");
        assert!(!parsed.can_commit());
        assert_eq!(
            parsed.issues,
            [
                ImportRowIssue::new(4, "stage", "Stage is required."),
                ImportRowIssue::new(5, "status", "Result is required."),
            ]
        );
    }
}
