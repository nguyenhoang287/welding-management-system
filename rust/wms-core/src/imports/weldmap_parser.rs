//! Weld Map workbook parser, ported from `WMS.Domain.ProjectControl.WeldMapParser`.
//!
//! <para>Headers are matched by NAME in three passes — the project's configured
//! header, the canonical field name, then a pattern. Position is never trusted:
//! clients rearrange columns. A blank row ends the data block so signature and
//! summary rows below it cannot become welds.</para>

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value, json};

use super::{Grid, ImportCells};
use crate::project_control::{self, COLUMNS};

#[derive(Debug, Clone, PartialEq)]
pub struct WeldMapImportedRow {
    pub source_row: usize,
    pub values: BTreeMap<String, String>,
    pub extra: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct WeldMapParseResult {
    pub sheet_name: String,
    pub header_row: usize,
    pub rows: Vec<WeldMapImportedRow>,
    pub issues: Vec<(usize, String)>,
    pub warnings: Vec<String>,
    pub error: Option<String>,
}

impl WeldMapParseResult {
    pub fn can_commit(&self) -> bool {
        self.error.is_none() && self.issues.is_empty() && !self.rows.is_empty()
    }
}

fn normalize_header(raw: Option<&str>) -> String {
    ImportCells::normalize_header(raw)
}

fn pattern_for(field: &str) -> Option<&'static str> {
    Some(match field {
        "ProjectCode" => "^project code$|^proj code$",
        "FacilityCode" => "^facility( code)?$",
        "Priority" => "^priority$",
        "AFCDrawingNo" => "^(afc|approval for construction).*(drawing|dwg)|^afc dwg$",
        "AFCSheet" => "^(afc|approval for construction).*sheet$|^afc sh$",
        "AFCRev" => "^(afc|approval for construction).*(rev|revision)$",
        "WeldMapDrawingNo" => "^(weld map|wm|welder map).*(drawing|dwg)|^wm dwg$",
        "WMSheet" => "^(weld map|wm|welder map).*sheet$|^wm sh$",
        "WMRev" => "^(weld map|wm|welder map).*(rev|revision)$",
        "PieceMarkNo" => "^(piece mark( no)?|mark)$",
        "PieceDescription" => "^(piece )?description$",
        "PieceMat" => "^(piece )?(mat|material)$",
        "PartCat" => "^part cat(egory)?$",
        "PieceMarkNo02" => "^(piece mark no 02|piece 2 mark|mark 02|side 2 mark|second mark)$",
        "PieceDescriptionNo02" => {
            "^(piece )?description (no 02|2)|piece 2 description|second description$"
        }
        "Piece2Mat" => "^(piece 2 (mat|material)|piece (mat|material) 02|second (mat|material))$",
        "Piece2Cat" => "^(piece 2 cat|part 2 cat|second part cat)$",
        "InspectionLevel" => "^inspection level$",
        "StructuralCategory" => "^structural cat(egory)?$",
        "JointNo" => "^joint( no|number)?$",
        "WeldType" => "^weld( type)?$|^weld joint type$",
        "CAT" => "^cat$|^category$",
        "CATCAL" => "^cat cal|^calculated cat(egory)?$",
        "UTLAMPercent" => "^(ut lam|utlam)(%| percent(age)?)?$",
        "UTPercent" => "^ut(%| percent(age)?)?$",
        "MTPercent" => "^mt(%| percent(age)?)?$",
        "RTPercent" => "^rt(%| percent(age)?)?$",
        "PTPercent" => "^pt(%| percent(age)?)?$",
        "PAUTPercent" => "^(paut|pa ut)(%| percent(age)?)?$",
        "LengthWeld" => "^(weld )?length$|^length weld$",
        "ThicknessWeld" => "^(weld )?thickness$|^thickness weld$",
        "WPSNo" => "^wps( no|number)?$",
        "Remark" => "^remark$|^note$|^remarks$",
        "FabricationType" => "^fabrication( type)?$",
        _ => return None,
    })
}

fn simple_match(normalized: &str, pattern: &str) -> bool {
    let alternatives: Vec<&str> = pattern.split('|').map(|part| part.trim()).collect();
    alternatives.iter().any(|candidate| {
        let candidate = candidate.trim_start_matches('^').trim_end_matches('$');
        let candidate = candidate
            .replace("( no)?", "")
            .replace("(egory)?", "")
            .replace("(age)?", "")
            .replace("( type)?", "")
            .replace("(mat|material)", "mat")
            .replace("(drawing|dwg)", "drawing")
            .replace("( no|number)?", "")
            .replace("(rev|revision)", "rev")
            .replace("  ", " ");
        let exact = candidate.trim();
        normalized == exact || normalized.starts_with(exact)
    })
}

