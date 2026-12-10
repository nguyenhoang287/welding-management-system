//! Vietnamese QC and joint-production reports in XLSX, PDF and DOCX.
//!
//! The HTTP layer keeps its original [`render_report`] grid adapter. New callers
//! can render [`ReportData`], a format-neutral table with per-cell emphasis, so
//! the server maps business rows without learning PDF or Open XML details.

use std::borrow::Cow;
use std::io;

use chrono::{DateTime, NaiveDate, Utc};
use thiserror::Error;
use wms_core::imports::Grid;

use crate::WorkbookError;
use crate::excel::write_grid;

mod docx;
mod layout;
mod pdf;
#[cfg(test)]
mod tests;
mod xlsx;

const FONT_BYTES: &[u8] = include_bytes!("assets/fonts/WMS-Sans-Regular.ttf");
const FONT_FAMILY: &str = "WMS Sans";
const FAILURE_RED: &str = "B3261E";
const HEADING_INK: &str = "1F2A56";
const HEADER_FILL: &str = "EEF0FA";
const GRID_LINE: &str = "DDDDDD";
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

    pub(super) fn header_lines(&self) -> Vec<String> {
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
            // QC DOCX writes five header paragraphs and omits ad-hoc register
            // filters. Keep that shape here instead of duplicating per adapter.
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

/// QC report period label shared by XLSX/PDF/DOCX writers. Register-only filters
/// (drawing/joint/method/result) are not part of the QC report header.
pub(super) fn qc_period(report: &ReportData) -> String {
    report
        .filters
        .iter()
        .find(|filter| filter.label == "Kỳ")
        .map(|filter| filter.value.clone())
        .unwrap_or_else(|| "Đầu kỳ — Hiện tại".to_string())
}

pub(super) fn sheet_name(report: &ReportData) -> Cow<'_, str> {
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

fn grid_to_report(grid: &Grid) -> Result<ReportData, ReportError> {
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
    Ok(report)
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
        DocumentFormat::Pdf => pdf::write_structured_pdf(&grid_to_report(grid)?)?,
        DocumentFormat::Docx => docx::write_structured_docx(&grid_to_report(grid)?)?,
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
        DocumentFormat::Xlsx => xlsx::write_structured_xlsx(report)?,
        DocumentFormat::Pdf => pdf::write_structured_pdf(report)?,
        DocumentFormat::Docx => docx::write_structured_docx(report)?,
    };
    Ok(RenderedReport {
        content,
        content_type: format.content_type(),
        file_name: format!("{base_name}.{}", format.extension()),
    })
}
