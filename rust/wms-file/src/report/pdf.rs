use printpdf::{
    FontId, Line, LinePoint, Mm, Op, PdfDocument, PdfPage, PdfSaveOptions, PdfWarnMsg, Point, Pt,
    Rect, Rgb, color::Color as PdfColor, font::ParsedFont, graphics::PaintMode, shape_line,
};

use super::layout::{
    A4_LANDSCAPE_HEIGHT_MM, A4_LANDSCAPE_WIDTH_MM, PDF_CELL_PADDING_PT, PDF_FOOTER_HEIGHT_MM,
    PDF_HEADER_HEIGHT_MM, fit_lines, layout_pdf_table, pdf_margin_pt, wrap_text,
};
use super::{
    FAILURE_RED, FONT_BYTES, GRID_LINE, HEADER_FILL, HEADING_INK, ReportCell, ReportCellStyle,
    ReportData, ReportError, qc_period,
};

fn pdf_color(hex: &str) -> PdfColor {
    let red = u8::from_str_radix(&hex[0..2], 16).unwrap_or(0) as f32 / 255.0;
    let green = u8::from_str_radix(&hex[2..4], 16).unwrap_or(0) as f32 / 255.0;
    let blue = u8::from_str_radix(&hex[4..6], 16).unwrap_or(0) as f32 / 255.0;
    PdfColor::Rgb(Rgb::new(red, green, blue, None))
}

fn pdf_text_color(style: ReportCellStyle) -> PdfColor {
    match style {
        ReportCellStyle::Failure => pdf_color(FAILURE_RED),
        ReportCellStyle::Header | ReportCellStyle::Missing => pdf_color("20242E"),
        ReportCellStyle::Normal => pdf_color("20242E"),
    }
}

pub(super) fn write_structured_pdf(report: &ReportData) -> Result<Vec<u8>, ReportError> {
    let mut font_warnings = Vec::new();
    let font = ParsedFont::from_bytes(FONT_BYTES, 0, &mut font_warnings)
        .ok_or_else(|| ReportError::Font(std::mem::take(&mut font_warnings)))?;
    let shaper = printpdf::LineShaper::new(&font);
    let layout = layout_pdf_table(report, &shaper)?;
    let mut pdf = PdfDocument::new(&report.title);
    pdf.metadata.info.author = "WMS".to_string();
    pdf.metadata.info.creator = "WMS Rust report codec".to_string();
    pdf.metadata.info.subject = report.project_code.clone();
    let font_id = pdf.add_font(&font);
    let page_width = Pt::from(Mm(A4_LANDSCAPE_WIDTH_MM));
    let page_height = Pt::from(Mm(A4_LANDSCAPE_HEIGHT_MM));
    let margin = pdf_margin_pt(report);
    let header_height = Pt::from(Mm(PDF_HEADER_HEIGHT_MM)).0;
    let footer_height = Pt::from(Mm(PDF_FOOTER_HEIGHT_MM)).0;
    let available_width = page_width.0 - 2.0 * margin;
    let mut column_edges = vec![margin];
    for width in &layout.column_widths {
        column_edges.push(column_edges.last().unwrap_or(&margin) + width);
    }
    let table_top = page_height.0 - margin - header_height;
    let header_size = layout.body_size.clamp(4.5, 6.5);
    let header_leading = header_size * 1.25;
    let fonts = PdfFonts {
        id: &font_id,
        font: &font,
        shaper: &shaper,
    };
    for (index, plan) in layout.pages.iter().enumerate() {
        let mut ops = Vec::new();
        draw_pdf_header(
            &mut ops,
            report,
            fonts,
            PdfHeaderBox {
                left: margin,
                right: page_width.0 - margin,
                top: page_height.0 - margin,
                height: header_height,
                width: available_width,
            },
        )?;
        draw_pdf_table_header(
            &mut ops,
            report,
            fonts,
            PdfTableHeaderBox {
                edges: &column_edges,
                top: table_top,
                height: layout.header_height,
                size: layout.body_size.clamp(4.5, 6.5),
                leading: header_leading,
            },
        );
        let mut row_top = table_top - layout.header_height;
        if plan.start_row == plan.end_row {
            draw_pdf_row(
                &mut ops,
                &[],
                &[],
                fonts,
                PdfRowBox {
                    edges: &column_edges,
                    top: row_top,
                    height: layout.body_size * 2.0 + 3.0,
                    size: layout.body_size,
                },
            );
        } else {
            for source_index in plan.start_row..plan.end_row {
                draw_pdf_row(
                    &mut ops,
                    &report.rows[source_index],
                    &layout.wrapped[source_index],
                    fonts,
                    PdfRowBox {
                        edges: &column_edges,
                        top: row_top,
                        height: layout.row_heights[source_index],
                        size: layout.body_size,
                    },
                );
                row_top -= layout.row_heights[source_index];
            }
        }
        draw_pdf_footer_ops(
            &mut ops,
            fonts,
            index + 1,
            layout.pages.len(),
            margin + available_width / 2.0,
            margin + footer_height,
        );
        pdf.pages.push(PdfPage::new(
            Mm(A4_LANDSCAPE_WIDTH_MM),
            Mm(A4_LANDSCAPE_HEIGHT_MM),
            ops,
        ));
    }
    let mut warnings = Vec::<PdfWarnMsg>::new();
    let options = PdfSaveOptions {
        optimize: true,
        subset_fonts: true,
        secure: true,
        image_optimization: None,
    };
    let bytes = pdf.save(&options, &mut warnings);
    let serious = warnings
        .iter()
        .filter(|warning| warning.severity != printpdf::PdfParseErrorSeverity::Info)
        .collect::<Vec<_>>();
    if !serious.is_empty() {
        return Err(ReportError::Pdf(format!("{serious:?}")));
    }
    Ok(bytes)
}

