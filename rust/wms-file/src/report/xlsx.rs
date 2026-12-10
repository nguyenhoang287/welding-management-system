use chrono::{Datelike, Timelike};

use crate::WorkbookError;

use super::{
    FAILURE_RED, HEADER_FILL, ReportCell, ReportCellStyle, ReportData, ReportError, ReportValue,
    qc_period, sheet_name,
};

pub(super) fn xlsx_header_lines(report: &ReportData) -> Vec<String> {
    if !report.is_production() && !report.is_qc() {
        return report.header_lines();
    }
    let generated = format!(
        "Ngày xuất: {} UTC",
        report.generated_at_utc.format("%d-%m-%Y %H:%M")
    );
    if report.is_production() {
        // JointProductionReportXlsx writes a fixed title block: row 1 title,
        // row 2 project, row 3 client, row 4 "Ngày xuất", row 5 drawing in A and
        // stage in B. Keeping the two filters in separate cells matters: a file
        // forwarded by email must stay filterable, and concatenating them into A5
        // also made a stage-only export index past the end of the header list.
        let mut lines = vec![
            report.title.clone(),
            format!("Dự án: {} ({})", report.project_name, report.project_code),
        ];
        if let Some(client) = report.client.as_deref().filter(|c| !c.trim().is_empty()) {
            lines.push(format!("Chủ đầu tư: {client}"));
        }
        lines.push(generated);
        if let Some(drawing) = report
            .filters
            .iter()
            .find(|filter| filter.label == "Bản vẽ")
        {
            lines.push(format!("Bản vẽ: {}", drawing.value));
        }
        return lines;
    }
    let mut generated_qc = generated;
    if let Some(client) = report.client.as_deref().filter(|c| !c.trim().is_empty())
        && !report.is_qc()
    {
        generated_qc.push_str(&format!(" · Chủ đầu tư: {client}"));
    }
    // QcReportXlsx.WriteReport prints only the rule version on row 3. The
    // drawing/joint/method/result filters belong to the register export, not
    // to this report; echoing them here made the counter row drift off row 5.
    if let Some(rule) = report.filters.iter().find(|filter| filter.label == "Rule") {
        generated_qc.push_str(&format!(" · Rule: {}", rule.value));
    }
    let period = qc_period(report);
    let counters = report
        .counters
        .iter()
        .map(|counter| {
            // ClosedXML's report writer spells the defect count "Lỗi"; the PDF
            // and DOCX writers spell it "Số lỗi". The wire model keeps one
            // label and each adapter renders its own spelling.
            let label = if counter.label == "Số lỗi" {
                "Lỗi"
            } else {
                counter.label.as_str()
            };
            format!("{label}: {}", counter.value)
        })
        .collect::<Vec<_>>()
        .join(" · ");
    vec![
        report.title.clone(),
        format!("Dự án: {} ({})", report.project_name, report.project_code),
        generated_qc,
        // QcReportXlsx.WriteReport writes the period basis on row 4. A reader
        // must know that a request without a result was filtered by its REQUEST
        // date, not silently treated as if it had passed a NDT on that day.
        format!("Kỳ: {period} (ngày kiểm tra; request chưa có kết quả dùng ngày yêu cầu)"),
        if counters.is_empty() {
            String::new()
        } else {
            counters
        },
        String::new(),
    ]
}

