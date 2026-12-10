use printpdf::{Mm, Pt};

use super::{ReportData, ReportError};

pub(super) const A4_LANDSCAPE_WIDTH_MM: f32 = 297.0;
pub(super) const A4_LANDSCAPE_HEIGHT_MM: f32 = 210.0;
// Fixed page margins keep printed QC and production layouts stable across pages.
const PDF_QC_MARGIN_PT: f32 = 30.0;
const PDF_PRODUCTION_MARGIN_PT: f32 = 36.0;
pub(super) const PDF_HEADER_HEIGHT_MM: f32 = 31.0;
pub(super) const PDF_FOOTER_HEIGHT_MM: f32 = 10.0;
pub(super) const PDF_CELL_PADDING_PT: f32 = 1.5;
const PDF_MIN_BODY_SIZE_PT: f32 = 4.0;
const PDF_QC_BODY_SIZE_PT: f32 = 7.0;
const PDF_PRODUCTION_BODY_SIZE_PT: f32 = 8.5;
const PDF_MAX_BODY_SIZE_PT: f32 = 8.5;

pub(super) fn pdf_margin_pt(report: &ReportData) -> f32 {
    if report.is_production() {
        PDF_PRODUCTION_MARGIN_PT
    } else {
        PDF_QC_MARGIN_PT
    }
}