/// The font handles every PDF helper needs. Grouping them keeps the drawing
/// functions at readable arities; the fields are references, so the struct is
/// cheap to copy into each call.
#[derive(Clone, Copy)]
struct PdfFonts<'a> {
    id: &'a FontId,
    font: &'a ParsedFont,
    shaper: &'a printpdf::LineShaper,
}

/// One text run's style. `size` and `color` travel together with the centering
/// decision because every append call needs all three.
struct PdfTextSpec {
    size: Pt,
    color: PdfColor,
    centered: bool,
}

#[derive(Clone, Copy)]
struct PdfHeaderBox {
    left: f32,
    right: f32,
    top: f32,
    height: f32,
    width: f32,
}

#[derive(Clone, Copy)]
struct PdfTableHeaderBox<'a> {
    edges: &'a [f32],
    top: f32,
    height: f32,
    size: f32,
    leading: f32,
}

#[derive(Clone, Copy)]
struct PdfRowBox<'a> {
    edges: &'a [f32],
    top: f32,
    height: f32,
    size: f32,
}

fn draw_pdf_header(
    ops: &mut Vec<Op>,
    report: &ReportData,
    fonts: PdfFonts<'_>,
    geometry: PdfHeaderBox,
) -> Result<(), ReportError> {
    let shaper = fonts.shaper;
    let PdfHeaderBox {
        left,
        right,
        top,
        height,
        width,
    } = geometry;
    let header_parts = if report.is_qc() {
        // QC PDF prints five lines: title, project, generated + rule, the four
        // quality counters with the period, and one combined note line. The
        // XLSX counter spelling ("Lỗi") and register counters ("Số lượt",
        // "Mối QC hoàn tất") must not leak into this printout.
        let counter = |label: &str| {
            report
                .counters
                .iter()
                .find(|counter| counter.label == label)
                .map(|counter| counter.value)
                .unwrap_or(0)
        };
        let rule = report
            .filters
            .iter()
            .find(|filter| filter.label == "Rule")
            .map(|filter| filter.value.as_str())
            .unwrap_or_default();
        let note = [
            report.notes.period_basis.as_deref(),
            report.notes.qualification_rule.as_deref(),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" ");
        vec![
            report.title.clone(),
            format!("Dự án: {} ({})", report.project_name, report.project_code),
            format!(
                "Ngày xuất: {} UTC · Rule: {rule}",
                report.generated_at_utc.format("%d-%m-%Y %H:%M")
            ),
            format!(
                "Kỳ: {} · Accept: {} · Chưa đạt: {} · Pending: {} · Số lỗi: {}",
                qc_period(report),
                counter("Accept"),
                counter("Chưa đạt"),
                counter("Pending"),
                counter("Số lỗi")
            ),
            note,
        ]
    } else {
        report.header_lines()
    };
    let mut wrapped = Vec::new();
    for (index, line) in header_parts.iter().enumerate() {
        let prefix = format!("{line} ");
        let shaped = shaper
            .shape(&prefix, Pt(if index == 0 { 14.0 } else { 7.0 }))
            .map(|line| line.width.0)
            .unwrap_or(0.0);
        let chunks = if shaped > width {
            (shaped / width).ceil().max(1.0) as usize
        } else {
            1
        };
        let max_chars = (line.chars().count() / chunks).max(24);
        for part in wrap_text(line, max_chars) {
            wrapped.push((part, index));
        }
    }
    let title_count = wrapped.iter().filter(|(_, index)| *index == 0).count();
    let total_height = wrapped.len() as f32 * 10.0;
    if total_height > height {
        return Err(ReportError::Layout);
    }
    let start_y = top - 14.0;
    let mut y = start_y;
    for (line, index) in wrapped {
        let size = if index == 0 { 14.0 } else { 7.0 };
        let color = if index == 0 {
            pdf_color(HEADING_INK)
        } else {
            pdf_color("20242E")
        };
        let centered = index == 0 && title_count == 1;
        append_pdf_text(
            ops,
            fonts,
            &line,
            if centered { left + width / 2.0 } else { left },
            y,
            PdfTextSpec {
                size: Pt(size),
                color,
                centered,
            },
        );
        y -= 10.0;
    }
    ops.push(Op::SetOutlineColor {
        col: pdf_color(GRID_LINE),
    });
    ops.push(Op::SetOutlineThickness { pt: Pt(0.5) });
    ops.push(Op::DrawLine {
        line: Line {
            points: vec![
                LinePoint {
                    p: Point {
                        x: Pt(left),
                        y: Pt(top - height),
                    },
                    bezier: false,
                },
                LinePoint {
                    p: Point {
                        x: Pt(right),
                        y: Pt(top - height),
                    },
                    bezier: false,
                },
            ],
            is_closed: false,
        },
    });
    Ok(())
}

