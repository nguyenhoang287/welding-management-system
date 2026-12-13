//! Certificate register workbook parser.
//!
//! <para>The certificate key is `(welder name, code)` because the roster has no
//! employee number to join on. The file still names the holder by the name the
//! roster spells it — the service resolves that name, not this parser. Dates and
//! origin are checked here so a workbook cannot land a qualification the add
//! screen would refuse.</para>

use std::collections::{BTreeMap, BTreeSet};

use chrono::NaiveDate;

use super::{Grid, ImportCells, ImportRowIssue, ParseResult};
use crate::registers;

#[derive(Debug, Clone, PartialEq)]
pub struct CertificateImportRow {
    pub source_row: usize,
    pub welder: String,
    pub code: String,
    pub discipline: String,
    pub process: String,
    pub position: String,
    pub origin: Option<String>,
    pub date_of_test: NaiveDate,
    pub valid_until: NaiveDate,
    pub expiry_date: Option<NaiveDate>,
    pub base_metal: Option<String>,
    pub od_range: Option<String>,
    pub thickness_range: Option<String>,
    pub backing: Option<String>,
    pub consumable_range: Option<String>,
    pub issuer_cert_no: Option<String>,
    pub wqt_ref: Option<String>,
    pub issued_in_project: Option<String>,
    pub qualified_position: Option<String>,
    pub note: Option<String>,
}

pub const CERTIFICATE_COLUMNS: [(&str, &str); 19] = [
    ("welder", "Welder"),
    ("code", "Code"),
    ("discipline", "Discipline"),
    ("process", "Process"),
    ("position", "Position"),
    ("origin", "Origin"),
    ("dateOfTest", "Date of test"),
    ("validUntil", "Valid until"),
    ("expiryDate", "Expiry date"),
    ("baseMetal", "Base metal"),
    ("odRange", "OD range"),
    ("thicknessRange", "Thickness range"),
    ("backing", "Backing"),
    ("consumableRange", "Consumable range"),
    ("issuerCertNo", "Issuer cert no"),
    ("wqtRef", "WQT ref"),
    ("issuedInProject", "Issued in project"),
    ("qualifiedPosition", "Qualified position"),
    ("note", "Note"),
];

