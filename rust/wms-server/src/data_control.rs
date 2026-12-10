//! The QC Data Control read projection.
//!
//! <para>One row per joint, 104 values keyed by `DATA_CONTROL_COLUMNS`. The
//! facts come from `qc_data::load`; this module only decides how each fact
//! appears in the customer's workbook. Status/Error/Modified/NDT Technician
//! are composed from the pure rules in `wms_core::quality`.</para>

use std::collections::BTreeMap;

use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::Deserialize;
use wms_contract::ConflictBody;
use wms_contract::JointStage;
use wms_contract::columns::DATA_CONTROL_COLUMNS;
use wms_contract::data_control::{DataControlPatch, DataControlRowDto};
use wms_core::quality::{
    CompletionInput, EditStamp, MethodVerdict, completion_and_issues, error_summary, last_edit,
    ndt_technician, required_methods as core_required_methods,
};

use crate::auth::CurrentUser;
use crate::db::{PgPool, Row};
use crate::error::{ApiError, ApiResult};
use crate::materials::ProjectRef;
use crate::permission_gate::PermissionMap;
use crate::qc_data::{Inspection, JointFacts, NdtRequest, ReportDoc};

mod projection;
mod write;

pub use projection::row;
#[cfg(test)]
use projection::*;
#[cfg(test)]
use write::*;
pub use write::{update, update_batch};
pub(crate) use write::{upsert_report, weld_column};

#[derive(Debug, Deserialize)]
pub struct DataControlQuery {
    #[serde(rename = "drawingNo", default)]
    pub drawing_no: Option<String>,
    #[serde(default)]
    pub q: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub page: Option<i32>,
    #[serde(rename = "pageSize", default)]
    pub page_size: Option<i32>,
    #[serde(default)]
    pub template: Option<bool>,
    #[serde(rename = "dryRun", default)]
    pub dry_run: Option<bool>,
}

impl DataControlQuery {
    pub fn page(&self) -> usize {
        self.page.unwrap_or(1).max(1) as usize
    }

    pub fn size(&self) -> usize {
        let size = self.page_size.unwrap_or(200);
        // 0 means "no limit", the escape every other list in this server
        // documents; a negative size is a typo and keeps the default.
        if size < 0 {
            200
        } else {
            size.min(1000) as usize
        }
    }
}

/// All matching rows, unpaginated; the report needs every joint.
pub async fn list(
    pool: &PgPool,
    project: &ProjectRef,
    query: &DataControlQuery,
) -> ApiResult<crate::routes::PagedBody<DataControlRowDto>> {
    let rows = collect(pool, project, query).await?;
    let total = rows.len() as i64;
    let page = query.page();
    let size = query.size();
    let items = if size == 0 {
        rows
    } else {
        let start = (page - 1) * size;
        rows.into_iter().skip(start).take(size).collect()
    };
    Ok(crate::routes::PagedBody::new(
        items,
        total,
        page as i32,
        size as i32,
    ))
}

/// Every matching row, for the XLSX writer. One load, no page loop.
pub async fn report_rows(
    pool: &PgPool,
    project: &ProjectRef,
    query: &DataControlQuery,
) -> ApiResult<Vec<DataControlRowDto>> {
    collect(pool, project, query).await
}

async fn collect(
    pool: &PgPool,
    project: &ProjectRef,
    query: &DataControlQuery,
) -> ApiResult<Vec<DataControlRowDto>> {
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

    let mut rows: Vec<DataControlRowDto> = Vec::new();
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
        let row = row(joint, project.timezone);
        if status_filter.as_ref().is_some_and(|value| {
            row.values
                .get("status")
                .is_none_or(|status| status.to_ascii_lowercase() != *value)
        }) {
            continue;
        }
        rows.push(row);
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_zero_page_size_asks_for_every_row() {
        // 0 is the "no limit" escape the desktop sends for "All rows"; a
        // negative size is a typo and keeps the default.
        let all: DataControlQuery =
            serde_json::from_value(serde_json::json!({ "pageSize": 0 })).unwrap();
        assert_eq!(all.size(), 0);
        let default: DataControlQuery = serde_json::from_value(serde_json::json!({})).unwrap();
        assert_eq!(default.size(), 200);
        let typo: DataControlQuery =
            serde_json::from_value(serde_json::json!({ "pageSize": -5 })).unwrap();
        assert_eq!(typo.size(), 200);
    }

    #[test]
    fn result_codes_use_the_workbook_vocabulary() {
        assert_eq!(result_code(Some("Accept")), "ACC");
        assert_eq!(result_code(Some("Reject")), "REJ");
        assert_eq!(result_code(Some("Repair")), "REP");
        assert_eq!(result_code(Some("Rework")), "RWK");
        assert_eq!(result_code(Some("Pending")), "PEND");
        assert_eq!(result_code(None), "");
    }

    #[test]
    fn the_project_timezone_decides_the_displayed_date() {
        let instant = chrono::DateTime::parse_from_rfc3339("2026-12-04T20:30:00Z")
            .expect("instant")
            .with_timezone(&chrono::Utc);
        let vietnam = datetime_value(instant, chrono_tz::Asia::Ho_Chi_Minh);
        let utc = datetime_value(instant, chrono_tz::UTC);
        assert_eq!(vietnam, "05/12/2026 03:30");
        assert_eq!(utc, "04/12/2026 20:30");
        assert_ne!(vietnam, utc, "the same instant must render per project tz");
    }

    #[test]
    fn dates_use_dd_mm_yyyy() {
        let date = NaiveDate::from_ymd_opt(2026, 12, 2).expect("calendar date");
        assert_eq!(date_value(date), "02/12/2026");
    }

    #[test]
    fn defect_measurements_drop_trailing_zeroes() {
        assert_eq!(
            decimal_text(Some(Decimal::new(37000, 3))),
            Some("37".to_string())
        );
    }

    #[test]
    fn the_patch_accepts_mutable_registers_and_refuses_evidence() {
        assert_eq!(weld_column("weldPosition"), Some("weld_position"));
        assert_eq!(weld_column("status"), None);
        assert!(frozen_field("fitUpRequestNo"));
        assert!(frozen_field("fitUpRequestDate"));
        assert!(frozen_field("fitUpRemark"));
        assert!(frozen_field("visualRequestNo"));
        assert!(frozen_field("visualRequestDate"));
        assert!(frozen_field("visualRemark"));
        assert!(frozen_field("ndtRequestNo"));
        assert!(frozen_field("ndtRequestDate"));
        assert!(frozen_field("ndtRemark"));
        assert!(!frozen_field("weldPosition"));
        assert_eq!(
            report_field("summaryReportNo"),
            Some(("Summary", "report_no"))
        );
        assert!(evidence_field("utResult"));
        assert!(evidence_field("defectType"));
        assert!(!evidence_field("weldPosition"));
        assert_eq!(report_key("Summary", "report_date"), "summaryReportDate");
    }
}
