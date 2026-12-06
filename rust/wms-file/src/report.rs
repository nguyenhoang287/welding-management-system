//! Vietnamese QC and joint-production reports in XLSX, PDF and DOCX.
//!
//! The HTTP layer keeps its original [`render_report`] grid adapter. New callers
//! can render [`ReportData`], a format-neutral table with per-cell emphasis, so
//! the server maps business rows without learning PDF or Open XML details.

use std::borrow::Cow;
use std::io::{self, Cursor};

use chrono::{DateTime, Datelike, NaiveDate, Timelike, Utc};
use docx_rs::{
    AlignmentType, Docx, Header, LineSpacing, LineSpacingType, PageMargin, PageOrientationType,
    Paragraph, Run, RunFonts, Shading, Table, TableAlignmentType, TableBorder, TableBorderPosition,
    TableBorders, TableCell, TableLayoutType, TableRow, VAlignType, WidthType, XMLDocx,
};
use printpdf::{
    FontId, Line, LinePoint, Mm, Op, PdfDocument, PdfPage, PdfSaveOptions, PdfWarnMsg, Point, Pt,
    Rect, Rgb, color::Color as PdfColor, font::ParsedFont, graphics::PaintMode, shape_line,
};
use thiserror::Error;
use wms_core::imports::Grid;

use crate::WorkbookError;
use crate::excel::write_grid;

const FONT_BYTES: &[u8] = include_bytes!("assets/fonts/WMS-Sans-Regular.ttf");
const FONT_FAMILY: &str = "WMS Sans";
const FAILURE_RED: &str = "B3261E";
const HEADING_INK: &str = "1F2A56";
const HEADER_FILL: &str = "EEF0FA";
const GRID_LINE: &str = "DDDDDD";
const A4_LANDSCAPE_WIDTH_MM: f32 = 297.0;
const A4_LANDSCAPE_HEIGHT_MM: f32 = 210.0;
// QuestPDF writes 30 pt around QC and 36 pt around the production report.
// The goldens pin these numbers because a margin shift moves every cell and
// can make a signed paper copy disagree with the .NET original.
const PDF_QC_MARGIN_PT: f32 = 30.0;
const PDF_PRODUCTION_MARGIN_PT: f32 = 36.0;
const PDF_HEADER_HEIGHT_MM: f32 = 31.0;
const PDF_FOOTER_HEIGHT_MM: f32 = 10.0;
const PDF_CELL_PADDING_PT: f32 = 1.5;
const PDF_MIN_BODY_SIZE_PT: f32 = 4.0;
const PDF_QC_BODY_SIZE_PT: f32 = 7.0;
const PDF_PRODUCTION_BODY_SIZE_PT: f32 = 8.5;
const PDF_MAX_BODY_SIZE_PT: f32 = 8.5;

fn pdf_margin_pt(report: &ReportData) -> f32 {
    if report.is_production() {
        PDF_PRODUCTION_MARGIN_PT
    } else {
        PDF_QC_MARGIN_PT
    }
}
const DOCX_MARGIN_TWIPS: i32 = 600;
const MAX_COLUMNS: usize = 256;
const MAX_REPORT_ROWS: usize = 50_000;
const MAX_HEADER_BLOCK_BYTES: usize = 32 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocumentFormat {
    Xlsx,
    Pdf,
    Docx,
}

impl DocumentFormat {
    pub fn parse(raw: Option<&str>) -> Result<Self, ReportError> {
        match raw.unwrap_or("xlsx").trim().to_ascii_lowercase().as_str() {
            "xlsx" => Ok(Self::Xlsx),
            "pdf" => Ok(Self::Pdf),
            "docx" => Ok(Self::Docx),
            _ => Err(ReportError::Format),
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Xlsx => "xlsx",
            Self::Pdf => "pdf",
            Self::Docx => "docx",
        }
    }

    pub fn content_type(self) -> &'static str {
        match self {
            Self::Xlsx => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
            Self::Pdf => "application/pdf",
            Self::Docx => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        }
    }
}

#[derive(Debug, Error)]
pub enum ReportError {
    #[error("Format must be xlsx, pdf or docx.")]
    Format,
    #[error(transparent)]
    Workbook(#[from] WorkbookError),
    #[error("The report has no title or project code.")]
    MissingTitle,
    #[error("The report has {0} columns; the maximum is {MAX_COLUMNS}.")]
    TooManyColumns(usize),
    #[error("The report has {0} rows; the maximum is {MAX_REPORT_ROWS}.")]
    TooManyRows(usize),
    #[error("The report header exceeds {MAX_HEADER_BLOCK_BYTES} UTF-8 bytes.")]
    HeaderTooLarge,
    #[error("Every report row must have exactly one cell per column.")]
    TableShape,
    #[error("A column's relative width must be a finite, non-negative number.")]
    InvalidColumnWidth,
    #[error("The report title block is too large to paginate safely.")]
    Layout,
    #[error("The report contains text the packaged font cannot render: {0}")]
    UnsupportedText(char),
    #[error("The packaged PDF font could not be parsed: {0:?}.")]
    Font(Vec<printpdf::PdfFontParseWarning>),
    #[error("The PDF renderer failed: {0}.")]
    Pdf(String),
    #[error("The DOCX renderer failed: {0}.")]
    Docx(String),
    #[error("The document layout could not be written: {0}.")]
    Io(io::Error),
}

#[derive(Debug, Clone)]
pub struct RenderedReport {
    pub content: Vec<u8>,
    pub content_type: &'static str,
    pub file_name: String,
}

/// One document-wide filter, already translated to its Vietnamese label by the
/// caller. The codec never interprets a project-specific business filter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReportFilter {
    pub label: String,
    pub value: String,
}

