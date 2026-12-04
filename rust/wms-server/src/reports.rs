//! Shared assembly for the Vietnamese QC and Production documents.
//!
//! <para>Format details belong to `wms-file`; this module owns the reference
//! report's headings, filters, counters and row text. Live QC and an approved-job
//! snapshot therefore render through the same model rather than drifting into
//! separate spreadsheet shapes.</para>

use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use rust_decimal::prelude::FromPrimitive;
use std::collections::BTreeMap;
use wms_contract::qc::JobApprovalEvidenceDto;
use wms_core::quality::QualificationRangeRules;

use crate::error::{ApiError, ApiResult};
use crate::production_report::Report as ProductionReport;

pub const QC_HEADINGS: [&str; 25] = [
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

#[derive(Debug, Clone)]
pub struct QcRow {
    pub weld_map_drawing_no: String,
    pub joint_no: String,
    pub method: String,
    pub request_id: String,
    pub request_date: NaiveDate,
    pub request_no: Option<String>,
    pub coverage_percent: Option<Decimal>,
    pub result: String,
    pub inspection_date: Option<NaiveDate>,
    pub report_no: Option<String>,
    pub acceptance_standard: Option<String>,
    pub acceptance_clause: Option<String>,
    pub inspector: Option<String>,
    pub defect_count: i32,
    pub total_defect_length: Option<Decimal>,
    pub defect_unit: Option<String>,
    pub complete: bool,
    pub has_unresolved_reject_or_repair: bool,
    pub open_hold_count: i32,
    pub qualification_decision: String,
    pub rule_version: String,
    pub repair_id: Option<i64>,
    pub welder_id: Option<i64>,
    pub welder_name: Option<String>,
    pub wps_revision_id: Option<i64>,
    pub wps_no: Option<String>,
    pub certificate_id: Option<i64>,
}

impl QcRow {
    pub fn from_live(
        evidence: crate::qc::EvidenceRow,
        complete: bool,
        has_unresolved_reject_or_repair: bool,
        open_hold_count: i32,
        decision: String,
    ) -> Self {
        let rule_version = QualificationRangeRules::RULE_VERSION.to_string();
        Self {
            weld_map_drawing_no: evidence.weld_map_drawing_no,
            joint_no: evidence.joint_no,
            method: evidence.method,
            request_id: evidence.request_id,
            request_date: evidence.request_date,
            request_no: evidence.request_no,
            coverage_percent: evidence.coverage_percent,
            result: evidence.result,
            inspection_date: evidence.inspection_date,
            report_no: evidence.report_no,
            acceptance_standard: evidence.acceptance_standard,
            acceptance_clause: evidence.acceptance_clause,
            inspector: evidence.inspector,
            defect_count: evidence.defect_count,
            total_defect_length: evidence.total_defect_length,
            defect_unit: evidence.defect_unit,
            complete,
            has_unresolved_reject_or_repair,
            open_hold_count,
            qualification_decision: decision,
            rule_version,
            repair_id: evidence.repair_id,
            welder_id: evidence.welder_id,
            welder_name: evidence.welder_name,
            wps_revision_id: evidence.wps_revision_id,
            wps_no: evidence.wps_no,
            certificate_id: evidence.certificate_id,
        }
    }

    pub fn from_snapshot(
        drawing: String,
        joint: String,
        complete: bool,
        has_unresolved_reject_or_repair: bool,
        open_hold_count: i32,
        evidence: JobApprovalEvidenceDto,
    ) -> Self {
        let method = match evidence.method {
            wms_contract::qc::InspectionMethod::FitUp => "FitUp",
            wms_contract::qc::InspectionMethod::VT => "VT",
            wms_contract::qc::InspectionMethod::RT => "RT",
            wms_contract::qc::InspectionMethod::UT => "UT",
            wms_contract::qc::InspectionMethod::MT => "MT",
            wms_contract::qc::InspectionMethod::PT => "PT",
            wms_contract::qc::InspectionMethod::PMI => "PMI",
            wms_contract::qc::InspectionMethod::PWHT => "PWHT",
            wms_contract::qc::InspectionMethod::PAUT => "PAUT",
            wms_contract::qc::InspectionMethod::MTAG => "MTAG",
        };
        let result = match evidence.result {
            wms_contract::qc::InspectionResult::Pending => "Pending",
            wms_contract::qc::InspectionResult::Accept => "Accept",
            wms_contract::qc::InspectionResult::Reject => "Reject",
            wms_contract::qc::InspectionResult::Repair => "Repair",
            wms_contract::qc::InspectionResult::Rework => "Rework",
        };
        let coverage_percent = evidence.coverage_percent;
        let total_defect_length = evidence.total_defect_length.and_then(Decimal::from_f64);
        Self {
            weld_map_drawing_no: drawing,
            joint_no: joint,
            method: method.to_string(),
            request_id: evidence.request_id,
            request_date: evidence.request_date,
            request_no: evidence.request_no,
            coverage_percent,
            result: result.to_string(),
            inspection_date: evidence.inspection_date,
            report_no: evidence.report_no,
            acceptance_standard: evidence.acceptance_standard,
            acceptance_clause: evidence.acceptance_clause,
            inspector: evidence.inspector,
            defect_count: evidence.defect_count,
            total_defect_length,
            defect_unit: evidence.defect_unit,
            complete,
            has_unresolved_reject_or_repair,
            open_hold_count,
            qualification_decision: evidence.qualification_decision,
            rule_version: evidence.qualification_rule_version,
            repair_id: evidence.repair_id,
            welder_id: evidence.welder_id,
            welder_name: evidence.welder_name,
            wps_revision_id: evidence.wps_revision_id,
            wps_no: evidence.wps_no,
            certificate_id: evidence.certificate_id,
        }
    }

    pub fn cells(&self) -> [String; 25] {
        self.cell_values()
            .into_iter()
            .map(|cell| {
                if cell.style == wms_file::ReportCellStyle::Missing {
                    "—".to_string()
                } else {
                    cell.text().into_owned()
                }
            })
            .collect::<Vec<_>>()
            .try_into()
            .expect("the QC report has exactly 25 columns")
    }

    /// Keep dates and decimal measures numeric in XLSX while all three writers
    /// display the same Vietnamese text. Optional values stay blank in XLSX and
    /// become a dash in PDF/DOCX, matching the reference writers.
    fn cell_values(&self) -> [wms_file::ReportCell; 25] {
        let qualification = match self.qualification_decision.as_str() {
            "Eligible" => "Đủ năng lực",
            "NotEligible" => "Không đủ năng lực",
            _ => "NotJudged — thiếu dữ liệu",
        };
        [
            self.weld_map_drawing_no.clone().into(),
            self.joint_no.clone().into(),
            self.method.clone().into(),
            self.request_id.clone().into(),
            self.request_date.into(),
            optional_text(self.request_no.as_deref()),
            self.coverage_percent
                .map(|value| wms_file::ReportCell::decimal(trim_decimal(value, 2)))
                .unwrap_or_else(missing),
            self.result.clone().into(),
            optional_date(self.inspection_date),
            optional_text(self.report_no.as_deref()),
            optional_text(self.acceptance_standard.as_deref()),
            optional_text(self.acceptance_clause.as_deref()),
            optional_text(self.inspector.as_deref()),
            i64::from(self.defect_count).into(),
            self.total_defect_length
                .map(|value| wms_file::ReportCell::decimal(trim_decimal(value, 3)))
                .unwrap_or_else(missing),
            optional_text(self.defect_unit.as_deref()),
            if self.complete {
                "Đạt"
            } else {
                "Chưa đạt"
            }
            .into(),
            if self.has_unresolved_reject_or_repair {
                "Còn mở"
            } else {
                "Không"
            }
            .into(),
            i64::from(self.open_hold_count).into(),
            qualification.into(),
            self.rule_version.clone().into(),
            optional_id(self.repair_id),
            optional_text(self.welder_name.as_deref()),
            optional_text(self.wps_no.as_deref()),
            optional_id(self.certificate_id),
        ]
    }

    pub fn failed(&self) -> bool {
        matches!(self.result.as_str(), "Reject" | "Repair" | "Rework")
    }
}

fn trim_decimal(value: Decimal, scale: u32) -> String {
    let rounded = value.round_dp(scale).normalize();
    rounded.to_string()
}

fn missing() -> wms_file::ReportCell {
    wms_file::ReportCell::missing()
}

fn optional_text(value: Option<&str>) -> wms_file::ReportCell {
    value.map_or_else(missing, |text| text.into())
}

fn optional_date(value: Option<NaiveDate>) -> wms_file::ReportCell {
    value.map_or_else(missing, wms_file::ReportCell::date)
}

fn optional_id(value: Option<i64>) -> wms_file::ReportCell {
    value.map_or_else(missing, |value| value.into())
}

#[derive(Debug, Clone)]
pub struct QcReport {
    pub project_code: String,
    pub project_name: String,
    pub client: Option<String>,
    pub generated_at_utc: DateTime<Utc>,
    pub from_date: Option<NaiveDate>,
    pub to_date: Option<NaiveDate>,
    pub drawing_filter: Option<String>,
    pub joint_filter: Option<String>,
    pub method_filter: Option<String>,
    pub result_filter: Option<String>,
    pub rule_version: String,
    pub rows: Vec<QcRow>,
}

impl QcReport {
    pub fn accepted(&self) -> usize {
        self.rows
            .iter()
            .filter(|row| row.result == "Accept")
            .count()
    }

    pub fn rejected(&self) -> usize {
        self.rows
            .iter()
            .filter(|row| matches!(row.result.as_str(), "Reject" | "Repair" | "Rework"))
            .count()
    }

    pub fn pending(&self) -> usize {
        self.rows
            .iter()
            .filter(|row| row.result == "Pending")
            .count()
    }

    pub fn defects(&self) -> i32 {
        self.rows.iter().map(|row| row.defect_count).sum()
    }

    pub fn complete_joints(&self) -> usize {
        let mut joints: BTreeMap<(&str, &str), bool> = BTreeMap::new();
        for row in &self.rows {
            joints
                .entry((&row.weld_map_drawing_no, &row.joint_no))
                .and_modify(|current| *current &= row.complete)
                .or_insert(row.complete);
        }
        joints.values().filter(|complete| **complete).count()
    }

    pub fn not_judged(&self) -> usize {
        self.rows
            .iter()
            .filter(|row| row.qualification_decision == "NotJudged")
            .count()
    }

    pub fn period_start(&self) -> String {
        self.from_date
            .map(|date| date.format("%d-%m-%Y").to_string())
            .unwrap_or_else(|| "Đầu kỳ".into())
    }

    pub fn period_end(&self) -> String {
        self.to_date
            .map(|date| date.format("%d-%m-%Y").to_string())
            .unwrap_or_else(|| "Hiện tại".into())
    }

    pub fn file_stem(&self) -> String {
        format!(
            "WMS-QC-{}-{}",
            self.project_code,
            self.generated_at_utc.format("%Y%m%d-%H%M")
        )
    }
}

pub fn clean_filter(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

pub fn parse_format(format: Option<&str>) -> ApiResult<wms_file::DocumentFormat> {
    wms_file::DocumentFormat::parse(format).map_err(|error| match error {
        wms_file::ReportError::Format => {
            ApiError::invalid("format", "Format must be xlsx, pdf or docx.")
        }
        other => ApiError::new_internal(other.to_string()),
    })
}

pub fn render(
    format: wms_file::DocumentFormat,
    file_stem: &str,
    report: ReportModel,
) -> ApiResult<crate::qc::QcFileExport> {
    let row_count = report.row_count();
    let (revision, discipline) = match &report {
        ReportModel::Production(report) => (
            report.generated_at_utc.format("%Y%m%d%H%M").to_string(),
            "JointProduction".to_string(),
        ),
        ReportModel::Qc(report) => (
            report.generated_at_utc.format("%Y%m%d%H%M").to_string(),
            "QC".to_string(),
        ),
    };
    let data = report.data();
    let rendered = wms_file::render_data(format, file_stem, &data)
        .map_err(|error| ApiError::new_internal(error.to_string()))?;
    Ok(crate::qc::QcFileExport {
        content: rendered.content,
        file_name: rendered.file_name,
        content_type: rendered.content_type,
        row_count,
        revision,
        discipline,
        template: Some(format.extension().to_string()),
    })
}

/// Rendering a PDF/XLSX/DOCX is CPU work (font shaping, ZIP compression, XML), not
/// I/O. Running it on a Tokio worker lets one large export delay every other request
/// on that thread, including `/readyz`. The model is owned, so moving it to the
/// blocking pool costs a pointer move and keeps the async runtime free.
pub async fn render_blocking(
    format: wms_file::DocumentFormat,
    file_stem: String,
    report: ReportModel,
) -> ApiResult<crate::qc::QcFileExport> {
    tokio::task::spawn_blocking(move || render(format, &file_stem, report))
        .await
        .map_err(|error| ApiError::new_internal(format!("report rendering failed: {error}")))?
}

/// The same offload for the Weld Summary path, which already has `ReportData`
/// rather than a `ReportModel`.
pub async fn render_data_blocking(
    format: wms_file::DocumentFormat,
    file_stem: String,
    data: wms_file::ReportData,
) -> ApiResult<wms_file::RenderedReport> {
    tokio::task::spawn_blocking(move || wms_file::render_data(format, &file_stem, &data))
        .await
        .map_err(|error| ApiError::new_internal(format!("report rendering failed: {error}")))?
        .map_err(|error| ApiError::new_internal(error.to_string()))
}

#[derive(Debug, Clone)]
pub enum ReportModel {
    Production(ProductionReport),
    Qc(QcReport),
}

impl ReportModel {
    pub fn row_count(&self) -> i32 {
        match self {
            Self::Production(report) => report.rows.len() as i32,
            Self::Qc(report) => report.rows.len() as i32,
        }
    }

    pub fn data(&self) -> wms_file::ReportData {
        match self {
            Self::Production(report) => production_data(report),
            Self::Qc(report) => qc_data(report),
        }
    }
}

const PRODUCTION_HEADINGS: [&str; 13] = [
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
    "Đo sau khi hàn",
    "Trạng thái",
];

fn production_data(report: &ProductionReport) -> wms_file::ReportData {
    use wms_file::ReportColumn;

    let widths = [
        3.0, 2.0, 2.5, 2.0, 2.0, 2.6, 2.6, 2.6, 2.6, 2.6, 2.6, 2.6, 2.4,
    ];
    let mut data = wms_file::ReportData::new(
        "TIẾN ĐỘ GIA CÔNG MỐI HÀN",
        &report.project_code,
        &report.project_name,
        report.generated_at_utc,
    )
    .sheet_name("Tien do")
    .columns(
        PRODUCTION_HEADINGS
            .into_iter()
            .enumerate()
            .map(|(index, heading)| ReportColumn::new(heading).width(widths[index]).centered()),
    );
    if let Some(client) = report.client.as_deref() {
        data = data.client(client);
    }
    if let Some(drawing) = report.drawing_filter.as_deref() {
        data = data.filter("Bản vẽ", drawing);
    }
    if let Some(stage) = report.stage_filter {
        data = data.filter("Bước", crate::production_report::stage_label(stage));
    }
    for row in &report.rows {
        data = data.row(production_row(row));
    }
    data
}

fn production_row(row: &crate::production_report::ReportRow) -> Vec<wms_file::ReportCell> {
    use crate::production_report::cell_text;
    use wms_contract::JointStageStatus;

    let mut cells = vec![
        row.weld_map_drawing_no.clone().into(),
        row.joint_no.clone().into(),
        optional_text(row.piece_mark_no.as_deref()),
        optional_text(row.weld_type.as_deref()),
        optional_text(row.wps_no.as_deref()),
    ];
    cells.extend(row.stages.iter().map(|cell| {
        let value = cell_text(cell);
        if cell.status == Some(JointStageStatus::Failed) {
            wms_file::ReportCell::failure(value)
        } else {
            value.into()
        }
    }));
    cells.push(if row.any_failed {
        wms_file::ReportCell::failure(&row.standing)
    } else {
        row.standing.clone().into()
    });
    cells
}

fn qc_data(report: &QcReport) -> wms_file::ReportData {
    use wms_file::ReportColumn;

    let mut data = wms_file::ReportData::new(
        "BÁO CÁO KIỂM SOÁT CHẤT LƯỢNG",
        &report.project_code,
        &report.project_name,
        report.generated_at_utc,
    )
    .sheet_name("Bao cao QC")
    .columns(QC_HEADINGS.into_iter().map(|heading| {
        ReportColumn::new(heading)
            .width(if heading.chars().count() > 12 {
                2.5
            } else {
                1.6
            })
            .centered()
    }))
    .filter("Rule", &report.rule_version)
    .filter(
        "Kỳ",
        format!("{} — {}", report.period_start(), report.period_end()),
    );
    // The reference QC writers deliberately omit the project's client: this is
    // an evidence report, not the client-facing production fabrication record.
    for (label, value) in [
        ("Bản vẽ", report.drawing_filter.as_deref()),
        ("Mối hàn", report.joint_filter.as_deref()),
        ("Phương pháp", report.method_filter.as_deref()),
        ("Kết quả", report.result_filter.as_deref()),
    ] {
        if let Some(value) = value {
            data = data.filter(label, value);
        }
    }
    data = data
        .counter(
            "Số lượt",
            i64::try_from(report.rows.len()).unwrap_or(i64::MAX),
        )
        .counter("Accept", report.accepted() as i64)
        .failure_counter("Chưa đạt", report.rejected() as i64)
        .counter("Pending", report.pending() as i64)
        .failure_counter("Số lỗi", i64::from(report.defects()))
        .counter("Mối QC hoàn tất", report.complete_joints() as i64);
    data.notes.period_basis =
        Some("Cơ sở kỳ: ngày kiểm tra; request chưa có kết quả dùng ngày yêu cầu.".to_string());
    data.notes.qualification_rule = Some("NotJudged không được tính là đủ năng lực.".to_string());
    for row in &report.rows {
        let mut cells = row.cell_values();
        if row.failed() {
            cells[7] = wms_file::ReportCell::failure(row.result.clone());
        }
        data = data.row(cells);
    }
    data
}

pub fn production_model(report: ProductionReport) -> ReportModel {
    ReportModel::Production(report)
}

pub fn qc_model(report: QcReport) -> ReportModel {
    ReportModel::Qc(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row() -> QcRow {
        QcRow {
            weld_map_drawing_no: "WM-1".into(),
            joint_no: "J-1".into(),
            method: "RT".into(),
            request_id: "REQ-1".into(),
            request_date: NaiveDate::from_ymd_opt(2026, 11, 29).unwrap(),
            request_no: None,
            coverage_percent: Some(Decimal::new(825, 1)),
            result: "Reject".into(),
            inspection_date: None,
            report_no: None,
            acceptance_standard: None,
            acceptance_clause: None,
            inspector: Some("Nguyễn QC".into()),
            defect_count: 2,
            total_defect_length: Some(Decimal::new(1275, 2)),
            defect_unit: Some("mm".into()),
            complete: false,
            has_unresolved_reject_or_repair: true,
            open_hold_count: 1,
            qualification_decision: "NotJudged".into(),
            rule_version: "QC-QUAL-1".into(),
            repair_id: None,
            welder_id: None,
            welder_name: None,
            wps_revision_id: None,
            wps_no: None,
            certificate_id: None,
        }
    }

    #[test]
    fn qc_cells_match_the_reference_vietnamese_labels_and_decimals() {
        let cells = row().cells();
        assert_eq!(cells.len(), QC_HEADINGS.len());
        assert_eq!(cells[4], "29-11-2026");
        assert_eq!(cells[6], "82.5");
        assert_eq!(cells[14], "12.75");
        assert_eq!(cells[16], "Chưa đạt");
        assert_eq!(cells[17], "Còn mở");
        assert_eq!(cells[19], "NotJudged — thiếu dữ liệu");
        assert_eq!(cells[12], "Nguyễn QC");
        assert!(row().failed());
    }

    #[test]
    fn report_adapters_keep_the_reference_shape_and_typed_values() {
        let production = ProductionReport {
            project_code: "DEMO".into(),
            project_name: "Dự án hàn mẫu".into(),
            client: Some("Chủ đầu tư".into()),
            generated_at_utc: Utc::now(),
            drawing_filter: Some("WM-1".into()),
            stage_filter: Some(wms_contract::JointStage::Welding),
            rows: vec![crate::production_report::ReportRow {
                weld_map_drawing_no: "WM-1".into(),
                joint_no: "J-1".into(),
                piece_mark_no: None,
                weld_type: None,
                wps_no: Some("WPS-1".into()),
                standing: "Đang ở: Hàn".into(),
                any_failed: false,
                stages: wms_contract::JointStage::ALL
                    .into_iter()
                    .map(|stage| crate::production_report::StageCell {
                        stage,
                        event_date: None,
                        status: None,
                    })
                    .collect(),
            }],
        };
        let data = production_model(production).data();
        assert_eq!(data.columns.len(), PRODUCTION_HEADINGS.len());
        assert_eq!(data.rows[0].len(), PRODUCTION_HEADINGS.len());
        assert_eq!(data.filters[0].label, "Bản vẽ");
        assert_eq!(data.filters[1].label, "Bước");
        assert_eq!(data.rows[0][2].style, wms_file::ReportCellStyle::Missing);

        let qc = QcReport {
            project_code: "DEMO".into(),
            project_name: "Dự án hàn mẫu".into(),
            client: None,
            generated_at_utc: Utc::now(),
            from_date: Some(NaiveDate::from_ymd_opt(2026, 11, 1).unwrap()),
            to_date: Some(NaiveDate::from_ymd_opt(2026, 11, 29).unwrap()),
            drawing_filter: None,
            joint_filter: None,
            method_filter: None,
            result_filter: None,
            rule_version: "QC-QUAL-1".into(),
            rows: vec![row()],
        };
        let data = qc_model(qc).data();
        assert_eq!(data.columns.len(), QC_HEADINGS.len());
        assert_eq!(data.rows[0].len(), QC_HEADINGS.len());
        assert!(matches!(
            data.rows[0][4].value,
            wms_file::ReportValue::Date(_)
        ));
        assert!(matches!(
            data.rows[0][6].value,
            wms_file::ReportValue::Decimal(_)
        ));
        assert_eq!(data.rows[0][7].style, wms_file::ReportCellStyle::Failure);
        assert_eq!(data.rows[0][8].style, wms_file::ReportCellStyle::Missing);
        assert!(data.notes.period_basis.is_some());
        assert!(data.notes.qualification_rule.is_some());
    }

    #[test]
    fn report_counters_group_joints_and_keep_not_judged_distinct() {
        let mut report = QcReport {
            project_code: "DEMO".into(),
            project_name: "Demo".into(),
            client: None,
            generated_at_utc: Utc::now(),
            from_date: None,
            to_date: None,
            drawing_filter: None,
            joint_filter: None,
            method_filter: None,
            result_filter: None,
            rule_version: "QC-QUAL-1".into(),
            rows: vec![row()],
        };
        let mut accepted = row();
        accepted.result = "Accept".into();
        accepted.complete = true;
        accepted.qualification_decision = "Eligible".into();
        report.rows.push(accepted);
        assert_eq!(report.accepted(), 1);
        assert_eq!(report.rejected(), 1);
        assert_eq!(report.defects(), 4);
        assert_eq!(report.complete_joints(), 0);
        assert_eq!(report.not_judged(), 1);
    }
}
