use std::io::Cursor;

use docx_rs::{
    AlignmentType, Docx, Header, LineSpacing, LineSpacingType, PageMargin, PageOrientationType,
    Paragraph, Run, RunFonts, Shading, Table, TableAlignmentType, TableBorder, TableBorderPosition,
    TableBorders, TableCell, TableLayoutType, TableRow, VAlignType, WidthType, XMLDocx,
};

use super::{
    FAILURE_RED, FONT_FAMILY, HEADER_FILL, HEADING_INK, ReportCellStyle, ReportData, ReportError,
};

const DOCX_MARGIN_TWIPS: i32 = 600;

fn docx_fonts() -> RunFonts {
    RunFonts::new()
        .ascii(FONT_FAMILY)
        .hi_ansi(FONT_FAMILY)
        .east_asia(FONT_FAMILY)
        .cs(FONT_FAMILY)
}

fn docx_run(text: &str, size: usize, bold: bool, color: &str) -> Run {
    let mut properties = docx_rs::RunProperty::new()
        .size(size)
        .fonts(docx_fonts())
        .color(color);
    if bold {
        properties = properties.bold();
    }
    let mut run = Run::new();
    run.run_property = properties;
    run.add_text(text)
}

fn docx_paragraph(text: &str, size: usize, bold: bool, color: &str, centered: bool) -> Paragraph {
    let spacing = LineSpacing::new()
        .before(0)
        .after(40)
        .line(240)
        .line_rule(LineSpacingType::Auto);
    let mut paragraph = Paragraph::new()
        .line_spacing(spacing)
        .keep_lines(true)
        .add_run(docx_run(text, size, bold, color));
    if centered {
        paragraph = paragraph.align(AlignmentType::Center);
    }
    paragraph
}

fn docx_column_widths(report: &ReportData) -> Vec<usize> {
    let margin = if report.is_production() {
        720
    } else {
        DOCX_MARGIN_TWIPS
    };
    let printable_width = 16838usize - 2 * margin as usize;
    let weights: Vec<f32> = report
        .columns
        .iter()
        .map(|column| {
            if column.relative_width > 0.0 {
                column.relative_width
            } else {
                1.0
            }
        })
        .collect();
    let sum: f32 = weights.iter().sum();
    let mut widths: Vec<usize> = weights
        .iter()
        .map(|weight| (printable_width as f32 * weight / sum).floor().max(1.0) as usize)
        .collect();
    let allocated: usize = widths.iter().sum();
    if allocated < printable_width {
        widths[0] += printable_width - allocated;
    }
    widths
}

fn docx_table(report: &ReportData) -> Table {
    let widths = docx_column_widths(report);
    let borders = TableBorders::new()
        .set(
            TableBorder::new(TableBorderPosition::Top)
                .color("C4C9E0")
                .size(4),
        )
        .set(
            TableBorder::new(TableBorderPosition::Left)
                .color("C4C9E0")
                .size(4),
        )
        .set(
            TableBorder::new(TableBorderPosition::Bottom)
                .color("C4C9E0")
                .size(4),
        )
        .set(
            TableBorder::new(TableBorderPosition::Right)
                .color("C4C9E0")
                .size(4),
        )
        .set(
            TableBorder::new(TableBorderPosition::InsideH)
                .color("E3E6F2")
                .size(2),
        )
        .set(
            TableBorder::new(TableBorderPosition::InsideV)
                .color("E3E6F2")
                .size(2),
        );
    let mut header_cells = Vec::new();
    for (column, definition) in report.columns.iter().enumerate() {
        header_cells.push(
            TableCell::new()
                .width(widths[column], WidthType::Dxa)
                .vertical_align(VAlignType::Center)
                .shading(Shading::new().fill(HEADER_FILL))
                .add_paragraph(docx_paragraph(
                    &definition.heading,
                    14,
                    true,
                    HEADING_INK,
                    definition.center,
                )),
        );
    }
    let mut table = Table::new(vec![TableRow::new(header_cells)])
        .set_grid(widths.clone())
        .align(TableAlignmentType::Center)
        .layout(TableLayoutType::Fixed)
        .width(widths.iter().sum(), WidthType::Dxa)
        .set_borders(borders);
    for row in &report.rows {
        let mut cells = Vec::new();
        for (column, cell) in row.iter().enumerate() {
            cells.push(
                TableCell::new()
                    .width(widths[column], WidthType::Dxa)
                    .vertical_align(VAlignType::Center)
                    .add_paragraph(docx_paragraph(
                        cell.text().as_ref(),
                        14,
                        false,
                        if cell.style == ReportCellStyle::Failure {
                            FAILURE_RED
                        } else {
                            "20242E"
                        },
                        report.columns[column].center,
                    )),
            );
        }
        table = table.add_row(TableRow::new(cells).cant_split());
    }
    table
}

pub(super) fn write_structured_docx(report: &ReportData) -> Result<Vec<u8>, ReportError> {
    let margin = if report.is_production() {
        720
    } else {
        DOCX_MARGIN_TWIPS
    };
    let mut document = Docx::new()
        .page_size(16838, 11906)
        .page_orient(PageOrientationType::Landscape)
        .page_margin(PageMargin {
            top: margin,
            right: margin,
            bottom: margin,
            left: margin,
            header: 450,
            footer: 450,
            gutter: 0,
        })
        .default_size(14)
        .default_fonts(docx_fonts())
        .header(Header::new());
    for (index, line) in report.header_lines().iter().enumerate() {
        document = document.add_paragraph(docx_paragraph(
            line,
            if index == 0 { 28 } else { 18 },
            index == 0,
            HEADING_INK,
            index == 0,
        ));
    }
    document = document.add_table(docx_table(report));
    let mut built: XMLDocx = document.build();
    built.document = add_repeating_header_row(&built.document)?;
    let mut output = Vec::new();
    built
        .pack(Cursor::new(&mut output))
        .map_err(|error| ReportError::Docx(error.to_string()))?;
    Ok(output)
}

/// docx-rs 0.4 has no TableHeader builder. Inject the standard w:tblHeader
/// property into the first row so Word and LibreOffice repeat it on every page.
fn add_repeating_header_row(document_xml: &[u8]) -> Result<Vec<u8>, ReportError> {
    let xml =
        std::str::from_utf8(document_xml).map_err(|error| ReportError::Docx(error.to_string()))?;
    let table_start = xml
        .find("<w:tbl>")
        .ok_or_else(|| ReportError::Docx("document has no report table".to_string()))?;
    let row_start = xml[table_start..]
        .find("<w:tr>")
        .map(|offset| table_start + offset)
        .or_else(|| {
            xml[table_start..]
                .find("<w:tr ")
                .map(|offset| table_start + offset)
        })
        .ok_or_else(|| ReportError::Docx("table has no header row".to_string()))?;
    let property_end = if let Some(close) = xml[row_start..].find("</w:trPr>") {
        row_start + close
    } else if let Some(empty) = xml[row_start..].find("<w:trPr/>") {
        row_start + empty + "<w:trPr/>".len()
    } else if let Some(empty) = xml[row_start..].find("<w:trPr />") {
        row_start + empty + "<w:trPr />".len()
    } else {
        xml[row_start..]
            .find('>')
            .map(|offset| row_start + offset + 1)
            .ok_or_else(|| ReportError::Docx("table header row tag is malformed".to_string()))?
    };
    let mut output = Vec::with_capacity(document_xml.len() + 32);
    output.extend_from_slice(&document_xml[..property_end]);
    output.extend_from_slice(b"<w:tblHeader/>");
    output.extend_from_slice(&document_xml[property_end..]);
    Ok(output)
}