fn draw_pdf_table_header(
    ops: &mut Vec<Op>,
    report: &ReportData,
    fonts: PdfFonts<'_>,
    geometry: PdfTableHeaderBox<'_>,
) {
    let shaper = fonts.shaper;
    let PdfTableHeaderBox {
        edges,
        top,
        height,
        size,
        leading,
    } = geometry;
    ops.push(Op::SetFillColor {
        col: pdf_color(HEADER_FILL),
    });
    for column in 0..report.columns.len() {
        let rect = Rect::from_xywh(
            Pt(edges[column]),
            Pt(top - height),
            Pt(edges[column + 1] - edges[column]),
            Pt(height),
        );
        ops.push(Op::DrawRectangle {
            rectangle: Rect {
                mode: Some(PaintMode::Fill),
                ..rect
            },
        });
        let lines = fit_lines(
            &wrap_text(&report.columns[column].heading, 18),
            Pt(edges[column + 1] - edges[column] - 2.0 * PDF_CELL_PADDING_PT),
            shaper,
            Pt(size),
        );
        let baseline = top - PDF_CELL_PADDING_PT - size;
        for (line_index, line) in lines.iter().enumerate() {
            append_pdf_text(
                ops,
                fonts,
                line.as_str(),
                edges[column] + PDF_CELL_PADDING_PT,
                baseline - line_index as f32 * leading,
                PdfTextSpec {
                    size: Pt(size),
                    color: pdf_color(HEADING_INK),
                    centered: false,
                },
            );
        }
    }
    draw_pdf_horizontal(ops, edges[0], *edges.last().unwrap_or(&edges[0]), top, 0.6);
    draw_pdf_horizontal(
        ops,
        edges[0],
        *edges.last().unwrap_or(&edges[0]),
        top - height,
        0.6,
    );
}

