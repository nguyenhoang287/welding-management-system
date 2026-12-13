//! Read-only projections for the three QC workbook grids and the 36-column
//! Weld Summary grid.
//!
//! <para>One row per joint, keyed by that grid's own catalogue. The facts come
//! from the same `qc_data::load` used by Data Control, and the 104-column
//! projection is reused for every shared key; only the handful of workbook
//! columns that Data Control does not carry are derived here. No new table and
//! no new write path: every cell that is still editable is patched through
//! `PATCH /data-control/rows` by the desktop outbox.</para>

use std::collections::BTreeMap;

use chrono::NaiveDate;
use wms_contract::columns::{
    ColumnSpec, FIT_UP_REPORT_COLUMNS, NDT_REQUEST_COLUMNS, VISUAL_REPORT_COLUMNS,
    WELD_SUMMARY_COLUMNS,
};
use wms_contract::data_control::DataControlRowDto;

use crate::data_control::DataControlQuery;
use crate::error::ApiResult;
use crate::materials::ProjectRef;
use crate::qc_data::{Inspection, JointFacts};
use crate::routes::PagedBody;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GridKind {
    FitUp,
    Visual,
    Ndt,
    WeldSummary,
}

impl GridKind {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "fit-up" | "fitup" => Some(Self::FitUp),
            "visual" => Some(Self::Visual),
            "ndt" => Some(Self::Ndt),
            "weld-summary" => Some(Self::WeldSummary),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::FitUp => "fit-up",
            Self::Visual => "visual",
            Self::Ndt => "ndt",
            Self::WeldSummary => "weld-summary",
        }
    }

    fn columns(self) -> &'static [ColumnSpec] {
        match self {
            Self::FitUp => &FIT_UP_REPORT_COLUMNS,
            Self::Visual => &VISUAL_REPORT_COLUMNS,
            Self::Ndt => &NDT_REQUEST_COLUMNS,
            Self::WeldSummary => &WELD_SUMMARY_COLUMNS,
        }
    }
}

/// Every matching row, in weld-map order, ready for the shared pager.
pub async fn list(
    pool: &crate::db::PgPool,
    project: &ProjectRef,
    kind: GridKind,
    query: &DataControlQuery,
) -> ApiResult<PagedBody<DataControlRowDto>> {
    let facts = crate::qc_data::load(pool, project.id).await?;
    let drawing = query
        .drawing_no
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| value.to_ascii_lowercase());
    let search = query
        .q
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| value.to_ascii_lowercase());
    let status_filter = query
        .status
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| value.to_ascii_lowercase());

    let mut rows = Vec::new();
    for joint in facts.values() {
        if drawing
            .as_ref()
            .is_some_and(|value| !joint.drawing_no.to_ascii_lowercase().contains(value))
        {
            continue;
        }
        if search.as_ref().is_some_and(|value| {
            !joint.drawing_no.to_ascii_lowercase().contains(value)
                && !joint.joint_no.to_ascii_lowercase().contains(value)
                && !joint
                    .wps_no
                    .as_deref()
                    .is_some_and(|wps| wps.to_ascii_lowercase().contains(value))
        }) {
            continue;
        }
        let row = project_row(kind, joint, project.timezone);
        if status_filter.as_ref().is_some_and(|value| {
            row.values
                .get("status")
                .is_none_or(|status| status.to_ascii_lowercase() != *value)
        }) {
            continue;
        }
        rows.push(row);
    }

    let total = rows.len() as i64;
    let page = query.page();
    let size = query.size();
    let items = if size == 0 {
        rows
    } else {
        let start = (page - 1) * size;
        rows.into_iter().skip(start).take(size).collect()
    };
    Ok(PagedBody::new(items, total, page as i32, size as i32))
}

fn project_row(kind: GridKind, joint: &JointFacts, tz: chrono_tz::Tz) -> DataControlRowDto {
    let source = crate::data_control::row(joint, tz);
    let mut values = BTreeMap::new();
    for column in kind.columns() {
        let mut value = source.values.get(column.key).cloned().unwrap_or_default();
        if value.is_empty() {
            value = derived(
                kind,
                column.key,
                latest(joint, "FitUp"),
                latest(joint, "VT"),
                &source.values,
            );
        }
        values.insert(column.key.to_string(), value);
    }
    if kind == GridKind::Ndt {
        // A report dialog needs the requirement context even when a workbook
        // does not render these values as separate columns.
        for prefix in ["lam", "ut", "paut", "rt", "mt", "pt", "mtag"] {
            for suffix in ["Flag", "Percent"] {
                let key = format!("{prefix}{suffix}");
                if let Some(value) = source.values.get(&key) {
                    values.insert(key, value.clone());
                }
            }
        }
    }
    DataControlRowDto {
        weld_map_id: source.weld_map_id,
        drawing_no: source.drawing_no,
        joint_no: source.joint_no,
        version: source.version,
        values,
        report_versions: source.report_versions,
    }
}

/// The six workbook headers Data Control does not carry. Request/report
/// numbers and dates stay in Data Control's map; these are aliases or the
/// verdict of the newest inspection of that method.
fn derived(
    kind: GridKind,
    key: &str,
    fit_up: Option<&Inspection>,
    visual: Option<&Inspection>,
    source: &BTreeMap<String, String>,
) -> String {
    match key {
        "dupCopy" => "0".to_string(),
        "fitUpAcc" if kind == GridKind::FitUp => verdict(fit_up),
        "visualAcc" if kind == GridKind::Visual => verdict(visual),
        "utRate" if kind == GridKind::Visual => first(source, &["utPercent"]),
        "rtRate" if kind == GridKind::Visual => first(source, &["rtPercent"]),
        "mtRate" if kind == GridKind::Visual => first(source, &["mtPercent"]),
        "ndtReportNo" if kind == GridKind::Ndt => latest_report(source, false),
        "ndtReportDate" if kind == GridKind::Ndt => latest_report(source, true),
        _ => String::new(),
    }
}

