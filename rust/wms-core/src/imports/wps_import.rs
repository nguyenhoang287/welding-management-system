//! The WPS workbook parser.
//!
//! <para>One data row is one REVISION of one WPS: the same file can carry
//! several revisions of a head, and the head is created on demand. The header
//! row is found by its labels, never by position, so an exported file and a
//! hand-made one parse the same way. The file is not the domain: this module
//! only turns cells into typed rows and names every broken row; the server
//! applies the rows in one transaction.</para>

use chrono::NaiveDate;

use super::parsers::{find_header, ignored_rows_after_blank, warnings_for};
use super::{Grid, ImportCells, ImportRowIssue, ParseResult};

/// The columns of the WPS workbook, in export order. The first column of each
/// pair is the wire field, the second the header a person reads.
pub const WPS_COLUMNS: [(&str, &str); 27] = [
    ("wpsNo", "WPS"),
    ("revision", "Rev"),
    ("title", "Title"),
    ("process", "Process"),
    ("discipline", "Discipline"),
    ("subcontractor", "Subcontractor"),
    ("status", "Status"),
    ("remark", "Remark"),
    ("standardCode", "Standard"),
    ("position", "Position"),
    ("jointType", "Joint type"),
    ("baseMaterial", "Base material"),
    ("pNo", "P-No"),
    ("groupNo", "Group No"),
    ("thicknessRange", "Thickness range"),
    ("odRange", "OD range"),
    ("backing", "Backing"),
    ("consumableRange", "Consumable range"),
    ("preheat", "Preheat"),
    ("interpassTemperature", "Interpass temperature"),
    ("pwht", "PWHT"),
    ("shieldingGas", "Shielding gas"),
    ("issuedDate", "Issued date"),
    ("approvalDate", "Approval date"),
    ("effectiveDate", "Effective date"),
    ("issuer", "Issuer"),
    ("approver", "Approver"),
];

/// One workbook row, after typing. Every field but the two keys is optional:
/// a column the file does not carry leaves the stored value alone.
#[derive(Debug, Clone, PartialEq)]
pub struct WpsImportRow {
    pub source_row: usize,
    pub wps_no: String,
    pub revision: String,
    pub title: Option<String>,
    pub process: Option<String>,
    pub discipline: Option<String>,
    pub subcontractor: Option<String>,
    pub status: Option<String>,
    pub remark: Option<String>,
    pub standard_code: Option<String>,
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
}

