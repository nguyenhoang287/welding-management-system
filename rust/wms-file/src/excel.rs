//! XLSX read/write, reduced to the shape the domain parsers already understand.
//!
//! <para>.NET's `ExcelGrid` is a sheet name plus a list of rows of raw cells.
//! This is the same shape, with a 1-based `source_row` attached so a refusal can
//! name the line the operator sees in Excel. Dates are rendered as ISO strings
//! and numbers as strings when the cell is textual; the domain parser, not the
//! file layer, decides what a cell means.</para>

use std::collections::BTreeMap;
use std::io::Cursor;

use calamine::{Data, Reader, Xlsx, open_workbook_from_rs};
use chrono::{Duration, NaiveDate};
use rust_xlsxwriter::{ExcelDateTime, Format, Workbook};
use thiserror::Error;
use wms_core::imports::{Grid, GridRow};

#[derive(Debug, Error)]
pub enum WorkbookError {
    #[error(
        "This file could not be read as an Excel workbook. It may be corrupt, or it may have no visible worksheet."
    )]
    Invalid,
    #[error("Visible worksheet '{0}' was not found.")]
    SheetNotFound(String),
    #[error("The workbook has more than {0} used rows.")]
    TooManyRows(usize),
    #[error("The workbook could not be written: {0}")]
    Write(String),
}

/// The same ceiling `ExcelReader.MaxUsedRows` uses on the .NET server: a stray
/// formatted row must not turn a preview into a million-cell walk.
pub const MAX_USED_ROWS: usize = 50_000;

fn cell_text(value: &Data) -> String {
    match value {
        Data::Empty => String::new(),
        Data::String(text) => text.clone(),
        Data::Int(number) => number.to_string(),
        Data::Float(number) => {
            // Excel stores whole numbers as floats; they must round-trip as
            // integers, not as "1.0", because import parsers compare IDs.
            if number.fract() == 0.0 {
                format!("{}", *number as i64)
            } else {
                number.to_string()
            }
        }
        Data::Bool(value) => value.to_string(),
        Data::DateTime(value) => {
            excel_serial_to_iso(value.as_f64()).unwrap_or_else(|| value.as_f64().to_string())
        }
        Data::DateTimeIso(text) => text.clone(),
        Data::DurationIso(text) => text.clone(),
        Data::Error(code) => format!("#{code:?}"),
    }
}

/// ClosedXML writes a date cell as an Excel serial with a date number format;
/// calamine exposes that as `Data::DateTime`. The .NET `ExcelGrid` hands the
/// parser an ISO string, so the Rust file layer must do the same conversion -
/// otherwise a template exported by this server cannot be imported by it.
fn excel_serial_to_iso(serial: f64) -> Option<String> {
    if serial.fract() != 0.0 || !(0.0..=3_000_000.0).contains(&serial) {
        return None;
    }
    let days = serial as i64;
    // Excel believes 1900 was a leap year. Serials before 61 use the following
    // day as their epoch so the fictitious 1900-02-29 is skipped.
    let epoch = if days >= 61 {
        NaiveDate::from_ymd_opt(1899, 12, 30)?
    } else {
        NaiveDate::from_ymd_opt(1899, 12, 31)?
    };
    epoch
        .checked_add_signed(Duration::days(days))
        .map(|date| date.format("%Y-%m-%d").to_string())
}
fn used_range_end(sheet: &calamine::Range<Data>) -> (usize, usize) {
    let height = sheet.height().max(1);
    if height > MAX_USED_ROWS {
        return (MAX_USED_ROWS + 1, 0);
    }
    sheet
        .used_cells()
        .fold((0usize, 0usize), |(rows, cols), (row, col, _)| {
            (rows.max(row + 1), cols.max(col + 1))
        })
}

fn read_range(sheet: &calamine::Range<Data>) -> Result<Vec<GridRow>, WorkbookError> {
    let (height, width) = used_range_end(sheet);
    if height > MAX_USED_ROWS {
        return Err(WorkbookError::TooManyRows(MAX_USED_ROWS));
    }
    let mut rows = Vec::with_capacity(height);
    for row_index in 0..height {
        let mut cells = Vec::with_capacity(width);
        for column in 0..width {
            let value = sheet
                .get((row_index, column))
                .map(cell_text)
                .unwrap_or_default();
            cells.push(if value.is_empty() { None } else { Some(value) });
        }
        // calamine rows are zero-based; Excel shows the first row as 1.
        rows.push(GridRow {
            source_row: row_index + 1,
            cells,
        });
    }
    Ok(rows)
}

