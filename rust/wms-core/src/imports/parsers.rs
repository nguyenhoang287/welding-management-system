//! Register workbook parsers ported from `WMS.Domain`.
//!
//! <para>Each parser answers two questions: what rows the file carries and what
//! is wrong with them. It never touches the database. The map of present
//! columns travels with the rows because an UPDATE must touch only what the
//! file actually carried — the presence rule that prevents a one-column edit
//! from wiping the rest of a live row.</para>

use std::collections::BTreeMap;

use chrono::NaiveDate;
use rust_decimal::Decimal;

use crate::imports::{Cell, CustomFieldDef, EntityFieldSet, Grid, ImportCells, ImportRowIssue};
use crate::materials::{self, QtySign};
use crate::registers;

const MAX_HEADER_SCAN: usize = 20;

/// Non-empty rows below a blank separator that the parser is about to stop at.
/// Used only to warn: the blank-row break deliberately ignores a footer block,
/// but an accidental blank line in the middle of the table must not drop data
/// silently.
pub(crate) fn ignored_rows_after_blank(
    grid: &Grid,
    mapped: &[usize],
    blank_source_row: usize,
) -> usize {
    grid.rows
        .iter()
        .filter(|row| row.source_row > blank_source_row)
        .filter(|row| {
            mapped.iter().any(|column| {
                !ImportCells::text(row.cells.get(*column).and_then(|cell| cell.as_ref()))
                    .trim()
                    .is_empty()
            })
        })
        .count()
}

#[derive(Debug, Clone, PartialEq)]
pub struct MaterialImportRow {
    pub heat_no: String,
    pub mtc_no: Option<String>,
    pub description: Option<String>,
    pub grade: Option<String>,
    pub spec: Option<String>,
    pub size: Option<String>,
    pub qty: Option<Decimal>,
    pub unit: Option<String>,
    pub received_date: Option<NaiveDate>,
    pub location: Option<String>,
    pub extra: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ParseResult<T> {
    pub sheet_name: String,
    pub header_row: usize,
    pub rows: Vec<T>,
    pub issues: Vec<ImportRowIssue>,
    pub warnings: Vec<String>,
    pub error: Option<String>,
    pub present_fields: Vec<String>,
    pub present_custom_fields: Vec<String>,
}

impl<T> ParseResult<T> {
    pub fn can_commit(&self) -> bool {
        self.error.is_none() && self.issues.is_empty() && !self.rows.is_empty()
    }

