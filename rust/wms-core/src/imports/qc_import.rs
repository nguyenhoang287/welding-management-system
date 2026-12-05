//! QC workbook parser, ported from `WMS.Domain.Quality.QcImportParser`.
//!
//! <para>The Inspections sheet carries requests and, when filled, their result
//! facts. The optional Defects sheet carries defect facts linked back through
//! `(drawing, joint, reportNo)`. Nothing here touches the database: attempt and
//! report duplicates are checked in the file, then the transactional service
//! repeats the guard against the store.</para>

use std::collections::BTreeMap;

use chrono::NaiveDate;
use rust_decimal::Decimal;

use super::{Grid, ImportCells, ImportRowIssue};
use crate::quality::{
    InspectionDefectInput, InspectionLifecycleRules, InspectionRequestInput, InspectionResultInput,
    InspectionResults,
};

pub const SHEET: &str = "Inspections";
pub const DEFECT_SHEET: &str = "Defects";

pub const COLUMNS: [(&str, &str); 15] = [
    ("weldMapDrawingNo", "WeldMapDrawingNo"),
    ("jointNo", "JointNo"),
    ("method", "Method"),
    ("requestDate", "RequestDate"),
    ("requestNo", "RequestNo"),
    ("inspector", "Inspector"),
    ("coveragePercent", "CoveragePercent"),
    ("inspectionDate", "InspectionDate"),
    ("reportNo", "ReportNo"),
    ("acceptanceStandard", "AcceptanceStandard"),
    ("acceptanceClause", "AcceptanceClause"),
    ("result", "Result"),
    ("resultInspector", "ResultInspector"),
    ("notes", "Notes"),
    ("resultNotes", "ResultNotes"),
];

pub const DEFECT_COLUMNS: [(&str, &str); 9] = [
    ("weldMapDrawingNo", "WeldMapDrawingNo"),
    ("jointNo", "JointNo"),
    ("reportNo", "ReportNo"),
    ("defectType", "DefectType"),
    ("location", "Location"),
    ("size", "Size"),
    ("length", "Length"),
    ("unit", "Unit"),
    ("notes", "Notes"),
];