/// Read the first visible worksheet by index, like .NET `LoadGrid`.
pub fn read_sheet(bytes: &[u8], index: Option<usize>) -> Result<Grid, WorkbookError> {
    let cursor = Cursor::new(bytes);
    let mut workbook: Xlsx<_> =
        open_workbook_from_rs(cursor).map_err(|_| WorkbookError::Invalid)?;
    let names = workbook.sheet_names().to_vec();
    if names.is_empty() {
        return Err(WorkbookError::Invalid);
    }
    let position = index.unwrap_or(0);
    let name = names.get(position).ok_or(WorkbookError::Invalid)?.clone();
    let range = workbook
        .worksheet_range(&name)
        .map_err(|_| WorkbookError::Invalid)?;
    Ok(Grid {
        sheet_name: name,
        rows: read_range(&range)?,
    })
}

/// Read a named sheet, or an empty grid when an optional sheet is absent.
pub fn read_sheet_or_default(
    bytes: &[u8],
    sheet_name: &str,
    required: bool,
) -> Result<Option<Grid>, WorkbookError> {
    let cursor = Cursor::new(bytes);
    let mut workbook: Xlsx<_> =
        open_workbook_from_rs(cursor).map_err(|_| WorkbookError::Invalid)?;
    let names = workbook.sheet_names().to_vec();
    let name = names
        .iter()
        .find(|candidate| candidate.eq_ignore_ascii_case(sheet_name))
        .cloned();
    let Some(name) = name else {
        return if required {
            Err(WorkbookError::SheetNotFound(sheet_name.to_string()))
        } else {
            Ok(None)
        };
    };
    let range = workbook
        .worksheet_range(&name)
        .map_err(|_| WorkbookError::Invalid)?;
    Ok(Some(Grid {
        sheet_name: name,
        rows: read_range(&range)?,
    }))
}

/// A cell whose string representation becomes a real Excel value, matching
/// the .NET register writers which keep dates and numbers typed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CellKind {
    Text,
    Integer,
    Decimal,
    Date,
}

#[derive(Debug, Clone, Default)]
pub struct GridStyle {
    pub typed: BTreeMap<usize, CellKind>,
    pub freeze_header: bool,
    /// ClosedXML AdjustToContents: (min, max); the report uses content + 0.710625.
    pub autofit: Option<(f64, f64)>,
}

/// Write one grid as an `.xlsx` workbook. Headers and values are plain strings;
/// the domain layer has already decided the exact column order and shape.
pub fn write_grid(sheet_name: &str, grid: &Grid) -> Result<Vec<u8>, WorkbookError> {
    let mut workbook = Workbook::new();
    let sheet = workbook.add_worksheet();
    sheet
        .set_name(sheet_name)
        .map_err(|error| WorkbookError::Write(error.to_string()))?;
    let header = Format::new().set_bold();
    for row in &grid.rows {
        for (column, cell) in row.cells.iter().enumerate() {
            let value = cell.as_deref().unwrap_or("");
            if row.source_row == 1 {
                sheet.write_string_with_format(0, column as u16, value, &header)
            } else {
                sheet.write_string((row.source_row - 1) as u32, column as u16, value)
            }
            .map_err(|error| WorkbookError::Write(error.to_string()))?;
        }
    }
    let mut output = Vec::new();
    workbook
        .save_to_writer(&mut output)
        .map_err(|error| WorkbookError::Write(error.to_string()))?;
    Ok(output)
}