pub fn parse_wps(grid: &Grid) -> ParseResult<WpsImportRow> {
    if grid.rows.len() < 2 {
        return ParseResult::failed(
            &grid.sheet_name,
            "The sheet needs a header row and at least one data row.",
        );
    }
    let Some((header_row, index, custom)) =
        find_header(grid, None, &WPS_COLUMNS, &["wpsNo", "revision"])
    else {
        return ParseResult::failed(
            &grid.sheet_name,
            "No WPS header row found - expected one row in the first rows carrying 'WPS' and 'Rev'. Export the file from the WPS register and fill it in.",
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
        present_fields: WPS_COLUMNS
            .iter()
            .filter(|(field, _)| index.contains_key(*field))
            .map(|(field, _)| field.to_string())
            .collect(),
        present_custom_fields: custom.values().map(|field| field.key.clone()).collect(),
    };
    warnings_for(&mut result, grid, header_row, &mapped, &WPS_COLUMNS, &index);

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
                index.get(field).map(|value| *value as i32).unwrap_or(-1),
            )
        };
        let mut issues: Vec<(String, String)> = Vec::new();

        let wps_no = raw("wpsNo");
        if wps_no.is_empty() {
            issues.push(("WPS".into(), "The WPS number is required.".into()));
        }
        let revision = raw("revision");
        if revision.is_empty() {
            issues.push(("Rev".into(), "The revision is required.".into()));
        }
        if !wps_no.is_empty() && !revision.is_empty() {
            let key = format!("{}\u{0}{}", wps_no.to_lowercase(), revision.to_lowercase());
            if !seen.insert(key) {
                issues.push((
                    "WPS".into(),
                    format!(
                        "WPS {wps_no} revision {revision} appears more than once in this file."
                    ),
                ));
            }
        }

        let status = ImportCells::blank(raw("status"));
        if let Some(status) = &status {
            if status == crate::wps::WPS_STATUS_APPROVED {
                issues.push((
                    "Status".into(),
                    "An Approved WPS is set by the Approve action, not by an import.".into(),
                ));
            } else if status != "Draft" && status != "Obsolete" {
                issues.push(("Status".into(), format!("Unknown WPS status '{status}'.")));
            }
        }

        let date = |field: &str, label: &str, issues: &mut Vec<(String, String)>| {
            let text = raw(field);
            if text.is_empty() {
                return None;
            }
            match ImportCells::parse_date(&text) {
                Some(value) => Some(value),
                None => {
                    issues.push((
                        label.into(),
                        format!("'{text}' is not a date the import understands."),
                    ));
                    None
                }
            }
        };
        let issued_date = date("issuedDate", "Issued date", &mut issues);
        let approval_date = date("approvalDate", "Approval date", &mut issues);
        let effective_date = date("effectiveDate", "Effective date", &mut issues);

        if !issues.is_empty() {
            for (field, message) in issues {
                result
                    .issues
                    .push(ImportRowIssue::new(source_row, field, message));
            }
            continue;
        }

        result.rows.push(WpsImportRow {
            source_row,
            wps_no,
            revision,
            title: ImportCells::blank(raw("title")),
            process: {
                let raw = raw("process");
                if raw.is_empty() {
                    None
                } else {
                    crate::wps::normalize_process(&raw)
                }
            },
            discipline: ImportCells::blank(raw("discipline")),
            subcontractor: ImportCells::blank(raw("subcontractor")),
            status,
            remark: ImportCells::blank(raw("remark")),
            standard_code: ImportCells::blank(raw("standardCode")),
            position: ImportCells::blank(raw("position")),
            joint_type: ImportCells::blank(raw("jointType")),
            base_material: ImportCells::blank(raw("baseMaterial")),
            p_no: ImportCells::blank(raw("pNo")),
            group_no: ImportCells::blank(raw("groupNo")),
            thickness_range: ImportCells::blank(raw("thicknessRange")),
            od_range: ImportCells::blank(raw("odRange")),
            backing: ImportCells::blank(raw("backing")),
            consumable_range: ImportCells::blank(raw("consumableRange")),
            preheat: ImportCells::blank(raw("preheat")),
            interpass_temperature: ImportCells::blank(raw("interpassTemperature")),
            pwht: ImportCells::blank(raw("pwht")),
            shielding_gas: ImportCells::blank(raw("shieldingGas")),
            issued_date,
            approval_date,
            effective_date,
            issuer: ImportCells::blank(raw("issuer")),
            approver: ImportCells::blank(raw("approver")),
        });
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::imports::{Cell, GridRow};

    fn grid(rows: Vec<Vec<&str>>) -> Grid {
        Grid {
            sheet_name: "WPS".into(),
            rows: rows
                .into_iter()
                .enumerate()
                .map(|(offset, row)| GridRow {
                    source_row: offset + 1,
                    cells: row
                        .into_iter()
                        .map(|value| {
                            if value.is_empty() {
                                None
                            } else {
                                Some(value.to_string())
                            }
                        })
                        .collect::<Vec<Cell>>(),
                })
                .collect(),
        }
    }

    #[test]
    fn a_row_becomes_a_typed_revision_and_the_process_is_normalised() {
        let result = parse_wps(&grid(vec![
            vec!["WPS", "Rev", "Title", "Process", "Issued date"],
            vec!["P-1-WPS-01", "A", "Root", "gtaw / fcaw", "2026-01-15"],
        ]));
        assert!(result.can_commit(), "{result:?}");
        let row = &result.rows[0];
        assert_eq!(row.wps_no, "P-1-WPS-01");
        assert_eq!(row.revision, "A");
        assert_eq!(row.process.as_deref(), Some("GTAW/FCAW"));
        assert_eq!(
            row.issued_date,
            Some(NaiveDate::from_ymd_opt(2026, 1, 15).unwrap())
        );
        assert!(result.present_fields.contains(&"title".to_string()));
    }

    #[test]
    fn one_broken_row_refuses_the_file_and_names_its_excel_line() {
        let result = parse_wps(&grid(vec![
            vec!["WPS", "Rev", "Status", "Issued date"],
            vec!["P-1-WPS-01", "", "Approved", "not-a-date"],
        ]));
        assert!(!result.can_commit());
        let fields: Vec<&str> = result
            .issues
            .iter()
            .map(|issue| issue.field.as_str())
            .collect();
        assert!(fields.contains(&"Rev"));
        assert!(fields.contains(&"Status"));
        assert!(fields.contains(&"Issued date"));
        assert!(result.issues.iter().all(|issue| issue.source_row == 2));
    }

    #[test]
    fn the_same_wps_revision_twice_in_one_file_is_a_duplicate() {
        let result = parse_wps(&grid(vec![
            vec!["WPS", "Rev", "Title"],
            vec!["W-1", "A", "Root"],
            vec!["w-1", "a", "Root again"],
        ]));
        assert!(!result.can_commit());
        assert!(result.issues[0].message.contains("more than once"));
    }

    #[test]
    fn a_blank_row_ends_the_table_and_later_rows_are_reported() {
        let result = parse_wps(&grid(vec![
            vec!["WPS", "Rev", "Title"],
            vec!["W-1", "A", "Root"],
            vec!["", "", ""],
            vec!["W-2", "A", "Fill"],
        ]));
        assert_eq!(result.rows.len(), 1);
        assert!(
            result
                .warnings
                .iter()
                .any(|warning| warning.contains("below blank row"))
        );
    }
}