pub fn parse_certificates(grid: &Grid) -> ParseResult<CertificateImportRow> {
    if grid.rows.len() < 2 {
        return ParseResult::failed(
            &grid.sheet_name,
            "The sheet needs a header row and at least one data row.",
        );
    }

    let mut header_row = None;
    let mut index = BTreeMap::new();
    for (row_index, row) in grid.rows.iter().take(20).enumerate() {
        let mut claimed = BTreeSet::new();
        let mut found = BTreeMap::new();
        for (field, header) in CERTIFICATE_COLUMNS {
            let (spaced, joined) = ImportCells::header_key(Some(header));
            for (column, cell) in row.cells.iter().enumerate() {
                if claimed.contains(&column) {
                    continue;
                }
                let (cell_spaced, cell_joined) = ImportCells::header_key(cell.as_deref());
                if cell_spaced == spaced || cell_joined == joined {
                    claimed.insert(column);
                    found.insert(field.to_string(), column);
                    break;
                }
            }
        }
        if found.contains_key("welder") && found.contains_key("code") && found.len() >= 5 {
            header_row = Some(row_index);
            index = found;
            break;
        }
    }
    let Some(header_row) = header_row else {
        return ParseResult::failed(
            &grid.sheet_name,
            "No certificate header row found — expected one row in the first 20 rows carrying 'Welder', 'Code' and at least three more of the export's columns. Export the file from the certificates page and fill it in.",
        );
    };

    let mapped: Vec<usize> = index.values().copied().collect();
    let mut result = ParseResult {
        sheet_name: grid.sheet_name.clone(),
        header_row,
        rows: Vec::new(),
        issues: Vec::new(),
        warnings: Vec::new(),
        error: None,
        present_fields: CERTIFICATE_COLUMNS
            .iter()
            .filter(|(field, _)| index.contains_key(*field))
            .map(|(field, _)| field.to_string())
            .collect(),
        present_custom_fields: Vec::new(),
    };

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
    let missing: Vec<&str> = CERTIFICATE_COLUMNS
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

    let mut seen_keys = BTreeSet::new();
    let mut seen_issuers: BTreeMap<String, usize> = BTreeMap::new();
    let mut started = false;
    for row in grid.rows.iter().skip(header_row + 1) {
        let source_row = row.source_row;
        let blank = mapped.iter().all(|column| {
            ImportCells::text(row.cells.get(*column).and_then(|cell| cell.as_ref())).is_empty()
        });
        if blank {
            if started {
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
        let parse_date = |field: &str, issues: &mut Vec<ImportRowIssue>| -> Option<NaiveDate> {
            let text = raw(field);
            if text.is_empty() {
                return None;
            }
            if let Some(value) = ImportCells::parse_date(&text) {
                return Some(value);
            }
            issues.push(ImportRowIssue::new(
                source_row,
                field,
                format!(
                    "'{text}' is not a date. Write it as yyyy-MM-dd — the shape the export uses."
                ),
            ));
            None
        };

        let welder = raw("welder");
        let code = raw("code");
        let origin_text = raw("origin");
        let origin = if origin_text.is_empty() {
            None
        } else if let Some(canonical) = registers::origin_canonical(Some(&origin_text)) {
            Some(canonical.to_string())
        } else {
            result.issues.push(ImportRowIssue::new(
                source_row,
                "origin",
                format!(
                    "'{origin_text}' is not an origin this app knows. Use one of: {}, {}, {} — or leave it empty.",
                    registers::ORIGIN_NEW_QUALIFIED,
                    registers::ORIGIN_PRE_QUALIFIED,
                    registers::ORIGIN_RE_QUALIFIED
                ),
            ));
            None
        };
        let date_of_test = parse_date("dateOfTest", &mut result.issues);
        let valid_until = parse_date("validUntil", &mut result.issues);
        let expiry_date = parse_date("expiryDate", &mut result.issues);

        for (field, message) in [
            (
                "welder",
                "Welder is required — the holder's name as the roster spells it.",
            ),
            ("code", "Code is required."),
            ("discipline", "Discipline is required."),
            ("process", "Process is required."),
            ("position", "Position is required."),
            ("dateOfTest", "Date of test is required."),
            ("validUntil", "Valid until is required."),
        ] {
            if raw(field).is_empty() {
                result
                    .issues
                    .push(ImportRowIssue::new(source_row, field, message));
            }
        }
        if let (Some(test), Some(valid)) = (date_of_test, valid_until)
            && let Some(problem) = registers::cert_valid_until_problem(
                test,
                valid,
                origin.as_deref().or(Some(registers::ORIGIN_PRE_QUALIFIED)),
            )
        {
            result
                .issues
                .push(ImportRowIssue::new(source_row, "validUntil", problem));
        }

        let key = format!("{welder}/{code}");
        if !welder.is_empty() && !code.is_empty() && !seen_keys.insert(key) {
            result.issues.push(ImportRowIssue::new(
                source_row,
                "code",
                format!("Welder '{welder}' already has code '{code}' earlier in this file — one qualification, one row."),
            ));
        }
        let issuer = raw("issuerCertNo");
        if !issuer.trim().is_empty() {
            if let Some(first) = seen_issuers.get(issuer.trim()) {
                result.issues.push(ImportRowIssue::new(
                    source_row,
                    "issuerCertNo",
                    format!(
                        "Certificate number '{}' is already on row {first} of this file — one number, one certificate.",
                        issuer.trim()
                    ),
                ));
            } else {
                seen_issuers.insert(issuer.trim().to_string(), source_row);
            }
        }

        result.rows.push(CertificateImportRow {
            source_row,
            welder,
            code,
            discipline: raw("discipline"),
            process: raw("process"),
            position: raw("position"),
            origin,
            date_of_test: date_of_test.unwrap_or_else(|| NaiveDate::from_ymd_opt(1, 1, 1).unwrap()),
            valid_until: valid_until.unwrap_or_else(|| NaiveDate::from_ymd_opt(1, 1, 1).unwrap()),
            expiry_date,
            base_metal: ImportCells::blank(raw("baseMetal")),
            od_range: ImportCells::blank(raw("odRange")),
            thickness_range: ImportCells::blank(raw("thicknessRange")),
            backing: ImportCells::blank(raw("backing")),
            consumable_range: ImportCells::blank(raw("consumableRange")),
            issuer_cert_no: ImportCells::blank(issuer),
            wqt_ref: ImportCells::blank(raw("wqtRef")),
            issued_in_project: ImportCells::blank(raw("issuedInProject")),
            qualified_position: ImportCells::blank(raw("qualifiedPosition")),
            note: ImportCells::blank(raw("note")),
        });
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn certificate_import_checks_origin_and_issuer_uniqueness() {
        let grid = Grid {
            sheet_name: "Certificates".into(),
            rows: vec![
                super::super::GridRow {
                    source_row: 1,
                    cells: CERTIFICATE_COLUMNS
                        .iter()
                        .map(|(_, header)| Some(header.to_string()))
                        .collect(),
                },
                super::super::GridRow {
                    source_row: 2,
                    cells: vec![
                        Some("NGUYEN A".into()),
                        Some("C-1".into()),
                        Some("WPS".into()),
                        Some("SMAW".into()),
                        Some("1G".into()),
                        Some("New Qualified".into()),
                        Some("2026-01-01".into()),
                        Some("2026-06-30".into()),
                        None,
                        None,
                        None,
                        None,
                        None,
                        None,
                        Some("INY-1".into()),
                        None,
                        None,
                        None,
                        None,
                    ],
                },
                super::super::GridRow {
                    source_row: 3,
                    cells: vec![
                        Some("NGUYEN B".into()),
                        Some("C-2".into()),
                        Some("WPS".into()),
                        Some("SMAW".into()),
                        Some("1G".into()),
                        Some("unknown".into()),
                        Some("2026-01-01".into()),
                        Some("2026-06-30".into()),
                        None,
                        None,
                        None,
                        None,
                        None,
                        None,
                        Some("INY-1".into()),
                        None,
                        None,
                        None,
                        None,
                    ],
                },
            ],
        };
        let parsed = parse_certificates(&grid);
        assert_eq!(parsed.rows.len(), 2);
        assert!(
            parsed
                .issues
                .iter()
                .any(|issue| issue.source_row == 3 && issue.field == "origin")
        );
        assert!(
            parsed
                .issues
                .iter()
                .any(|issue| issue.source_row == 3 && issue.field == "issuerCertNo")
        );
    }
}