    pub fn failed(sheet_name: &str, error: impl Into<String>) -> Self {
        Self {
            sheet_name: sheet_name.to_string(),
            header_row: usize::MAX,
            rows: Vec::new(),
            issues: Vec::new(),
            warnings: Vec::new(),
            error: Some(error.into()),
            present_fields: Vec::new(),
            present_custom_fields: Vec::new(),
        }
    }
}

pub const MATERIAL_COLUMNS: [(&str, &str); 10] = [
    ("heatNo", "Heat no"),
    ("mtcNo", "MTC no"),
    ("description", "Description"),
    ("grade", "Grade"),
    ("spec", "Spec"),
    ("size", "Size"),
    ("qty", "Qty"),
    ("unit", "Unit"),
    ("receivedDate", "Received date"),
    ("location", "Location"),
];

type HeaderMap = (
    usize,
    BTreeMap<String, usize>,
    BTreeMap<usize, CustomFieldDef>,
);

fn header_indexes(
    row: &[Cell],
    set: Option<&EntityFieldSet>,
    columns: &[(&str, &str)],
) -> (BTreeMap<String, usize>, BTreeMap<usize, CustomFieldDef>) {
    let cells: Vec<(usize, (String, String))> = row
        .iter()
        .enumerate()
        .filter_map(|(column, cell)| {
            let key = ImportCells::header_key(cell.as_deref());
            (!key.0.is_empty()).then_some((column, key))
        })
        .collect();
    let mut claimed = std::collections::BTreeSet::new();
    let mut index = BTreeMap::new();
    for (field, header) in columns {
        let (spaced, joined) = ImportCells::header_key(Some(header));
        let (key_spaced, key_joined) = ImportCells::header_key(Some(field));
        for (column, cell_key) in &cells {
            if claimed.contains(column) {
                continue;
            }
            if cell_key.0 == spaced
                || cell_key.1 == joined
                || cell_key.0 == key_spaced
                || cell_key.1 == key_joined
            {
                claimed.insert(*column);
                index.insert((*field).to_string(), *column);
                break;
            }
        }
    }
    let mut custom = BTreeMap::new();
    if let Some(set) = set {
        for field in &set.custom_fields {
            let (spaced, joined) = ImportCells::header_key(Some(&field.label));
            let (key_spaced, key_joined) = ImportCells::header_key(Some(&field.key));
            for (column, cell_key) in &cells {
                if claimed.contains(column) {
                    continue;
                }
                if cell_key.0 == spaced
                    || cell_key.1 == joined
                    || cell_key.0 == key_spaced
                    || cell_key.1 == key_joined
                {
                    claimed.insert(*column);
                    custom.insert(*column, field.clone());
                    break;
                }
            }
        }
    }
    (index, custom)
}

pub(crate) fn find_header(
    grid: &Grid,
    set: Option<&EntityFieldSet>,
    columns: &[(&str, &str)],
    required: &[&str],
) -> Option<HeaderMap> {
    for (row_index, row) in grid.rows.iter().take(MAX_HEADER_SCAN).enumerate() {
        let (index, custom) = header_indexes(&row.cells, set, columns);
        if required.iter().all(|field| index.contains_key(*field))
            && index.len() + custom.len() >= required.len().max(3)
        {
            return Some((row_index, index, custom));
        }
    }
    None
}

pub(crate) fn warnings_for<T>(
    result: &mut ParseResult<T>,
    grid: &Grid,
    header_row: usize,
    mapped: &[usize],
    columns: &[(&str, &str)],
    index: &BTreeMap<String, usize>,
) {
    let unmapped: Vec<String> = grid.rows[header_row]
        .cells
        .iter()
        .enumerate()
        .filter(|(column, _)| !mapped.contains(column))
        .map(|(_, cell)| ImportCells::text(cell.as_ref()).trim().to_string())
        .filter(|text| !text.is_empty())
        .collect();
    if !unmapped.is_empty() {
        result.warnings.push(format!(
            "Columns not recognised are left out of the data: {}",
            unmapped.join(", ")
        ));
    }
    let missing: Vec<&str> = columns
        .iter()
        .filter(|(field, _)| !index.contains_key(*field))
        .map(|(_, header)| *header)
        .collect();
    if !missing.is_empty() {
        result.warnings.push(format!(
            "Columns the file does not carry keep their current values: {}.",
            missing.join(", ")
        ));
    }
}

fn custom_values(
    row: &[Cell],
    custom: &BTreeMap<usize, CustomFieldDef>,
    source_row: usize,
    issues: &mut Vec<ImportRowIssue>,
) -> BTreeMap<String, String> {
    let mut values = BTreeMap::new();
    for (column, field) in custom {
        let text = ImportCells::read(row, *column as i32);
        if text.is_empty() {
            continue;
        }
        if field.field_type == CustomFieldDef::NUMBER
            && ImportCells::parse_quantity(&text).is_none()
        {
            issues.push(ImportRowIssue::new(
                source_row,
                &field.key,
                format!("'{}' holds a number, and '{text}' is not one.", field.label),
            ));
            continue;
        }
        if field.field_type == CustomFieldDef::DATE && ImportCells::parse_date(&text).is_none() {
            issues.push(ImportRowIssue::new(
                source_row,
                &field.key,
                format!(
                    "'{}' holds a date (yyyy-MM-dd), and '{text}' is not one.",
                    field.label
                ),
            ));
            continue;
        }
        values.insert(field.key.clone(), text);
    }
    values
}

pub fn parse_materials(grid: &Grid, set: &EntityFieldSet) -> ParseResult<MaterialImportRow> {
    if grid.rows.len() < 2 {
        return ParseResult::failed(
            &grid.sheet_name,
            "The sheet needs a header row and at least one data row.",
        );
    }
    let Some((header_row, index, custom)) =
        find_header(grid, Some(set), &MATERIAL_COLUMNS, &["heatNo"])
    else {
        return ParseResult::failed(
            &grid.sheet_name,
            format!(
                "No material header row found — expected one row in the first {MAX_HEADER_SCAN} rows carrying 'Heat no' and at least two more of the export's columns. Export the file from the bill of material and fill it in."
            ),
        );
    };

    let mut mapped: Vec<usize> = index.values().copied().collect();
    mapped.extend(custom.keys().copied());
    let mut result = ParseResult {
        sheet_name: grid.sheet_name.clone(),
        header_row,
        rows: Vec::new(),
        issues: Vec::new(),
        warnings: Vec::new(),
        error: None,
        present_fields: MATERIAL_COLUMNS
            .iter()
            .filter(|(field, _)| index.contains_key(*field))
            .map(|(field, _)| field.to_string())
            .collect(),
        present_custom_fields: custom.values().map(|field| field.key.clone()).collect(),
    };
    warnings_for(
        &mut result,
        grid,
        header_row,
        &mapped,
        &MATERIAL_COLUMNS,
        &index,
    );

    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    let mut started = false;
    for row in grid.rows.iter().skip(header_row + 1) {
        let source_row = row.source_row;
        let blank = mapped.iter().all(|column| {
            ImportCells::text(row.cells.get(*column).and_then(|cell| cell.as_ref()))
                .trim()
                .is_empty()
        });
        if blank {
            if started {
                // A blank row ends the table so a footer/signature block is not
                // parsed as data. That break used to be silent: a blank line in
                // the MIDDLE of the sheet committed the rows above it and dropped
                // everything below with no warning. Count what is being left and
                // say so — a partial register must not look complete.
                let ignored = ignored_rows_after_blank(grid, &mapped, source_row);
                if ignored > 0 {
                    result.warnings.push(format!(
                        "{ignored} non-empty row(s) below blank row {source_row} were not imported."
                    ));
                }
                break;
            }
            continue;
        }
        started = true;

        let heat_no = ImportCells::read(
            &row.cells,
            index.get("heatNo").map(|v| *v as i32).unwrap_or(-1),
        );
        let qty_text = ImportCells::read(
            &row.cells,
            index.get("qty").map(|v| *v as i32).unwrap_or(-1),
        );
        let qty = if qty_text.is_empty() {
            None
        } else if let Some(value) = ImportCells::parse_quantity(&qty_text) {
            Some(value)
        } else {
            result.issues.push(ImportRowIssue::new(
                source_row,
                "qty",
                format!("'{qty_text}' is not a number. Use a dot as the decimal separator."),
            ));
            None
        };
        let date_text = ImportCells::read(
            &row.cells,
            index.get("receivedDate").map(|v| *v as i32).unwrap_or(-1),
        );
        let received_date = if date_text.is_empty() {
            None
        } else if let Some(value) = ImportCells::parse_date(&date_text) {
            Some(value)
        } else {
            result.issues.push(ImportRowIssue::new(
                source_row,
                "receivedDate",
                format!("'{date_text}' is not a date. Write it as yyyy-MM-dd — the shape the export uses."),
            ));
            None
        };

        let raw = |field: &str| {
            ImportCells::read(
                &row.cells,
                index.get(field).map(|v| *v as i32).unwrap_or(-1),
            )
        };
        let extra = custom_values(&row.cells, &custom, source_row, &mut result.issues);
        let unit = raw("unit");
        let rule_errors = materials::validate(materials::MaterialFields {
            heat_no: Some(&heat_no),
            qty: qty.map(|value| {
                if value.is_sign_negative() {
                    QtySign::Negative
                } else {
                    QtySign::NonNegative
                }
            }),
            unit: Some(&unit),
            mtc_no: Some(&raw("mtcNo")),
            description: Some(&raw("description")),
            grade: Some(&raw("grade")),
            spec: Some(&raw("spec")),
            size: Some(&raw("size")),
            location: Some(&raw("location")),
        });
        for (field, message) in rule_errors {
            result
                .issues
                .push(ImportRowIssue::new(source_row, field, message));
        }
        if !heat_no.is_empty() {
            if let Some(first) = seen.get(&heat_no.to_ascii_lowercase()) {
                result.issues.push(ImportRowIssue::new(
                    source_row,
                    "heatNo",
                    format!("Heat '{heat_no}' is already on row {first} of this file — one heat, one row."),
                ));
            } else {
                seen.insert(heat_no.to_ascii_lowercase(), source_row);
            }
        }
        result.rows.push(MaterialImportRow {
            heat_no,
            mtc_no: ImportCells::blank(raw("mtcNo")),
            description: ImportCells::blank(raw("description")),
            grade: ImportCells::blank(raw("grade")),
            spec: ImportCells::blank(raw("spec")),
            size: ImportCells::blank(raw("size")),
            qty,
            unit: ImportCells::blank(unit),
            received_date,
            location: ImportCells::blank(raw("location")),
            extra,
        });
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::str::FromStr;

    fn grid(rows: Vec<[&str; 3]>) -> Grid {
        Grid {
            sheet_name: "Sheet1".into(),
            rows: rows
                .into_iter()
                .enumerate()
                .map(|(index, row)| crate::imports::GridRow {
                    source_row: index + 1,
                    cells: row.into_iter().map(|cell| Some(cell.to_string())).collect(),
                })
                .collect(),
        }
    }

    #[test]
    fn material_import_uses_the_real_excel_row_number() {
        let parsed = parse_materials(
            &grid(vec![
                ["Heat no", "Qty", "Location"],
                ["", "", ""],
                ["H-1", "1.5", "A1"],
            ]),
            &EntityFieldSet::default(),
        );
        assert!(parsed.error.is_none(), "{:?}", parsed.error);
        assert_eq!(parsed.rows.len(), 1);
        assert_eq!(parsed.rows[0].heat_no, "H-1");
        assert_eq!(parsed.rows[0].qty, Some(Decimal::from_str("1.5").unwrap()));
        assert_eq!(parsed.present_fields, vec!["heatNo", "qty", "location"]);
    }
}

/// One drawing row from an import workbook. Blank status means "not mentioned",
/// never "Current" — that distinction keeps a Superseded revision from being
/// silently reset by a file that only edits its title.
#[derive(Debug, Clone, PartialEq)]
pub struct DrawingImportRow {
    pub number: String,
    pub revision: String,
    pub title: Option<String>,
    pub discipline: Option<String>,
    pub status: Option<String>,
    pub issue_date: Option<NaiveDate>,
    pub received_date: Option<NaiveDate>,
    pub notes: Option<String>,
    pub extra: BTreeMap<String, String>,
}

pub const DRAWING_COLUMNS: [(&str, &str); 8] = [
    ("number", "Number"),
    ("revision", "Revision"),
    ("title", "Title"),
    ("discipline", "Discipline"),
    ("status", "Status"),
    ("issueDate", "Issue date"),
    ("receivedDate", "Received date"),
    ("notes", "Notes"),
];

pub fn parse_drawings(grid: &Grid, set: &EntityFieldSet) -> ParseResult<DrawingImportRow> {
    if grid.rows.len() < 2 {
        return ParseResult::failed(
            &grid.sheet_name,
            "The sheet needs a header row and at least one data row.",
        );
    }
    let Some((header_row, index, custom)) =
        find_header(grid, Some(set), &DRAWING_COLUMNS, &["number", "revision"])
    else {
        return ParseResult::failed(
            &grid.sheet_name,
            format!(
                "No drawing header row found — expected one row in the first {MAX_HEADER_SCAN} rows carrying 'Number', 'Revision' and at least one more of the export's columns. Export the file from the drawing register and fill it in."
            ),
        );
    };

    let mut mapped: Vec<usize> = index.values().copied().collect();
    mapped.extend(custom.keys().copied());
    let mut result = ParseResult {
        sheet_name: grid.sheet_name.clone(),
        header_row,
        rows: Vec::new(),
        issues: Vec::new(),
        warnings: Vec::new(),
        error: None,
        present_fields: DRAWING_COLUMNS
            .iter()
            .filter(|(field, _)| index.contains_key(*field))
            .map(|(field, _)| field.to_string())
            .collect(),
        present_custom_fields: custom.values().map(|field| field.key.clone()).collect(),
    };
    warnings_for(
        &mut result,
        grid,
        header_row,
        &mapped,
        &DRAWING_COLUMNS,
        &index,
    );

    let mut seen: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut started = false;
    for row in grid.rows.iter().skip(header_row + 1) {
        let source_row = row.source_row;
        let blank = mapped.iter().all(|column| {
            ImportCells::text(row.cells.get(*column).and_then(|cell| cell.as_ref()))
                .trim()
                .is_empty()
        });
        if blank {
            if started {
                // A blank row ends the table so a footer/signature block is not
                // parsed as data. That break used to be silent: a blank line in
                // the MIDDLE of the sheet committed the rows above it and dropped
                // everything below with no warning. Count what is being left and
                // say so — a partial register must not look complete.
                let ignored = ignored_rows_after_blank(grid, &mapped, source_row);
                if ignored > 0 {
                    result.warnings.push(format!(
                        "{ignored} non-empty row(s) below blank row {source_row} were not imported."
                    ));
                }
                break;
            }
            continue;
        }
        started = true;

        let raw = |field: &str| {
            ImportCells::read(
                &row.cells,
                index.get(field).map(|v| *v as i32).unwrap_or(-1),
            )
        };
        let number = raw("number");
        let revision = raw("revision");
        if revision.is_empty() {
            result.issues.push(ImportRowIssue::new(
                source_row,
                "revision",
                "Revision is required — the file must name which version of the drawing it updates.",
            ));
        }
        let parse_date = |field: &str, out: &mut Vec<ImportRowIssue>| -> Option<NaiveDate> {
            let text = raw(field);
            if text.is_empty() {
                return None;
            }
            if let Some(value) = ImportCells::parse_date(&text) {
                return Some(value);
            }
            out.push(ImportRowIssue::new(
                source_row,
                field,
                format!(
                    "'{text}' is not a date. Write it as yyyy-MM-dd — the shape the export uses."
                ),
            ));
            None
        };
        let issue_date = parse_date("issueDate", &mut result.issues);
        let received_date = parse_date("receivedDate", &mut result.issues);
        let status_text = raw("status");
        let status = if status_text.is_empty() {
            None
        } else {
            Some(status_text)
        };
        let title = raw("title");
        let discipline = raw("discipline");
        let notes = raw("notes");
        let rule_errors = registers::drawing_validate(registers::DrawingFields {
            number: Some(&number),
            revision: Some(&revision),
            title: Some(&title),
            discipline: Some(&discipline),
            status: status.as_deref(),
            notes: Some(&notes),
            supersedes_id: None,
            self_id: 0,
        });
        for (field, message) in rule_errors {
            result
                .issues
                .push(ImportRowIssue::new(source_row, field, message));
        }
        let extra = custom_values(&row.cells, &custom, source_row, &mut result.issues);
        let key = format!("{number}/{revision}");
        if !number.is_empty() && !seen.insert(key) {
            result.issues.push(ImportRowIssue::new(
                source_row,
                "number",
                format!("Drawing '{number}' revision '{revision}' is already in this file — one revision, one row."),
            ));
        }
        result.rows.push(DrawingImportRow {
            number,
            revision,
            title: ImportCells::blank(title),
            discipline: ImportCells::blank(discipline),
            status,
            issue_date,
            received_date,
            notes: ImportCells::blank(notes),
            extra,
        });
    }
    result
}