#[derive(Debug, Clone, PartialEq)]
pub struct QcImportDefect {
    pub source_row: usize,
    pub inspection_source_row: usize,
    pub defect_type: String,
    pub location: String,
    pub size: Option<Decimal>,
    pub length: Option<Decimal>,
    pub unit: Option<String>,
    pub notes: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct QcImportRequest {
    pub source_row: usize,
    pub weld_map_drawing_no: String,
    pub joint_no: String,
    pub method: String,
    pub request_date: NaiveDate,
    pub request_no: Option<String>,
    pub inspector: Option<String>,
    pub coverage_percent: Option<Decimal>,
    pub notes: Option<String>,
    pub carry_result: bool,
    pub inspection_date: Option<NaiveDate>,
    pub report_no: Option<String>,
    pub acceptance_standard: Option<String>,
    pub acceptance_clause: Option<String>,
    pub result: Option<String>,
    pub result_inspector: Option<String>,
    pub result_notes: Option<String>,
    pub defects: Vec<QcImportDefect>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct QcImportParseResult {
    pub requests: Vec<QcImportRequest>,
    pub orphan_defects: Vec<QcImportDefect>,
    pub issues: Vec<ImportRowIssue>,
    pub warnings: Vec<String>,
    pub error: Option<String>,
}

impl QcImportParseResult {
    pub fn can_commit(&self) -> bool {
        self.error.is_none() && self.issues.is_empty() && !self.requests.is_empty()
    }
}

fn header_index(
    grid: &Grid,
    columns: &[(&str, &str)],
    required: &[&str],
) -> Option<(usize, BTreeMap<String, usize>)> {
    for (row_index, row) in grid.rows.iter().take(20).enumerate() {
        let mut index = BTreeMap::new();
        for (field, header) in columns {
            let expected = ImportCells::header_key(Some(header)).1;
            for (column, cell) in row.cells.iter().enumerate() {
                if ImportCells::header_key(cell.as_deref()).1 == expected {
                    index.insert((*field).to_string(), column);
                    break;
                }
            }
        }
        if required.iter().all(|field| index.contains_key(*field)) {
            return Some((row_index, index));
        }
    }
    None
}

fn read(cells: &[super::Cell], index: &BTreeMap<String, usize>, field: &str) -> String {
    ImportCells::read(
        cells,
        index.get(field).map(|value| *value as i32).unwrap_or(-1),
    )
}

fn parse_date(
    text: &str,
    field: &str,
    source_row: usize,
    issues: &mut Vec<ImportRowIssue>,
    required: bool,
) -> Option<NaiveDate> {
    if text.is_empty() {
        if required {
            issues.push(ImportRowIssue::new(
                source_row,
                field,
                "Date is required (yyyy-MM-dd).",
            ));
        }
        return None;
    }
    if let Some(value) = ImportCells::parse_date(text) {
        return Some(value);
    }
    issues.push(ImportRowIssue::new(
        source_row,
        field,
        format!("'{text}' is not a date. Write it as yyyy-MM-dd."),
    ));
    None
}

fn parse_decimal(
    text: &str,
    field: &str,
    source_row: usize,
    issues: &mut Vec<ImportRowIssue>,
) -> Option<Decimal> {
    if text.is_empty() {
        return None;
    }
    if let Some(value) = ImportCells::parse_quantity(text) {
        return Some(value);
    }
    issues.push(ImportRowIssue::new(
        source_row,
        field,
        format!("'{text}' is not a number; use a dot as the decimal separator."),
    ));
    None
}

pub fn parse(grid: &Grid, defect_grid: Option<&Grid>) -> QcImportParseResult {
    if grid.rows.len() < 2 {
        return QcImportParseResult {
            requests: Vec::new(),
            orphan_defects: Vec::new(),
            issues: Vec::new(),
            warnings: Vec::new(),
            error: Some(
                "The Inspections sheet needs a header row and at least one data row.".into(),
            ),
        };
    }
    let Some((header_row, index)) = header_index(
        grid,
        &COLUMNS,
        &["weldMapDrawingNo", "jointNo", "method", "requestDate"],
    ) else {
        return QcImportParseResult {
            requests: Vec::new(),
            orphan_defects: Vec::new(),
            issues: Vec::new(),
            warnings: Vec::new(),
            error: Some("The Inspections sheet has no valid header row (first 20 rows).".into()),
        };
    };

    let mut issues = Vec::new();
    let mut requests = Vec::new();
    let mut seen_attempts: BTreeMap<String, usize> = BTreeMap::new();
    let mut seen_reports: BTreeMap<String, usize> = BTreeMap::new();
    let mut started = false;

    // The inspector is the account that imports the file (the NDT contractor),
    // stored as a user reference; the workbook's free-text inspector columns
    // would otherwise overwrite that truth. Say so instead of dropping cells
    // silently, and name unknown columns the same way.
    let mut warnings = Vec::new();
    for (field, header) in COLUMNS {
        if matches!(field, "inspector" | "resultInspector") && index.contains_key(field) {
            warnings.push(format!(
                "Column '{header}' is ignored: the inspector is the account that imports the file."
            ));
        }
    }
    let known_headers: Vec<String> = COLUMNS
        .iter()
        .map(|(_, header)| ImportCells::header_key(Some(header)).1)
        .collect();
    for cell in &grid.rows[header_row].cells {
        let text = ImportCells::text(cell.as_ref());
        if text.trim().is_empty() {
            continue;
        }
        let joined = ImportCells::header_key(Some(&text)).1;
        if !known_headers.contains(&joined) {
            warnings.push(format!("Unknown column '{text}' is ignored."));
        }
    }

    for row in grid.rows.iter().skip(header_row + 1) {
        let source_row = row.source_row;
        if row
            .cells
            .iter()
            .all(|cell| ImportCells::text(cell.as_ref()).trim().is_empty())
        {
            if started {
                break;
            }
            continue;
        }
        started = true;
        let drawing = read(&row.cells, &index, "weldMapDrawingNo");
        let joint = read(&row.cells, &index, "jointNo");
        let method = read(&row.cells, &index, "method");
        let request_text = read(&row.cells, &index, "requestDate");
        let request_date = parse_date(&request_text, "requestDate", source_row, &mut issues, true);
        let coverage = parse_decimal(
            &read(&row.cells, &index, "coveragePercent"),
            "coveragePercent",
            source_row,
            &mut issues,
        );
        let inspection_text = read(&row.cells, &index, "inspectionDate");
        let report_no = ImportCells::blank(read(&row.cells, &index, "reportNo"));
        let result = ImportCells::blank(read(&row.cells, &index, "result"));
        let carry_result = !inspection_text.is_empty() || report_no.is_some() || result.is_some();
        let inspection_date = if carry_result {
            parse_date(
                &inspection_text,
                "inspectionDate",
                source_row,
                &mut issues,
                true,
            )
        } else {
            None
        };
        let standard = ImportCells::blank(read(&row.cells, &index, "acceptanceStandard"));
        let clause = ImportCells::blank(read(&row.cells, &index, "acceptanceClause"));

        for (field, message) in
            InspectionLifecycleRules::validate_request(Some(&InspectionRequestInput {
                weld_map_drawing_no: Some(drawing.clone()),
                joint_no: Some(joint.clone()),
                method: Some(method.clone()),
                request_date,
                request_no: ImportCells::blank(read(&row.cells, &index, "requestNo")),
                inspector: None,
                coverage_percent: coverage,
                notes: ImportCells::blank(read(&row.cells, &index, "notes")),
            }))
        {
            issues.push(ImportRowIssue::new(source_row, field, message));
        }
        if carry_result {
            for (field, message) in
                InspectionLifecycleRules::validate_result(Some(&InspectionResultInput {
                    inspection_id: Some(1),
                    inspection_date,
                    report_no: report_no.clone(),
                    acceptance_standard: standard.clone(),
                    acceptance_clause: clause.clone(),
                    result: result
                        .clone()
                        .or(Some(InspectionResults::PENDING.to_string())),
                    inspector: None,
                    notes: ImportCells::blank(read(&row.cells, &index, "resultNotes")),
                }))
            {
                issues.push(ImportRowIssue::new(source_row, field, message));
            }
        }
        if let (Some(requested), Some(inspected)) = (request_date, inspection_date)
            && inspected < requested
        {
            issues.push(ImportRowIssue::new(
                source_row,
                "inspectionDate",
                "Inspection date cannot precede the request date.",
            ));
        }
        let identity = InspectionLifecycleRules::attempt_key(
            Some(&drawing),
            Some(&joint),
            Some(&method),
            request_date.unwrap_or_else(|| NaiveDate::from_ymd_opt(1, 1, 1).unwrap()),
        );
        if !drawing.is_empty() && !joint.is_empty() {
            if let Some(first) = seen_attempts.get(&identity) {
                issues.push(ImportRowIssue::new(
                    source_row,
                    "weldMapDrawingNo",
                    format!(
                        "This exact inspection attempt is already on row {first} of this file."
                    ),
                ));
            } else {
                seen_attempts.insert(identity, source_row);
            }
        }
        if let Some(report) = &report_no {
            let key = InspectionLifecycleRules::report_key(Some(report));
            if let Some(first) = seen_reports.get(&key) {
                issues.push(ImportRowIssue::new(
                    source_row,
                    "reportNo",
                    format!("Report number '{report}' is already on row {first} of this file."),
                ));
            } else {
                seen_reports.insert(key, source_row);
            }
        }

        requests.push(QcImportRequest {
            source_row,
            weld_map_drawing_no: drawing,
            joint_no: joint,
            method,
            request_date: request_date.unwrap_or_else(|| NaiveDate::from_ymd_opt(1, 1, 1).unwrap()),
            request_no: ImportCells::blank(read(&row.cells, &index, "requestNo")),
            inspector: None,
            coverage_percent: coverage,
            notes: ImportCells::blank(read(&row.cells, &index, "notes")),
            carry_result,
            inspection_date,
            report_no,
            acceptance_standard: standard,
            acceptance_clause: clause,
            result,
            result_inspector: None,
            result_notes: ImportCells::blank(read(&row.cells, &index, "resultNotes")),
            defects: Vec::new(),
        });
    }

    let mut orphan_defects = Vec::new();
    if let Some(defects) = defect_grid {
        if let Some((defect_header, defect_index)) = header_index(
            defects,
            &DEFECT_COLUMNS,
            &["weldMapDrawingNo", "jointNo", "defectType", "location"],
        ) {
            let mut defect_started = false;
            for row in defects.rows.iter().skip(defect_header + 1) {
                let source_row = row.source_row;
                if row
                    .cells
                    .iter()
                    .all(|cell| ImportCells::text(cell.as_ref()).trim().is_empty())
                {
                    if defect_started {
                        break;
                    }
                    continue;
                }
                defect_started = true;
                let drawing = read(&row.cells, &defect_index, "weldMapDrawingNo");
                let joint = read(&row.cells, &defect_index, "jointNo");
                let report = ImportCells::blank(read(&row.cells, &defect_index, "reportNo"));
                let mut candidates: Vec<&QcImportRequest> = requests
                    .iter()
                    .filter(|request| {
                        request.weld_map_drawing_no.eq_ignore_ascii_case(&drawing)
                            && request.joint_no.eq_ignore_ascii_case(&joint)
                            && request.carry_result
                            && report.as_ref().is_none_or(|wanted| {
                                InspectionLifecycleRules::report_key(request.report_no.as_deref())
                                    == InspectionLifecycleRules::report_key(Some(wanted))
                            })
                    })
                    .collect();
                let target_row = if candidates.len() == 1 {
                    Some(candidates.remove(0).source_row)
                } else {
                    None
                };
                let Some(inspection_source_row) = target_row else {
                    issues.push(ImportRowIssue::new(
                        source_row,
                        "reportNo",
                        format!(
                            "Defect does not identify exactly one result-bearing inspection in this file ({} match this drawing/joint). Fill ReportNo to choose one.",
                            candidates.len()
                        ),
                    ));
                    continue;
                };
                let defect_type = read(&row.cells, &defect_index, "defectType");
                let location = read(&row.cells, &defect_index, "location");
                let size = parse_decimal(
                    &read(&row.cells, &defect_index, "size"),
                    "size",
                    source_row,
                    &mut issues,
                );
                let length = parse_decimal(
                    &read(&row.cells, &defect_index, "length"),
                    "length",
                    source_row,
                    &mut issues,
                );
                for (field, message) in
                    InspectionLifecycleRules::validate_defect(Some(&InspectionDefectInput {
                        inspection_id: Some(1),
                        defect_type: Some(defect_type.clone()),
                        location: Some(location.clone()),
                        size,
                        length,
                        unit: ImportCells::blank(read(&row.cells, &defect_index, "unit")),
                        notes: ImportCells::blank(read(&row.cells, &defect_index, "notes")),
                    }))
                {
                    issues.push(ImportRowIssue::new(source_row, field, message));
                }
                orphan_defects.push(QcImportDefect {
                    source_row,
                    inspection_source_row,
                    defect_type,
                    location,
                    size,
                    length,
                    unit: ImportCells::blank(read(&row.cells, &defect_index, "unit")),
                    notes: ImportCells::blank(read(&row.cells, &defect_index, "notes")),
                });
            }
        } else {
            issues.push(ImportRowIssue::new(
                1,
                "defects",
                "The Defects sheet has no valid header row.",
            ));
        }
    }

    for request in &mut requests {
        request.defects = orphan_defects
            .iter()
            .filter(|defect| defect.inspection_source_row == request.source_row)
            .cloned()
            .collect();
    }
    orphan_defects.retain(|defect| {
        !requests
            .iter()
            .any(|request| request.source_row == defect.inspection_source_row)
    });

    QcImportParseResult {
        requests,
        orphan_defects,
        issues,
        warnings,
        error: None,
    }
}