pub(super) fn write_structured_xlsx(report: &ReportData) -> Result<Vec<u8>, ReportError> {
    let mut workbook = rust_xlsxwriter::Workbook::new();
    let sheet = workbook.add_worksheet();
    sheet
        .set_name(sheet_name(report).as_ref())
        .map_err(|error| ReportError::Workbook(WorkbookError::Write(error.to_string())))?;
    let title_format = rust_xlsxwriter::Format::new().set_bold().set_font_size(14);
    sheet
        .write_string_with_format(0, 0, &report.title, &title_format)
        .map_err(xlsx_error)?;
    // The first line is the title written above. Every following line occupies
    // the matching 0-based row, so row 2 of the workbook is never left blank
    // (ClosedXML writes the project there) and the table header stays on row 7.
    for (row, line) in xlsx_header_lines(report).iter().enumerate().skip(1) {
        sheet
            .write_string(row as u32, 0, line)
            .map_err(xlsx_error)?;
    }
    if report.is_production() {
        // The stage filter is column B of Excel row 5, next to the drawing.
        if let Some(stage) = report.filters.iter().find(|filter| filter.label == "Bước") {
            sheet
                .write_string(4, 1, format!("Bước: {}", stage.value))
                .map_err(xlsx_error)?;
        }
    }
    // Reserve rows 1-6 for the title/filter/counter block and place the table
    // header on Excel row 7, including when optional lines are absent.
    let header_row = 6u32;
    let header_format = rust_xlsxwriter::Format::new()
        .set_bold()
        .set_background_color(format!("#{HEADER_FILL}").as_str());
    let failure_format =
        rust_xlsxwriter::Format::new().set_font_color(format!("#{FAILURE_RED}").as_str());
    for (column, heading) in report.columns.iter().enumerate() {
        sheet
            .write_string_with_format(header_row, column as u16, &heading.heading, &header_format)
            .map_err(xlsx_error)?;
    }
    // A workbook interns a format when a cell is written, so one shared
    // instance per (style, number format) is enough. Building a fresh
    // `Format` for every cell meant 1.25M temporary formats for a 50k x 25
    // export, each re-hashed into the workbook's format table.
    let normal_format = rust_xlsxwriter::Format::new();
    let decimal_format = rust_xlsxwriter::Format::new().set_num_format("0.###############");
    let date_format = rust_xlsxwriter::Format::new().set_num_format("dd-mm-yyyy");
    let datetime_format = rust_xlsxwriter::Format::new().set_num_format("dd-mm-yyyy hh:mm");
    let failure_decimal_format = failure_format.clone().set_num_format("0.###############");
    let failure_date_format = failure_format.clone().set_num_format("dd-mm-yyyy");
    let failure_datetime_format = failure_format.clone().set_num_format("dd-mm-yyyy hh:mm");
    let format_for = |cell: &ReportCell| match (cell.style, &cell.value) {
        (ReportCellStyle::Failure, ReportValue::Decimal(_)) => &failure_decimal_format,
        (ReportCellStyle::Failure, ReportValue::Date(_)) => &failure_date_format,
        (ReportCellStyle::Failure, ReportValue::DateTime(_)) => &failure_datetime_format,
        (ReportCellStyle::Failure, _) => &failure_format,
        (_, ReportValue::Decimal(_)) => &decimal_format,
        (_, ReportValue::Date(_)) => &date_format,
        (_, ReportValue::DateTime(_)) => &datetime_format,
        _ => &normal_format,
    };
    // Column widths are measured while writing instead of in a second pass
    // that called `text()` (and allocated) for every cell of the table.
    let mut widths: Vec<usize> = report
        .columns
        .iter()
        .map(|definition| definition.heading.chars().count())
        .collect();
    for (row_index, row) in report.rows.iter().enumerate() {
        for (column, cell) in row.iter().enumerate() {
            let text_width = cell_text_len(cell);
            if let Some(width) = widths.get_mut(column)
                && text_width > *width
            {
                *width = text_width;
            }
            let excel_row = header_row + 1 + row_index as u32;
            let excel_column = column as u16;
            if cell.style == ReportCellStyle::Missing {
                continue;
            }
            let format = format_for(cell);
            let result = match &cell.value {
                ReportValue::Text(text) => {
                    sheet.write_string_with_format(excel_row, excel_column, text, format)
                }
                ReportValue::Integer(value) => {
                    sheet.write_number_with_format(excel_row, excel_column, *value as f64, format)
                }
                ReportValue::Decimal(text) => {
                    let value = text.parse::<f64>().map_err(|_| {
                        ReportError::Workbook(WorkbookError::Write(format!(
                            "invalid decimal cell value: {text}"
                        )))
                    })?;
                    if !value.is_finite() {
                        return Err(ReportError::Workbook(WorkbookError::Write(
                            "decimal cell value must be finite".to_string(),
                        )));
                    }
                    sheet.write_number_with_format(excel_row, excel_column, value, format)
                }
                ReportValue::Date(date) => {
                    let date = rust_xlsxwriter::ExcelDateTime::from_ymd(
                        date.year() as u16,
                        date.month() as u8,
                        date.day() as u8,
                    )
                    .map_err(|error| {
                        ReportError::Workbook(WorkbookError::Write(error.to_string()))
                    })?;
                    sheet.write_datetime_with_format(excel_row, excel_column, &date, format)
                }
                ReportValue::DateTime(value) => {
                    let date = rust_xlsxwriter::ExcelDateTime::from_ymd(
                        value.year() as u16,
                        value.month() as u8,
                        value.day() as u8,
                    )
                    .and_then(|date| {
                        date.and_hms(
                            value.hour() as u16,
                            value.minute() as u8,
                            value.second() as u8,
                        )
                    })
                    .map_err(|error| {
                        ReportError::Workbook(WorkbookError::Write(error.to_string()))
                    })?;
                    sheet.write_datetime_with_format(excel_row, excel_column, &date, format)
                }
            };
            result.map_err(xlsx_error)?;
        }
    }
    sheet
        .set_freeze_panes(header_row + 1, 0)
        .map_err(xlsx_error)?;
    for (column, widest) in widths.iter().enumerate() {
        sheet
            .set_column_width(column as u16, (*widest + 2).clamp(10, 50) as f64)
            .map_err(xlsx_error)?;
    }
    let mut output = Vec::new();
    workbook.save_to_writer(&mut output).map_err(xlsx_error)?;
    Ok(output)
}

/// Display length of a cell exactly as `ReportCell::text` renders it, without
/// allocating the string: the XLSX column widths only need the character count.
fn cell_text_len(cell: &ReportCell) -> usize {
    if cell.style == ReportCellStyle::Missing {
        return "—".chars().count();
    }
    match &cell.value {
        ReportValue::Text(text) | ReportValue::Decimal(text) => text.chars().count(),
        ReportValue::Integer(value) => {
            let digits = if *value == 0 {
                1
            } else {
                value.unsigned_abs().ilog10() as usize + 1
            };
            digits + usize::from(*value < 0)
        }
        ReportValue::Date(_) => "dd-mm-yyyy".len(),
        ReportValue::DateTime(_) => "dd-mm-yyyy hh:mm".len(),
    }
}

fn xlsx_error(error: rust_xlsxwriter::XlsxError) -> ReportError {
    ReportError::Workbook(WorkbookError::Write(error.to_string()))
}