pub(super) fn wrap_text(text: &str, max_chars: usize) -> Vec<String> {
    let mut lines = Vec::new();
    for paragraph in text.split(['\n', '\r']) {
        let mut current = String::new();
        let mut count = 0;
        for ch in paragraph.chars() {
            if count >= max_chars {
                lines.push(std::mem::take(&mut current));
                count = 0;
            }
            current.push(ch);
            count += 1;
        }
        if !current.is_empty() || paragraph.is_empty() {
            lines.push(current);
        }
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

pub(super) fn fit_lines(
    lines: &[String],
    width: Pt,
    shaper: &printpdf::LineShaper,
    size: Pt,
) -> Vec<String> {
    wrap_to_width(lines, width.0, |candidate| {
        shaper
            .shape(candidate, size)
            .map(|line| line.width.0)
            .unwrap_or(f32::INFINITY)
    })
}

/// Greedy word wrap bounded by `width`, measuring candidates with `measure`.
///
/// The original implementation re-shaped the growing candidate for every word,
/// so a line of n words cost O(n²) shaping. Here a fitting line costs one
/// measurement, and an overflowing one binary-searches the break point: O(log n)
/// measurements per output line over a monotone width function. Kept generic so
/// the equality with the sequential original can be tested without a font.
pub(super) fn wrap_to_width(
    lines: &[String],
    width: f32,
    measure: impl Fn(&str) -> f32,
) -> Vec<String> {
    let mut fitted = Vec::new();
    for line in lines {
        let words: Vec<&str> = line.split_whitespace().collect();
        if words.is_empty() {
            fitted.push(String::new());
            continue;
        }
        // One measurement answers the common case: the whole line fits.
        let joined = words.join(" ");
        if measure(&joined) <= width {
            fitted.push(joined);
            continue;
        }
        let mut start = 0;
        while start < words.len() {
            // The first word is taken even when it alone overflows, exactly
            // like the sequential version. The predicate is monotone, so the
            // largest fitting prefix is the same answer it found.
            let mut low = start + 1;
            let mut high = words.len();
            let mut best = low;
            while low <= high {
                let middle = low + (high - low) / 2;
                let candidate = words[start..middle].join(" ");
                if measure(&candidate) <= width {
                    best = middle;
                    low = middle + 1;
                } else if middle > start + 1 {
                    high = middle - 1;
                } else {
                    break;
                }
            }
            fitted.push(words[start..best].join(" "));
            start = best;
        }
    }
    fitted
}

pub(super) struct PdfTableLayout {
    pub(super) column_widths: Vec<f32>,
    pub(super) body_size: f32,
    pub(super) wrapped: Vec<Vec<Vec<String>>>,
    pub(super) row_heights: Vec<f32>,
    pub(super) header_height: f32,
    pub(super) pages: Vec<PdfPagePlan>,
}

pub(super) struct PdfPagePlan {
    pub(super) start_row: usize,
    pub(super) end_row: usize,
}

pub(super) fn layout_pdf_table(
    report: &ReportData,
    shaper: &printpdf::LineShaper,
) -> Result<PdfTableLayout, ReportError> {
    let page_width = Pt::from(Mm(A4_LANDSCAPE_WIDTH_MM));
    let page_height = Pt::from(Mm(A4_LANDSCAPE_HEIGHT_MM));
    let margin = pdf_margin_pt(report);
    let header_height = Pt::from(Mm(PDF_HEADER_HEIGHT_MM)).0;
    let footer_height = Pt::from(Mm(PDF_FOOTER_HEIGHT_MM)).0;
    let available_width = page_width.0 - 2.0 * margin;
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
    let total_weight: f32 = weights.iter().sum();
    let column_widths: Vec<f32> = weights
        .iter()
        .map(|weight| available_width * weight / total_weight)
        .collect();
    let preferred_size = if report.is_production() {
        PDF_PRODUCTION_BODY_SIZE_PT
    } else {
        PDF_QC_BODY_SIZE_PT
    };
    let body_size = (available_width / report.columns.len() as f32 / 5.2)
        .min(preferred_size)
        .clamp(PDF_MIN_BODY_SIZE_PT, PDF_MAX_BODY_SIZE_PT);
    let font_size = Pt(body_size);
    let leading = body_size * 1.25;
    let header_size = body_size.clamp(4.5, 6.5);
    let header_wrapped = report
        .columns
        .iter()
        .enumerate()
        .map(|(index, column)| {
            let usable = column_widths[index] - 2.0 * PDF_CELL_PADDING_PT;
            fit_lines(
                &wrap_text(&column.heading, 18),
                Pt(usable),
                shaper,
                Pt(header_size),
            )
        })
        .collect::<Vec<_>>();
    let header_lines = header_wrapped.iter().map(Vec::len).max().unwrap_or(1);
    let table_header_height = header_lines as f32 * leading + 2.0 * PDF_CELL_PADDING_PT;
    let mut wrapped_rows = Vec::with_capacity(report.rows.len());
    let mut row_heights = Vec::with_capacity(report.rows.len());
    for row in &report.rows {
        let wrapped = row
            .iter()
            .enumerate()
            .map(|(index, cell)| {
                let usable = column_widths[index] - 2.0 * PDF_CELL_PADDING_PT;
                fit_lines(&wrap_text(&cell.text(), 48), Pt(usable), shaper, font_size)
            })
            .collect::<Vec<_>>();
        let height = wrapped.iter().map(Vec::len).max().unwrap_or(1).max(1) as f32 * leading
            + 2.0 * PDF_CELL_PADDING_PT;
        wrapped_rows.push(wrapped);
        row_heights.push(height);
    }
    let available_height = page_height.0 - 2.0 * margin - header_height - footer_height;
    if table_header_height > available_height {
        return Err(ReportError::Layout);
    }
    let mut plans = Vec::new();
    let mut start_row = 0usize;
    while start_row < report.rows.len() {
        let mut used_height = table_header_height;
        let mut end_row = start_row;
        while end_row < report.rows.len() && used_height + row_heights[end_row] <= available_height
        {
            used_height += row_heights[end_row];
            end_row += 1;
        }
        if end_row == start_row {
            if table_header_height + row_heights[start_row] > available_height {
                return Err(ReportError::Layout);
            }
            end_row += 1;
        }
        plans.push(PdfPagePlan { start_row, end_row });
        start_row = end_row;
    }
    if plans.is_empty() {
        plans.push(PdfPagePlan {
            start_row: 0,
            end_row: 0,
        });
    }
    Ok(PdfTableLayout {
        column_widths,
        body_size,
        wrapped: wrapped_rows,
        row_heights,
        header_height: table_header_height,
        pages: plans,
    })
}
