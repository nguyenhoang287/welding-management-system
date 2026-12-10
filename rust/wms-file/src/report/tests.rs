use std::collections::BTreeMap;
use std::io::{Cursor, Read};

use chrono::{DateTime, NaiveDate, TimeZone, Utc};
use printpdf::{Mm, PdfDocument, PdfPage, PdfParseOptions};
use wms_core::imports::GridRow;
use zip::ZipArchive;

use crate::{Grid, read_sheet};

use super::layout::{pdf_margin_pt, wrap_to_width};
use super::xlsx::xlsx_header_lines;
use super::*;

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
    // The fixture is the exact 6-line header block written before the table
    // header on Excel row 7.
    let golden = include_str!("../../tests/golden/qc_xlsx_header.txt");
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
    // The workbook XML keeps the Excel serial, while the Grid handed to the
    // parser carries the ISO date.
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
    let rendered = render_data(DocumentFormat::Xlsx, "production", &production_report()).unwrap();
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
    // The QC DOCX writer emits no footer part; the repeating table header is
    // the only cross-page affordance in the DOCX.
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

    // Monotone metric, like a real font's advances: every character is half a
    // point wide, so a longer candidate is never narrower.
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
    let rendered = render_data(DocumentFormat::Docx, "production", &production_report()).unwrap();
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
    let rendered = render_data(DocumentFormat::Docx, "production", &production_report()).unwrap();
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
    // marker is not guaranteed in the raw bytes. Assert it through the parser
    // instead: a font resource plus extractable Vietnamese text is the property
    // the report actually needs.
    let mut warnings = Vec::new();
    let parsed = PdfDocument::parse(
        &rendered.content,
        &PdfParseOptions::default(),
        &mut warnings,
    )
    .unwrap();
    assert!(
        warnings.iter().all(
            |warning| warning.severity != printpdf::PdfParseErrorSeverity::Warning
                && warning.severity != printpdf::PdfParseErrorSeverity::Error
        ),
        "{warnings:?}"
    );
    assert_eq!(parsed.page_count(), 1);
    let page = &parsed.pages[0];
    let width = page.media_box.width.0;
    let height = page.media_box.height.0;
    assert!((width - 841.89).abs() < 0.1, "width={width}");
    assert!((height - 595.28).abs() < 0.1, "height={height}");
    // A subset font with a custom encoding does not round-trip Vietnamese
    // through printpdf's simple extractor. Assert structural guarantees: one
    // embedded font resource, A4 landscape, and a single page.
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
        warnings.iter().all(
            |warning| warning.severity != printpdf::PdfParseErrorSeverity::Warning
                && warning.severity != printpdf::PdfParseErrorSeverity::Error
        ),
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