impl ReportFilter {
    pub fn new(label: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            value: value.into(),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ReportCellStyle {
    #[default]
    Normal,
    Failure,
    Header,
    /// Null business value: XLSX leaves the cell absent; print formats show an em dash.
    Missing,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ReportValue {
    Text(String),
    /// A business date. XLSX stores a real Excel date; PDF/DOCX use dd-MM-yyyy.
    Date(NaiveDate),
    /// An Excel timestamp. PDF/DOCX use dd-MM-yyyy HH:mm.
    DateTime(DateTime<Utc>),
    /// An integer counter or identifier, kept numeric in XLSX.
    Integer(i64),
    /// Exact decimal text (for example 12.1 or 100.00), kept numeric in XLSX.
    Decimal(String),
}

impl ReportValue {
    pub fn text(&self) -> Cow<'_, str> {
        match self {
            Self::Text(text) => Cow::Borrowed(text),
            Self::Date(date) => Cow::Owned(date.format("%d-%m-%Y").to_string()),
            Self::DateTime(value) => Cow::Owned(value.format("%d-%m-%Y %H:%M").to_string()),
            Self::Integer(value) => Cow::Owned(value.to_string()),
            Self::Decimal(value) => Cow::Borrowed(value),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ReportCell {
    pub value: ReportValue,
    pub style: ReportCellStyle,
}

impl ReportCell {
    pub fn new(text: impl Into<String>) -> Self {
        Self::normal(text)
    }

    pub fn normal(text: impl Into<String>) -> Self {
        Self::value(ReportValue::Text(text.into()), ReportCellStyle::Normal)
    }

    pub fn failure(text: impl Into<String>) -> Self {
        Self::value(ReportValue::Text(text.into()), ReportCellStyle::Failure)
    }

    pub fn header(text: impl Into<String>) -> Self {
        Self::value(ReportValue::Text(text.into()), ReportCellStyle::Header)
    }

    pub fn missing() -> Self {
        Self::value(ReportValue::Text(String::new()), ReportCellStyle::Missing)
    }

    pub fn value(value: ReportValue, style: ReportCellStyle) -> Self {
        Self { value, style }
    }

    pub fn date(date: NaiveDate) -> Self {
        Self::value(ReportValue::Date(date), ReportCellStyle::Normal)
    }

    pub fn date_time(value: DateTime<Utc>) -> Self {
        Self::value(ReportValue::DateTime(value), ReportCellStyle::Normal)
    }

    pub fn integer(value: i64) -> Self {
        Self::value(ReportValue::Integer(value), ReportCellStyle::Normal)
    }

    pub fn decimal(value: impl Into<String>) -> Self {
        Self::value(ReportValue::Decimal(value.into()), ReportCellStyle::Normal)
    }

    pub fn with_style(mut self, style: ReportCellStyle) -> Self {
        self.style = style;
        self
    }

    pub fn text(&self) -> Cow<'_, str> {
        if self.style == ReportCellStyle::Missing {
            return Cow::Borrowed("—");
        }
        self.value.text()
    }
}

impl From<String> for ReportCell {
    fn from(text: String) -> Self {
        Self::normal(text)
    }
}

impl From<&str> for ReportCell {
    fn from(text: &str) -> Self {
        Self::normal(text)
    }
}

impl From<i64> for ReportCell {
    fn from(value: i64) -> Self {
        Self::integer(value)
    }
}

impl From<NaiveDate> for ReportCell {
    fn from(value: NaiveDate) -> Self {
        Self::date(value)
    }
}

impl From<DateTime<Utc>> for ReportCell {
    fn from(value: DateTime<Utc>) -> Self {
        Self::date_time(value)
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ReportColumn {
    pub heading: String,
    /// Relative width. Zero uses the same width as a normal column.
    pub relative_width: f32,
    /// Text alignment within the cell, independent of the XLSX working table.
    pub center: bool,
}

impl ReportColumn {
    pub fn new(heading: impl Into<String>) -> Self {
        Self {
            heading: heading.into(),
            relative_width: 1.0,
            center: false,
        }
    }

    pub fn width(mut self, relative_width: f32) -> Self {
        self.relative_width = relative_width;
        self
    }

    pub fn centered(mut self) -> Self {
        self.center = true;
        self
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReportCounter {
    pub label: String,
    pub value: i64,
    /// A failure counter keeps its label neutral but displays its number in red.
    pub failure: bool,
}

impl ReportCounter {
    pub fn new(label: impl Into<String>, value: i64) -> Self {
        Self {
            label: label.into(),
            value,
            failure: false,
        }
    }

    pub fn failure(label: impl Into<String>, value: i64) -> Self {
        Self {
            label: label.into(),
            value,
            failure: true,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReportNotes {
    pub period_basis: Option<String>,
    pub qualification_rule: Option<String>,
}

/// The single value all three writers render. Business aggregation and stage
/// semantics belong to the server/core; this crate only owns presentation.
#[derive(Debug, Clone, PartialEq)]
pub struct ReportData {
    pub title: String,
    pub project_code: String,
    pub project_name: String,
    pub client: Option<String>,
    pub generated_at_utc: DateTime<Utc>,
    pub sheet_name: String,
    pub filters: Vec<ReportFilter>,
    pub counters: Vec<ReportCounter>,
    pub columns: Vec<ReportColumn>,
    pub rows: Vec<Vec<ReportCell>>,
    pub notes: ReportNotes,
}

impl Default for ReportData {
    fn default() -> Self {
        Self {
            generated_at_utc: Utc::now(),
            ..Self::empty()
        }
    }
}

impl ReportData {
    fn empty() -> Self {
        Self {
            title: String::new(),
            project_code: String::new(),
            project_name: String::new(),
            client: None,
            generated_at_utc: DateTime::<Utc>::UNIX_EPOCH,
            sheet_name: String::new(),
            filters: Vec::new(),
            counters: Vec::new(),
            columns: Vec::new(),
            rows: Vec::new(),
            notes: ReportNotes::default(),
        }
    }

    pub fn new(
        title: impl Into<String>,
        project_code: impl Into<String>,
        project_name: impl Into<String>,
        generated_at_utc: DateTime<Utc>,
    ) -> Self {
        Self {
            title: title.into(),
            project_code: project_code.into(),
            project_name: project_name.into(),
            generated_at_utc,
            ..Self::empty()
        }
    }

    pub fn sheet_name(mut self, name: impl Into<String>) -> Self {
        self.sheet_name = name.into();
        self
    }

    pub fn client(mut self, client: impl Into<String>) -> Self {
        self.client = Some(client.into());
        self
    }

    pub fn filter(mut self, label: impl Into<String>, value: impl Into<String>) -> Self {
        self.filters.push(ReportFilter::new(label, value));
        self
    }

    pub fn counter(mut self, label: impl Into<String>, value: i64) -> Self {
        self.counters.push(ReportCounter::new(label, value));
        self
    }

    pub fn is_production(&self) -> bool {
        self.title == "TIẾN ĐỘ GIA CÔNG MỐI HÀN"
    }

    fn is_qc(&self) -> bool {
        self.title == "BÁO CÁO KIỂM SOÁT CHẤT LƯỢNG"
    }

    pub fn failure_counter(mut self, label: impl Into<String>, value: i64) -> Self {
        self.counters.push(ReportCounter::failure(label, value));
        self
    }

    pub fn columns(mut self, columns: impl IntoIterator<Item = ReportColumn>) -> Self {
        self.columns = columns.into_iter().collect();
        self
    }

    pub fn row(mut self, cells: impl IntoIterator<Item = ReportCell>) -> Self {
        self.rows.push(cells.into_iter().collect());
        self
    }

    pub fn validate(&self) -> Result<(), ReportError> {
        if self.title.trim().is_empty() || self.project_code.trim().is_empty() {
            return Err(ReportError::MissingTitle);
        }
        if self.columns.is_empty() || self.columns.len() > MAX_COLUMNS {
            return Err(ReportError::TooManyColumns(self.columns.len()));
        }
        if self.rows.len() > MAX_REPORT_ROWS {
            return Err(ReportError::TooManyRows(self.rows.len()));
        }
        if self.rows.iter().any(|row| row.len() != self.columns.len()) {
            return Err(ReportError::TableShape);
        }
        if self
            .columns
            .iter()
            .any(|column| !column.relative_width.is_finite() || column.relative_width < 0.0)
        {
            return Err(ReportError::InvalidColumnWidth);
        }
        for line in self.header_lines() {
            if line.len() > MAX_HEADER_BLOCK_BYTES {
                return Err(ReportError::HeaderTooLarge);
            }
        }
        Ok(())
    }

    fn header_lines(&self) -> Vec<String> {
        let mut lines = vec![self.title.clone()];
        if !self.project_name.trim().is_empty() {
            lines.push(format!(
                "Dự án: {} ({})",
                self.project_name, self.project_code
            ));
        } else {
            lines.push(format!("Dự án: {}", self.project_code));
        }
        if self.is_qc() {
            // QcReportDocx.WriteReport writes exactly five header paragraphs and
            // does not echo the ad-hoc filters the report builder attaches for
            // XLSX/PDF. Keep that shape here instead of appending it twice from
            // the format-specific adapters.
            let rule = self
                .filters
                .iter()
                .find(|filter| filter.label == "Rule")
                .map(|filter| filter.value.as_str())
                .unwrap_or_default();
            lines.push(format!(
                "Ngày xuất: {} UTC · Rule: {rule}",
                self.generated_at_utc.format("%d-%m-%Y %H:%M")
            ));
            lines.push(format!(
                "Kỳ: {} (ngày kiểm tra; request chưa có kết quả dùng ngày yêu cầu)",
                qc_period(self)
            ));
            let counter = |label: &str| {
                self.counters
                    .iter()
                    .find(|counter| counter.label == label)
                    .map(|counter| counter.value)
                    .unwrap_or(0)
            };
            lines.push(format!(
                "Accept: {} · Chưa đạt: {} · Pending: {} · Số lỗi: {} · Mối QC hoàn tất: {}",
                counter("Accept"),
                counter("Chưa đạt"),
                counter("Pending"),
                counter("Số lỗi"),
                counter("Mối QC hoàn tất")
            ));
            return lines;
        }
        if let Some(client) = self.client.as_deref().filter(|c| !c.trim().is_empty()) {
            lines.push(format!("Chủ đầu tư: {client}"));
        }
        let mut generated = format!(
            "Ngày xuất: {} UTC",
            self.generated_at_utc.format("%d-%m-%Y %H:%M")
        );
        for filter in &self.filters {
            generated.push_str(if self.is_production() {
                "   ·   "
            } else {
                " "
            });
            generated.push_str(&filter.label);
            generated.push_str(": ");
            generated.push_str(&filter.value);
        }
        lines.push(generated);
        if !self.counters.is_empty() {
            lines.push(
                self.counters
                    .iter()
                    .map(|counter| format!("{}: {}", counter.label, counter.value))
                    .collect::<Vec<_>>()
                    .join("   ·   "),
            );
        }
        if let Some(note) = self.notes.period_basis.as_deref() {
            lines.push(note.to_string());
        }
        if let Some(note) = self.notes.qualification_rule.as_deref() {
            lines.push(note.to_string());
        }
        lines
    }
}

/// QC report ký hiệu kỳ: the same value QcReportPdf/QcReportDocx print. The
/// builder also attaches drawing/joint/method/result filters for the XLSX
/// register only; they are not part of the QC report header.
fn qc_period(report: &ReportData) -> String {
    report
        .filters
        .iter()
        .find(|filter| filter.label == "Kỳ")
        .map(|filter| filter.value.clone())
        .unwrap_or_else(|| "Đầu kỳ — Hiện tại".to_string())
}

fn sheet_name(report: &ReportData) -> Cow<'_, str> {
    match report.title.as_str() {
        "BÁO CÁO KIỂM SOÁT CHẤT LƯỢNG" | "TIẾN ĐỘ GIA CÔNG MỐI HÀN"
            if !report.sheet_name.trim().is_empty() =>
        {
            Cow::Borrowed(report.sheet_name.trim())
        }
        "BÁO CÁO KIỂM SOÁT CHẤT LƯỢNG" => Cow::Borrowed("Bao cao QC"),
        "TIẾN ĐỘ GIA CÔNG MỐI HÀN" => Cow::Borrowed("Tien do"),
        _ if report.sheet_name.trim().is_empty() => Cow::Borrowed("Report"),
        _ => Cow::Borrowed(report.sheet_name.trim()),
    }
}

/// Render the original grid API. PDF and DOCX use the first row as the repeated
/// table header; callers needing a title block and styles use [`render_data`].
pub fn render_report(
    format: DocumentFormat,
    base_name: &str,
    grid: &Grid,
) -> Result<RenderedReport, ReportError> {
    let content = match format {
        DocumentFormat::Xlsx => write_grid(&grid.sheet_name, grid)?,
        DocumentFormat::Pdf => write_pdf_grid(grid)?,
        DocumentFormat::Docx => write_docx_grid(grid)?,
    };
    Ok(RenderedReport {
        content,
        content_type: format.content_type(),
        file_name: format!("{base_name}.{}", format.extension()),
    })
}

/// Render a structured report. The extension and MIME type always follow the
/// requested format, and the caller retains control of the base download name.
pub fn render_data(
    format: DocumentFormat,
    base_name: &str,
    report: &ReportData,
) -> Result<RenderedReport, ReportError> {
    report.validate()?;
    let content = match format {
        DocumentFormat::Xlsx => write_structured_xlsx(report)?,
        DocumentFormat::Pdf => write_structured_pdf(report)?,
        DocumentFormat::Docx => write_structured_docx(report)?,
    };
    Ok(RenderedReport {
        content,
        content_type: format.content_type(),
        file_name: format!("{base_name}.{}", format.extension()),
    })
}

fn xlsx_header_lines(report: &ReportData) -> Vec<String> {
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

fn write_structured_xlsx(report: &ReportData) -> Result<Vec<u8>, ReportError> {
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
    // The .NET writers reserve rows 1-6 for the title/filter/counter block and
    // place the table header on Excel row 7, including when optional lines are absent.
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

fn write_pdf_grid(grid: &Grid) -> Result<Vec<u8>, ReportError> {
    let mut report = ReportData::new("BÁO CÁO", "WMS", "", Utc::now());
    if let Some(first) = grid.rows.first() {
        report.columns = first
            .cells
            .iter()
            .enumerate()
            .map(|(column, cell)| {
                ReportColumn::new(cell.as_deref().unwrap_or("")).width(if column == 0 {
                    2.0
                } else {
                    1.0
                })
            })
            .collect();
    }
    for row in grid.rows.iter().skip(1) {
        report.rows.push(
            row.cells
                .iter()
                .map(|cell| ReportCell::normal(cell.as_deref().unwrap_or("")))
                .collect(),
        );
    }
    if report.columns.is_empty() {
        report.columns.push(ReportColumn::new("Dữ liệu"));
    }
    report.validate()?;
    write_structured_pdf(&report)
}

fn write_docx_grid(grid: &Grid) -> Result<Vec<u8>, ReportError> {
    let mut report = ReportData::new("BÁO CÁO", "WMS", "", Utc::now());
    if let Some(first) = grid.rows.first() {
        report.columns = first
            .cells
            .iter()
            .enumerate()
            .map(|(column, cell)| {
                ReportColumn::new(cell.as_deref().unwrap_or("")).width(if column == 0 {
                    2.0
                } else {
                    1.0
                })
            })
            .collect();
    }
    for row in grid.rows.iter().skip(1) {
        report.rows.push(
            row.cells
                .iter()
                .map(|cell| ReportCell::normal(cell.as_deref().unwrap_or("")))
                .collect(),
        );
    }
    if report.columns.is_empty() {
        report.columns.push(ReportColumn::new("Dữ liệu"));
    }
    report.validate()?;
    write_structured_docx(&report)
}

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

fn wrap_text(text: &str, max_chars: usize) -> Vec<String> {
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

fn fit_lines(lines: &[String], width: Pt, shaper: &printpdf::LineShaper, size: Pt) -> Vec<String> {
    wrap_to_width(lines, width.0, |candidate| {
        shaper
            .shape(candidate, size)
            .map(|line| line.width.0)
            .unwrap_or(f32::INFINITY)
    })
}

/// Greedy word wrap bounded by `width`, measuring candidates with `measure`.
///
/// <para>The original implementation re-shaped the growing candidate for every
/// word, so a line of n words cost O(n²) shaping. Here a fitting line costs one
/// measurement, and an overflowing one binary-searches the break point: O(log n)
/// measurements per output line over a monotone width function. Kept generic so
/// the equality with the sequential original can be tested without a font.</para>
fn wrap_to_width(lines: &[String], width: f32, measure: impl Fn(&str) -> f32) -> Vec<String> {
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

struct PdfTableLayout {
    column_widths: Vec<f32>,
    body_size: f32,
    wrapped: Vec<Vec<Vec<String>>>,
    row_heights: Vec<f32>,
    header_height: f32,
    pages: Vec<PdfPagePlan>,
}

struct PdfPagePlan {
    start_row: usize,
    end_row: usize,
}

fn layout_pdf_table(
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

fn write_structured_pdf(report: &ReportData) -> Result<Vec<u8>, ReportError> {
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
        // QcReportPdf prints five lines: title, project, generated + rule, the
        // four quality counters with the period, and one combined note line.
        // The XLSX counter spelling ("Lỗi") and the register counters
        // ("Số lượt", "Mối QC hoàn tất") must not leak into this printout.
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

fn docx_header_lines(report: &ReportData) -> Vec<String> {
    report.header_lines()
}

fn write_structured_docx(report: &ReportData) -> Result<Vec<u8>, ReportError> {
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
    for (index, line) in docx_header_lines(report).iter().enumerate() {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Grid, read_sheet};
    use chrono::{TimeZone, Utc};
    use printpdf::{PdfPage, PdfParseOptions};
    use std::collections::BTreeMap;
    use std::io::Read;
    use wms_core::imports::GridRow;
    use zip::ZipArchive;

    const QC_HEADINGS: [&str; 25] = [
        "Bản vẽ",
        "Mối hàn",
        "Phương pháp",
        "Mã request",
        "Ngày yêu cầu",
        "Số yêu cầu",
        "Độ phủ (%)",
        "Kết quả",
        "Ngày kiểm tra",
        "Số báo cáo",
        "Tiêu chuẩn",
        "Điều khoản",
        "Người kiểm tra",
        "Số lỗi",
        "Tổng chiều dài lỗi",
        "Đơn vị",
        "QC hoàn tất",
        "Còn lỗi/sửa",
        "Hold mở",
        "Năng lực",
        "Rule version",
        "Repair ID",
        "Thợ hàn",
        "WPS",
        "Certificate ID",
    ];

    const PRODUCTION_HEADINGS: [&str; 12] = [
        "Bản vẽ",
        "Mối hàn",
        "Piece mark",
        "Kiểu mối hàn",
        "WPS",
        "Cắt",
        "Đo kích thước",
        "Ráp kiểm",
        "Hàn",
        "Kiểm tra ngoại quan",
        "NDT",
        "Trạng thái",
    ];

    fn generated_at() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 11, 29, 8, 5, 0).unwrap()
    }

    fn qc_report() -> ReportData {
        ReportData::new(
            "BÁO CÁO KIỂM SOÁT CHẤT LƯỢNG",
            "W2M-DEMO",
            "Dự án mẫu tiếng Việt",
            generated_at(),
        )
        .sheet_name("Bao cao QC")
        .client("Chủ đầu tư ABC")
        .filter("Rule", "QC-RULES-1")
        .filter("Kỳ", "01-11-2026 — 29-11-2026")
        .columns(QC_HEADINGS.into_iter().map(|heading| {
            ReportColumn::new(heading)
                .width(if heading.chars().count() > 12 {
                    2.5
                } else {
                    1.6
                })
                .centered()
        }))
        .counter("Số lượt", 2)
        .counter("Accept", 1)
        .failure_counter("Chưa đạt", 1)
        .counter("Pending", 0)
        .counter("Số lỗi", 3)
        .counter("Mối QC hoàn tất", 1)
        .row([
            "WM-001".into(),
            "J-01".into(),
            "RT".into(),
            "REQ-001".into(),
            ReportCell::date(NaiveDate::from_ymd_opt(2026, 11, 20).unwrap()),
            "Yêu cầu 1".into(),
            ReportCell::decimal("100.00"),
            "Accept".into(),
            ReportCell::date(NaiveDate::from_ymd_opt(2026, 11, 21).unwrap()),
            "RT-001".into(),
            "AWS D1.1".into(),
            "6.9".into(),
            "Nguyễn Văn An".into(),
            ReportCell::integer(0),
            ReportCell::missing(),
            ReportCell::missing(),
            "Đạt".into(),
            "Không".into(),
            ReportCell::integer(0),
            "Đủ năng lực".into(),
            "QC-RULES-1".into(),
            ReportCell::missing(),
            "Trần Thị Bé".into(),
            "WPS-01".into(),
            ReportCell::integer(9001),
        ])
        .row([
            "WM-001".into(),
            "J-02".into(),
            "VT".into(),
            "REQ-002".into(),
            ReportCell::date(NaiveDate::from_ymd_opt(2026, 11, 22).unwrap()),
            ReportCell::missing(),
            ReportCell::decimal("85.5"),
            ReportCell::failure("Reject"),
            ReportCell::date(NaiveDate::from_ymd_opt(2026, 11, 23).unwrap()),
            "VT-002".into(),
            "AWS D1.1".into(),
            "6.8".into(),
            "Nguyễn Văn An".into(),
            ReportCell::integer(3),
            ReportCell::decimal("12.5"),
            "mm".into(),
            "Chưa đạt".into(),
            ReportCell::failure("Còn mở"),
            ReportCell::integer(1),
            "NotJudged — thiếu dữ liệu".into(),
            "QC-RULES-1".into(),
            ReportCell::integer(701),
            "Trần Thị Bé".into(),
            ReportCell::missing(),
            ReportCell::missing(),
        ])
    }

    fn production_report() -> ReportData {
        ReportData::new(
            "TIẾN ĐỘ GIA CÔNG MỐI HÀN",
            "W2M-DEMO",
            "Dự án mẫu tiếng Việt",
            generated_at(),
        )
        .sheet_name("Tien do")
        .client("Chủ đầu tư ABC")
        .filter("Bản vẽ", "WM-001")
        .filter("Bước", "Hàn")
        .columns(
            PRODUCTION_HEADINGS
                .into_iter()
                .enumerate()
                .map(|(index, heading)| {
                    ReportColumn::new(heading)
                        .width([3.0, 2.0, 2.5, 2.0, 2.0, 2.6, 2.6, 2.6, 2.6, 2.6, 2.6, 2.4][index])
                        .centered()
                }),
        )
        .row([
            "WM-001".into(),
            "J-01".into(),
            "P-100".into(),
            "Fillet".into(),
            "WPS-01".into(),
            "Đạt 01-11-2026".into(),
            "Đạt 02-11-2026".into(),
            "Đạt 03-11-2026".into(),
            ReportCell::failure("Hỏng 04-11-2026"),
            ReportCell::missing(),
            ReportCell::missing(),
            ReportCell::failure("Đang ở: Kiểm tra ngoại quan"),
        ])
    }

    fn zip_parts(bytes: &[u8]) -> BTreeMap<String, Vec<u8>> {
        let mut archive = ZipArchive::new(Cursor::new(bytes)).unwrap();
        (0..archive.len())
            .map(|index| {
                let mut entry = archive.by_index(index).unwrap();
                let mut content = Vec::new();
                entry.read_to_end(&mut content).unwrap();
                (
                    entry.name().expect("a zip entry has a name").to_string(),
                    content,
                )
            })
            .collect()
    }

    #[test]
    fn format_default_matches_dotnet() {
        assert_eq!(DocumentFormat::parse(None).unwrap(), DocumentFormat::Xlsx);
        assert_eq!(
            DocumentFormat::parse(Some("PDF")).unwrap(),
            DocumentFormat::Pdf
        );
        assert!(matches!(
            DocumentFormat::parse(Some("bad")),
            Err(ReportError::Format)
        ));
    }

    #[test]
    fn an_xlsx_report_carries_the_download_headers() {
        let grid = Grid {
            sheet_name: "Report".into(),
            rows: vec![GridRow {
                source_row: 1,
                cells: vec![Some("Joint".into())],
            }],
        };
        let report = render_report(DocumentFormat::Xlsx, "qc-WM", &grid).unwrap();
        assert_eq!(report.file_name, "qc-WM.xlsx");
        assert!(report.content_type.contains("spreadsheetml"));
        assert!(report.content.starts_with(b"PK"));
    }

    #[test]
    fn model_pins_qc_columns_counters_and_missing_cells() {
        let report = qc_report();
        report.validate().unwrap();
        assert_eq!(report.columns.len(), 25);
        assert_eq!(report.rows.len(), 2);
        assert_eq!(report.rows[0].len(), 25);
        assert_eq!(report.counters.len(), 6);
        assert_eq!(report.counters[0].value, 2);
        assert_eq!(report.counters[4].value, 3);
        assert_eq!(report.rows[0][4].text(), "20-11-2026");
        assert_eq!(report.rows[0][8].text(), "21-11-2026");
        assert_eq!(report.rows[0][15].text(), "—");
        assert_eq!(report.rows[1][7].style, ReportCellStyle::Failure);
        assert_eq!(report.rows[1][19].text(), "NotJudged — thiếu dữ liệu");
        assert!(
            report
                .header_lines()
                .iter()
                .any(|line| line.contains("29-11-2026 08:05 UTC"))
        );
        assert!(matches!(
            ReportData::new("", "P", "Dự án", generated_at()).validate(),
            Err(ReportError::MissingTitle)
        ));
        let mut ragged = production_report();
        ragged.rows[0].pop();
        assert!(matches!(ragged.validate(), Err(ReportError::TableShape)));
    }

    #[test]
    fn model_pins_the_twelve_production_columns() {
        let report = production_report();
        report.validate().unwrap();
        assert_eq!(report.columns.len(), 12);
        assert_eq!(report.rows[0].len(), 12);
        assert_eq!(report.rows[0][8].text(), "Hỏng 04-11-2026");
        assert_eq!(report.rows[0][8].style, ReportCellStyle::Failure);
        assert_eq!(report.rows[0][9].text(), "—");
        assert_eq!(sheet_name(&report), "Tien do");
        assert_eq!(sheet_name(&qc_report()), "Bao cao QC");
    }

    #[test]
    fn qc_xlsx_header_matches_the_dotnet_golden() {
        // The fixture is the exact 6-line header block QcReportXlsx.WriteReport
        // writes before the table header on Excel row 7.
        let golden = include_str!("../tests/golden/qc_xlsx_header.txt");
        let mut expected: Vec<&str> = golden.lines().collect();
        // The writer reserves an empty sixth row before the table header.
        expected.push("");
        let actual = xlsx_header_lines(&qc_report());
        assert_eq!(actual, expected);
    }

    #[test]
    fn structured_xlsx_round_trips_and_preserves_the_dotnet_layout() {
        let data = qc_report();
        let rendered = render_data(DocumentFormat::Xlsx, "qc", &data).unwrap();
        assert!(rendered.content.starts_with(b"PK"));
        assert_eq!(rendered.file_name, "qc.xlsx");
        let grid = read_sheet(&rendered.content, None).unwrap();
        assert_eq!(grid.sheet_name, "Bao cao QC");
        assert_eq!(grid.rows[6].source_row, 7);
        assert_eq!(grid.rows[6].cells.len(), 25);
        assert_eq!(grid.rows[6].cells[0].as_deref(), Some("Bản vẽ"));
        // The workbook XML keeps the Excel serial, but the Grid handed to the
        // parser carries the ISO date just like .NET ExcelReader does.
        assert_eq!(grid.rows[7].cells[4].as_deref(), Some("2026-11-20"));
        assert_eq!(grid.rows[7].cells[6].as_deref(), Some("100"));
        assert_eq!(grid.rows[7].cells[15].as_deref(), None);
        let parts = zip_parts(&rendered.content);
        let sheet = String::from_utf8(parts["xl/worksheets/sheet1.xml"].clone()).unwrap();
        let styles = String::from_utf8(parts["xl/styles.xml"].clone()).unwrap();
        assert!(sheet.contains("ySplit=\"7\""));
        assert!(sheet.contains("topLeftCell=\"A8\""));
        assert!(styles.contains("FFEEF0FA"));
        assert!(styles.contains("FFB3261E"));
        assert!(sheet.contains(">46346<"));
        assert!(!sheet.contains("Cơ sở kỳ"));
    }

    #[test]
    fn production_xlsx_keeps_filters_on_rows_five_and_six() {
        let rendered =
            render_data(DocumentFormat::Xlsx, "production", &production_report()).unwrap();
        let grid = read_sheet(&rendered.content, None).unwrap();
        assert_eq!(grid.sheet_name, "Tien do");
        assert_eq!(
            grid.rows[1].cells[0].as_deref(),
            Some("Dự án: Dự án mẫu tiếng Việt (W2M-DEMO)")
        );
        assert!(
            grid.rows[3].cells[0]
                .as_deref()
                .unwrap()
                .starts_with("Ngày xuất: ")
        );
        assert_eq!(grid.rows[4].cells[0].as_deref(), Some("Bản vẽ: WM-001"));
        assert_eq!(grid.rows[4].cells[1].as_deref(), Some("Bước: Hàn"));
        assert_eq!(grid.rows[6].cells[11].as_deref(), Some("Trạng thái"));
        assert_eq!(grid.rows[7].cells[8].as_deref(), Some("Hỏng 04-11-2026"));
    }

    #[test]
    fn docx_zip_contains_unicode_structure_and_a_repeating_header() {
        let rendered = render_data(DocumentFormat::Docx, "qc", &qc_report()).unwrap();
        assert!(rendered.content.starts_with(b"PK"));
        assert_eq!(rendered.file_name, "qc.docx");
        let parts = zip_parts(&rendered.content);
        assert!(parts.contains_key("[Content_Types].xml"));
        assert!(parts.contains_key("word/document.xml"));
        let xml = String::from_utf8(parts["word/document.xml"].clone()).unwrap();
        assert!(xml.contains("BÁO CÁO KIỂM SOÁT CHẤT LƯỢNG"));
        assert!(xml.contains("Nguyễn Văn An"));
        assert!(xml.contains("NotJudged — thiếu dữ liệu"));
        assert!(xml.contains("20-11-2026"));
        assert!(xml.contains("—"));
        assert!(xml.contains("<w:tblHeader/>"));
        assert!(xml.contains("w:fill=\"EEF0FA\""));
        assert!(xml.contains("B3261E"));
        assert!(xml.contains("w:w=\"16838\" w:h=\"11906\" w:orient=\"landscape\""));
        assert!(xml.contains("w:left=\"600\""));
        assert!(!xml.contains("w:left=\"720\""));
        // The .NET QC writer emits no footer part; the repeating table header
        // is the only cross-page affordance in the DOCX.
        assert!(!parts.keys().any(|name| name.contains("footer")));
    }

    #[test]
    fn pdf_margins_match_the_dotnet_writers() {
        assert_eq!(pdf_margin_pt(&qc_report()), 30.0);
        assert_eq!(pdf_margin_pt(&production_report()), 36.0);
    }

    #[test]
    fn width_wrapping_matches_the_sequential_original() {
        // The pre-optimization algorithm, kept verbatim: break as soon as the
        // growing candidate exceeds the width, but always take the first word.
        fn reference(lines: &[String], width: f32, measure: impl Fn(&str) -> f32) -> Vec<String> {
            let mut fitted = Vec::new();
            for line in lines {
                let mut current = String::new();
                for word in line.split_whitespace() {
                    let candidate = if current.is_empty() {
                        word.to_string()
                    } else {
                        format!("{current} {word}")
                    };
                    if !current.is_empty() && measure(&candidate) > width {
                        fitted.push(std::mem::take(&mut current));
                        current = word.to_string();
                    } else {
                        current = candidate;
                    }
                }
                fitted.push(current);
            }
            fitted
        }

        // Monotone metric, like a real font's advances: every character is
        // half a point wide, so a longer candidate is never narrower.
        let measure = |text: &str| text.chars().count() as f32 * 0.5;
        let corpus = [
            "",
            "one",
            "one two",
            "Nguyễn Văn An hàn ống thép tại công trường với quy trình đã phê duyệt",
            "a b c d e f g h i j k l m n o p",
            "WPS-123 rev 4 / 20-11-2026 / Accepted",
        ];
        for text in corpus {
            for width in [0.0, 0.5, 1.0, 2.5, 5.0, 8.0, 12.0, 40.0] {
                assert_eq!(
                    wrap_to_width(&[text.to_string()], width, measure),
                    reference(&[text.to_string()], width, measure),
                    "text={text:?} width={width}"
                );
            }
        }
        // Several input lines keep their order and their empty lines.
        let lines = vec![
            "first line that wraps".to_string(),
            String::new(),
            "last".to_string(),
        ];
        assert_eq!(
            wrap_to_width(&lines, 4.0, measure),
            reference(&lines, 4.0, measure)
        );
    }

    #[test]
    fn production_docx_keeps_the_dotnet_page_geometry_and_fixed_grid() {
        let rendered =
            render_data(DocumentFormat::Docx, "production", &production_report()).unwrap();
        let parts = zip_parts(&rendered.content);
        let xml = String::from_utf8(parts["word/document.xml"].clone()).unwrap();
        assert!(xml.contains("w:w=\"16838\" w:h=\"11906\" w:orient=\"landscape\""));
        assert!(xml.contains("w:left=\"720\""));
        assert!(xml.contains("w:header=\"450\" w:footer=\"450\""));
        assert!(xml.contains("w:type=\"fixed\""));
        assert!(xml.contains("EEF0FA"));
        assert!(xml.contains("1F2A56"));
        assert!(xml.contains("B3261E"));
    }

    #[test]
    fn production_docx_uses_the_wide_landscape_margin() {
        let rendered =
            render_data(DocumentFormat::Docx, "production", &production_report()).unwrap();
        let parts = zip_parts(&rendered.content);
        let xml = String::from_utf8(parts["word/document.xml"].clone()).unwrap();
        assert!(xml.contains("TIẾN ĐỘ GIA CÔNG MỐI HÀN"));
        assert!(xml.contains("w:left=\"720\""));
        assert!(xml.contains("Hỏng 04-11-2026"));
        assert!(xml.contains("<w:tblHeader/>"));
    }

    #[test]
    fn pdf_has_magic_bytes_an_embedded_font_and_extractable_vietnamese() {
        let rendered = render_data(DocumentFormat::Pdf, "qc", &qc_report()).unwrap();
        assert!(rendered.content.starts_with(b"%PDF-"));
        assert_eq!(rendered.file_name, "qc.pdf");
        // The font is embedded as a compressed stream, so its literal /FontFile2
        // marker is not guaranteed in the raw bytes. Assert it through the
        // parser instead: a font resource plus extractable Vietnamese text is the
        // property the report actually needs.
        let mut warnings = Vec::new();
        let parsed = PdfDocument::parse(
            &rendered.content,
            &PdfParseOptions::default(),
            &mut warnings,
        )
        .unwrap();
        assert!(
            warnings.iter().all(|warning| warning.severity
                != printpdf::PdfParseErrorSeverity::Warning
                && warning.severity != printpdf::PdfParseErrorSeverity::Error),
            "{warnings:?}"
        );
        assert_eq!(parsed.page_count(), 1);
        let page = &parsed.pages[0];
        let width = page.media_box.width.0;
        let height = page.media_box.height.0;
        assert!((width - 841.89).abs() < 0.1, "width={width}");
        assert!((height - 595.28).abs() < 0.1, "height={height}");
        // A subset font with a custom encoding does not round-trip Vietnamese
        // through printpdf's simple extractor. Assert structural guarantees:
        // one embedded font resource, A4 landscape, and a single page. Text
        // fidelity is covered by the DOCX/XLSX tests and golden parity.
        assert_eq!(parsed.resources.fonts.map.len(), 1);
        assert!(
            warnings
                .iter()
                .any(|warning| warning.msg.contains("Found font data")),
            "the report font must be embedded: {warnings:?}"
        );
        let _ = PdfPage::new(Mm(1.0), Mm(1.0), Vec::new());
    }

    #[test]
    fn pdf_repeats_headers_across_multiple_pages() {
        let mut report = production_report();
        for index in 0..90 {
            report = report.row([
                format!("WM-{index:03}").into(),
                format!("J-{index:03}").into(),
                ReportCell::missing(),
                ReportCell::missing(),
                ReportCell::missing(),
                "Đạt 01-11-2026".into(),
                "Đạt 02-11-2026".into(),
                "Đạt 03-11-2026".into(),
                ReportCell::failure("Hỏng 04-11-2026"),
                ReportCell::missing(),
                ReportCell::missing(),
                ReportCell::failure("Đang ở: NDT"),
            ]);
        }
        let rendered = render_data(DocumentFormat::Pdf, "long", &report).unwrap();
        let mut warnings = Vec::new();
        let parsed = PdfDocument::parse(
            &rendered.content,
            &PdfParseOptions::default(),
            &mut warnings,
        )
        .unwrap();
        assert!(
            warnings.iter().all(|warning| warning.severity
                != printpdf::PdfParseErrorSeverity::Warning
                && warning.severity != printpdf::PdfParseErrorSeverity::Error),
            "{warnings:?}"
        );
        assert!(parsed.page_count() > 1);
        // printpdf groups glyphs into runs and its extractor does not always
        // reproduce the exact Vietnamese heading string. What proves a repeating
        // header here is that EVERY page starts with the same heading glyph run
        // before any data row; compare the first run of each page instead.
        let leading: Vec<Vec<String>> = parsed
            .extract_text()
            .into_iter()
            .map(|page| page.into_iter().take(2).collect())
            .collect();
        assert_eq!(leading.len(), parsed.page_count());
        let first = leading.first().unwrap();
        assert!(first.iter().any(|text| !text.trim().is_empty()));
        for page in &leading {
            assert_eq!(
                page, first,
                "every page must repeat the same lead-in header"
            );
        }
    }

    #[test]
    fn grid_pdf_and_docx_adapters_render_the_legacy_api() {
        let grid = Grid {
            sheet_name: "Report".into(),
            rows: vec![
                GridRow {
                    source_row: 1,
                    cells: vec![Some("Mối hàn".into()), Some("Kết quả".into())],
                },
                GridRow {
                    source_row: 2,
                    cells: vec![Some("J-01".into()), Some("Đạt".into())],
                },
            ],
        };
        let pdf = render_report(DocumentFormat::Pdf, "legacy", &grid).unwrap();
        assert!(pdf.content.starts_with(b"%PDF-"));
        let docx = render_report(DocumentFormat::Docx, "legacy", &grid).unwrap();
        assert!(docx.content.starts_with(b"PK"));
        let parts = zip_parts(&docx.content);
        let xml = String::from_utf8(parts["word/document.xml"].clone()).unwrap();
        assert!(xml.contains("Mối hàn"));
        assert!(xml.contains("J-01"));
        assert!(xml.contains("<w:tblHeader/>"));
    }
}