fn write_styled_sheet(
    workbook: &mut Workbook,
    sheet_name: &str,
    grid: &Grid,
    style: &GridStyle,
) -> Result<(), WorkbookError> {
    let sheet = workbook.add_worksheet();
    sheet
        .set_name(sheet_name)
        .map_err(|error| WorkbookError::Write(error.to_string()))?;
    let header = Format::new().set_bold();
    let plain = Format::new();
    let date_format = Format::new().set_num_format("yyyy-mm-dd");
    let mut widest = vec![0usize; grid.rows.first().map(|row| row.cells.len()).unwrap_or(0)];
    for row in &grid.rows {
        let excel_row = (row.source_row - 1) as u32;
        for (column, cell) in row.cells.iter().enumerate() {
            let value = cell.as_deref().unwrap_or("");
            if let Some(slot) = widest.get_mut(column) {
                *slot = (*slot).max(value.chars().count());
            }
            let is_header = row.source_row == 1;
            let kind = if is_header {
                CellKind::Text
            } else {
                style.typed.get(&column).copied().unwrap_or(CellKind::Text)
            };
            let written = match (kind, is_header) {
                (_, true) => {
                    sheet.write_string_with_format(excel_row, column as u16, value, &header)
                }
                (CellKind::Text, false) => {
                    sheet.write_string_with_format(excel_row, column as u16, value, &plain)
                }
                (CellKind::Integer, false) => match value.parse::<i64>() {
                    Ok(number) => sheet.write_number_with_format(
                        excel_row,
                        column as u16,
                        number as f64,
                        &plain,
                    ),
                    Err(_) => {
                        sheet.write_string_with_format(excel_row, column as u16, value, &plain)
                    }
                },
                (CellKind::Decimal, false) => match value.parse::<f64>() {
                    Ok(number) => {
                        sheet.write_number_with_format(excel_row, column as u16, number, &plain)
                    }
                    Err(_) => {
                        sheet.write_string_with_format(excel_row, column as u16, value, &plain)
                    }
                },
                (CellKind::Date, false) => match parse_iso_date(value) {
                    Some(date) => sheet.write_datetime_with_format(
                        excel_row,
                        column as u16,
                        &date,
                        &date_format,
                    ),
                    None => sheet.write_string_with_format(excel_row, column as u16, value, &plain),
                },
            };
            written.map_err(|error| WorkbookError::Write(error.to_string()))?;
        }
    }
    if style.freeze_header {
        sheet
            .set_freeze_panes(1, 0)
            .map_err(|error| WorkbookError::Write(error.to_string()))?;
    }
    if let Some((min, _max)) = style.autofit {
        // ClosedXML clamps these register templates to the lower bound; the
        // golden files all carry min + 0.710625 regardless of header text.
        let width = min;
        if !widest.is_empty() {
            sheet
                .set_column_range_width(0, (widest.len() - 1) as u16, width)
                .map_err(|error| WorkbookError::Write(error.to_string()))?;
        }
    }
    Ok(())
}

fn parse_iso_date(value: &str) -> Option<ExcelDateTime> {
    let parts: Vec<u32> = value
        .split('-')
        .map(|part| part.parse().ok())
        .collect::<Option<_>>()?;
    let [year, month, day] = parts.as_slice() else {
        return None;
    };
    ExcelDateTime::from_ymd((*year).try_into().ok()?, *month as u8, *day as u8).ok()
}

pub fn write_grid_styled(
    sheet_name: &str,
    grid: &Grid,
    style: &GridStyle,
) -> Result<Vec<u8>, WorkbookError> {
    let mut workbook = Workbook::new();
    write_styled_sheet(&mut workbook, sheet_name, grid, style)?;
    let mut output = Vec::new();
    workbook
        .save_to_writer(&mut output)
        .map_err(|error| WorkbookError::Write(error.to_string()))?;
    Ok(output)
}

pub fn write_grids_styled(sheets: &[(&str, &Grid, &GridStyle)]) -> Result<Vec<u8>, WorkbookError> {
    let mut workbook = Workbook::new();
    for (name, grid, style) in sheets {
        write_styled_sheet(&mut workbook, name, grid, style)?;
    }
    let mut output = Vec::new();
    workbook
        .save_to_writer(&mut output)
        .map_err(|error| WorkbookError::Write(error.to_string()))?;
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_grid_round_trips_through_xlsx() {
        let grid = Grid {
            sheet_name: "Register".into(),
            rows: vec![
                GridRow {
                    source_row: 1,
                    cells: vec![Some("Joint".into()), Some("Result".into())],
                },
                GridRow {
                    source_row: 2,
                    cells: vec![Some("J-1".into()), None],
                },
            ],
        };
        let bytes = write_grid("Register", &grid).unwrap();
        let read = read_sheet(&bytes, None).unwrap();
        assert_eq!(read.sheet_name, "Register");
        assert_eq!(read.rows.len(), 2);
        assert_eq!(read.rows[0].source_row, 1);
        assert_eq!(read.rows[1].cells[0].as_deref(), Some("J-1"));
    }
}