fn map_columns(
    header: &[super::Cell],
    settings: &wms_contract::WeldMapSettings,
) -> BTreeMap<String, usize> {
    let normalized: Vec<(usize, String)> = header
        .iter()
        .enumerate()
        .filter_map(|(column, cell)| {
            let text = normalize_header(cell.as_deref());
            (!text.is_empty()).then_some((column, text))
        })
        .collect();
    let mut claimed = BTreeSet::new();
    let mut index = BTreeMap::new();
    for column in &settings.columns {
        let configured = normalize_header(Some(&column.header));
        let canonical = normalize_header(Some(&column.field));
        for (candidate_column, candidate_text) in &normalized {
            if claimed.contains(candidate_column) {
                continue;
            }
            if *candidate_text == configured || *candidate_text == canonical {
                index.insert(column.field.clone(), *candidate_column);
                claimed.insert(*candidate_column);
                break;
            }
        }
        if index.contains_key(&column.field) {
            continue;
        }
        if let Some(pattern) = pattern_for(&column.field) {
            if let Some((candidate_column, _)) =
                normalized.iter().find(|(candidate_column, text)| {
                    !claimed.contains(candidate_column) && simple_match(text, pattern)
                })
            {
                index.insert(column.field.clone(), *candidate_column);
                claimed.insert(*candidate_column);
            }
        }
    }
    for (field, pattern) in [("WMID", "^wmid$"), ("Rev", "^rev$")] {
        if let Some((candidate_column, _)) = normalized.iter().find(|(candidate_column, text)| {
            !claimed.contains(candidate_column) && simple_match(text, pattern)
        }) {
            index.insert(field.to_string(), *candidate_column);
            claimed.insert(*candidate_column);
        }
    }
    index
}

pub fn parse(grid: &Grid, settings: &wms_contract::WeldMapSettings) -> WeldMapParseResult {
    let failed = |error: &str| WeldMapParseResult {
        sheet_name: grid.sheet_name.clone(),
        header_row: usize::MAX,
        rows: Vec::new(),
        issues: Vec::new(),
        warnings: Vec::new(),
        error: Some(error.to_string()),
    };
    if grid.rows.len() < 2 {
        return failed("The sheet needs a header row and at least one data row.");
    }
    let required: Vec<&str> = settings
        .columns
        .iter()
        .filter(|column| project_control::is_required(&column.field))
        .map(|column| column.field.as_str())
        .collect();
    let header = grid
        .rows
        .iter()
        .take(20)
        .enumerate()
        .find_map(|(index, row)| {
            let index_map = map_columns(&row.cells, settings);
            (!index_map.is_empty() && required.iter().all(|field| index_map.contains_key(*field)))
                .then_some((index, index_map))
        });
    let Some((header_row, columns)) = header else {
        return failed(
            "No Weld Map header row found — expected one row in the first 20 rows containing all required columns.",
        );
    };

    let mapped: BTreeSet<usize> = columns.values().copied().collect();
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
            "Columns not mapped to the project settings are kept in source data: {}",
            unmapped.join(", ")
        ));
    }

    let mut rows = Vec::new();
    let mut issues = Vec::new();
    let mut started = false;
    for row in grid.rows.iter().skip(header_row + 1) {
        let blank = columns.values().all(|column| {
            ImportCells::text(row.cells.get(*column).and_then(|cell| cell.as_ref())).is_empty()
        });
        if blank {
            if started {
                break;
            }
            continue;
        }
        started = true;
        let mut values = BTreeMap::new();
        let mut extra = BTreeMap::new();
        for column in &settings.columns {
            let text = ImportCells::read(
                &row.cells,
                columns
                    .get(&column.field)
                    .map(|value| *value as i32)
                    .unwrap_or(-1),
            );
            if !COLUMNS.contains(&column.field.as_str()) {
                if !text.is_empty() {
                    extra.insert(column.field.clone(), text);
                }
                continue;
            }
            if column.field.ends_with("Percent")
                && !text.is_empty()
                && text
                    .parse::<f64>()
                    .map_or(true, |value| !(0.0..=100.0).contains(&value))
            {
                issues.push((
                    row.source_row,
                    format!(
                        "'{}' is '{}'. An NDT percentage must be a number from 0 to 100, or left empty.",
                        column.header, text
                    ),
                ));
            }
            values.insert(column.field.clone(), text);
        }
        for (column, cell) in grid.rows[header_row].cells.iter().enumerate() {
            if mapped.contains(&column) {
                continue;
            }
            let name = ImportCells::text(cell.as_ref()).trim().to_string();
            let value = ImportCells::read(&row.cells, column as i32);
            if !name.is_empty() && !value.is_empty() {
                extra.insert(name, value);
            }
        }
        rows.push(WeldMapImportedRow {
            source_row: row.source_row,
            values,
            extra,
        });
    }

    WeldMapParseResult {
        sheet_name: grid.sheet_name.clone(),
        header_row,
        rows,
        issues,
        warnings,
        error: None,
    }
}

pub fn fields_json(row: &WeldMapImportedRow) -> Value {
    let mut map = Map::new();
    for (key, value) in &row.values {
        map.insert(key.clone(), Value::String(value.clone()));
    }
    for (key, value) in &row.extra {
        map.insert(key.clone(), Value::String(value.clone()));
    }
    Value::Object(map)
}

pub fn duplicate_rows(rows: &[WeldMapImportedRow]) -> Vec<usize> {
    let mut seen = BTreeSet::new();
    let mut duplicates = Vec::new();
    for row in rows {
        let key = format!(
            "{} / {}",
            row.values
                .get("WeldMapDrawingNo")
                .map_or("", String::as_str)
                .trim()
                .to_ascii_lowercase(),
            row.values
                .get("JointNo")
                .map_or("", String::as_str)
                .trim()
                .to_ascii_lowercase()
        );
        if key == " / " {
            continue;
        }
        if !seen.insert(key.clone()) {
            duplicates.push(row.source_row);
        }
    }
    duplicates
}

pub fn import_report(
    batch_id: i64,
    source_name: &str,
    row_count: i32,
    sheet_name: &str,
    header_row: usize,
    warnings: Vec<String>,
) -> Value {
    json!({
        "batchId": batch_id,
        "sourceName": source_name,
        "rowCount": row_count,
        "sheetName": sheet_name,
        "headerRow": header_row as i32,
        "warnings": warnings,
    })
}