fn draw_pdf_row(
    ops: &mut Vec<Op>,
    row: &[ReportCell],
    wrapped: &[Vec<String>],
    fonts: PdfFonts<'_>,
    geometry: PdfRowBox<'_>,
) {
    let PdfRowBox {
        edges,
        top,
        height,
        size,
    } = geometry;
    if row.is_empty() {
        append_pdf_text(
            ops,
            fonts,
            "Không có dữ liệu",
            edges[0] + PDF_CELL_PADDING_PT,
            top - PDF_CELL_PADDING_PT - size,
            PdfTextSpec {
                size: Pt(size),
                color: pdf_color("20242E"),
                centered: false,
            },
        );
    }
    for (column, cell) in row.iter().enumerate().take(edges.len().saturating_sub(1)) {
        let lines = wrapped.get(column).map(Vec::as_slice).unwrap_or(&[]);
        let baseline = top - PDF_CELL_PADDING_PT - size;
        for (line_index, line) in lines.iter().enumerate() {
            append_pdf_text(
                ops,
                fonts,
                line.as_str(),
                edges[column] + PDF_CELL_PADDING_PT,
                baseline - line_index as f32 * size * 1.25,
                PdfTextSpec {
                    size: Pt(size),
                    color: pdf_text_color(cell.style),
                    centered: false,
                },
            );
        }
    }
    draw_pdf_horizontal(
        ops,
        edges[0],
        *edges.last().unwrap_or(&edges[0]),
        top - height,
        0.3,
    );
}

fn draw_pdf_horizontal(ops: &mut Vec<Op>, left: f32, right: f32, y: f32, thickness: f32) {
    ops.push(Op::SetOutlineColor {
        col: pdf_color(GRID_LINE),
    });
    ops.push(Op::SetOutlineThickness { pt: Pt(thickness) });
    ops.push(Op::DrawLine {
        line: Line {
            points: vec![
                LinePoint {
                    p: Point {
                        x: Pt(left),
                        y: Pt(y),
                    },
                    bezier: false,
                },
                LinePoint {
                    p: Point {
                        x: Pt(right),
                        y: Pt(y),
                    },
                    bezier: false,
                },
            ],
            is_closed: false,
        },
    });
}

fn append_pdf_text(
    ops: &mut Vec<Op>,
    fonts: PdfFonts<'_>,
    text: &str,
    x: f32,
    y: f32,
    spec: PdfTextSpec,
) {
    let PdfFonts {
        id: font_id,
        font,
        shaper: _shaper,
    } = fonts;
    let PdfTextSpec {
        size,
        color,
        centered,
    } = spec;
    let shaped = match shape_line(font, text, size) {
        Ok(line) => line,
        Err(_) => return,
    };
    let draw_x = if centered {
        x - shaped.width.0 / 2.0
    } else {
        x
    };
    ops.push(Op::StartTextSection);
    ops.push(Op::SetTextMatrix {
        matrix: printpdf::TextMatrix::Translate(Pt(draw_x), Pt(y)),
    });
    ops.push(Op::SetFillColor { col: color });
    ops.extend(printpdf::show_placed_glyphs(
        &[(font_id.clone(), font.as_azul())],
        size,
        &shaped.glyphs,
        Some(text),
    ));
    ops.push(Op::EndTextSection);
}

fn draw_pdf_footer_ops(
    ops: &mut Vec<Op>,
    fonts: PdfFonts<'_>,
    page: usize,
    total: usize,
    x: f32,
    y: f32,
) {
    let text = format!("Trang {page} / {total}");
    append_pdf_text(
        ops,
        fonts,
        &text,
        x,
        y,
        PdfTextSpec {
            size: Pt(7.0),
            color: pdf_color("555555"),
            centered: true,
        },
    );
}