/// The workbook carries one NDT report number, but the ledger keeps one per
/// method. Pick the report with the newest report date, across all six NDT
/// methods — not "UT first", which showed an older UT report while RT was the
/// one just recorded. Ties keep the later method in the catalogue.
fn parse_report_date(text: &str) -> Option<NaiveDate> {
    let text = text.trim();
    NaiveDate::parse_from_str(text, "%d/%m/%Y")
        .ok()
        .or_else(|| NaiveDate::parse_from_str(text, "%Y-%m-%d").ok())
}

fn latest_report(source: &BTreeMap<String, String>, want_date: bool) -> String {
    let mut best: Option<(&str, NaiveDate, String)> = None;
    for prefix in ["ut", "paut", "rt", "mt", "pt", "mtag"] {
        let Some(number) = source
            .get(&format!("{prefix}ReportNo"))
            .map(|value| value.trim())
            .filter(|value| !value.is_empty())
        else {
            continue;
        };
        let date_text = source
            .get(&format!("{prefix}ReportDate"))
            .cloned()
            .unwrap_or_default();
        let date = parse_report_date(&date_text).unwrap_or(NaiveDate::MIN);
        if best
            .as_ref()
            .is_none_or(|(_, best_date, _)| date > *best_date)
        {
            best = Some((number, date, date_text));
        }
    }
    match best {
        Some((_, _, date)) if want_date => date,
        Some((number, _, _)) => number.to_string(),
        None => String::new(),
    }
}

fn first(source: &BTreeMap<String, String>, keys: &[&str]) -> String {
    keys.iter()
        .find_map(|key| source.get(*key).filter(|value| !value.is_empty()).cloned())
        .unwrap_or_default()
}

fn latest<'a>(joint: &'a JointFacts, method: &str) -> Option<&'a Inspection> {
    joint
        .inspections
        .iter()
        .rev()
        .find(|item| item.method == method)
}

fn verdict(inspection: Option<&Inspection>) -> String {
    match inspection.and_then(|item| item.result.as_deref()) {
        Some("Accept") => "ACC",
        Some("Reject") | Some("Repair") | Some("Rework") => "REJ",
        _ => "",
    }
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(values: &[(&str, &str)]) -> BTreeMap<String, String> {
        values
            .iter()
            .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
            .collect()
    }

    #[test]
    fn grid_kinds_parse_from_the_route() {
        assert_eq!(GridKind::parse("fit-up"), Some(GridKind::FitUp));
        assert_eq!(GridKind::parse("visual"), Some(GridKind::Visual));
        assert_eq!(GridKind::parse("ndt"), Some(GridKind::Ndt));
        assert_eq!(GridKind::parse("weld-summary"), Some(GridKind::WeldSummary));
        assert_eq!(GridKind::parse("unknown"), None);
        assert_eq!(GridKind::FitUp.columns().len(), 21);
        assert_eq!(GridKind::Visual.columns().len(), 31);
        assert_eq!(GridKind::Ndt.columns().len(), 23);
        assert_eq!(GridKind::WeldSummary.columns().len(), 36);
    }

    #[test]
    fn the_workbook_only_aliases_come_from_the_data_control_values() {
        let values = source(&[
            ("utPercent", "1"),
            ("rtPercent", "0"),
            ("mtPercent", "1"),
            ("utReportNo", "UT-1"),
            ("utReportDate", "2026-12-01"),
        ]);
        assert_eq!(
            derived(GridKind::Visual, "utRate", None, None, &values),
            "1"
        );
        assert_eq!(
            derived(GridKind::Visual, "rtRate", None, None, &values),
            "0"
        );
        assert_eq!(
            derived(GridKind::Ndt, "ndtReportNo", None, None, &values),
            "UT-1"
        );
        assert_eq!(
            derived(GridKind::Ndt, "ndtReportDate", None, None, &values),
            "2026-12-01"
        );
    }

    #[test]
    fn the_ndt_report_number_is_the_newest_report_across_methods() {
        let values = source(&[
            ("utReportNo", "UT-1"),
            ("utReportDate", "2026-11-01"),
            ("rtReportNo", "RT-9"),
            ("rtReportDate", "2026-12-01"),
            ("ptReportNo", "PT-2"),
            ("ptReportDate", "2026-11-15"),
        ]);
        assert_eq!(
            derived(GridKind::Ndt, "ndtReportNo", None, None, &values),
            "RT-9"
        );
        assert_eq!(
            derived(GridKind::Ndt, "ndtReportDate", None, None, &values),
            "2026-12-01"
        );
    }

    #[test]
    fn the_ndt_report_number_compares_real_dates_not_dd_mm_yyyy_strings() {
        let values = source(&[
            ("utReportNo", "UT-1"),
            ("utReportDate", "31/01/2026"),
            ("rtReportNo", "RT-9"),
            ("rtReportDate", "01/12/2026"),
        ]);
        assert_eq!(
            derived(GridKind::Ndt, "ndtReportNo", None, None, &values),
            "RT-9"
        );
        assert_eq!(
            derived(GridKind::Ndt, "ndtReportDate", None, None, &values),
            "01/12/2026"
        );
    }

    #[test]
    fn an_unknown_derived_key_stays_blank() {
        assert_eq!(
            derived(
                GridKind::FitUp,
                "notAWorkbookColumn",
                None,
                None,
                &BTreeMap::new()
            ),
            ""
        );
    }
}
