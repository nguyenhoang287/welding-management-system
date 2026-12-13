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

    fn window(&self) -> Option<std::ops::Range<usize>> {
        let size = self.size();
        (size > 0).then(|| {
            let start = (self.page() - 1).saturating_mul(size);
            start..start.saturating_add(size)
        })
    }
}

/// List matching joints and return the requested page.
pub async fn list(
    pool: &PgPool,
    project: &ProjectRef,
    query: &DataControlQuery,
) -> ApiResult<crate::routes::PagedBody<DataControlRowDto>> {
    let facts = crate::qc_data::load(pool, project.id).await?;
    let (items, total) = collect_rows(&facts, query, query.window(), |joint| {
        row(joint, project.timezone)
    });
    Ok(crate::routes::PagedBody::new(
        items,
        total as i64,
        query.page() as i32,
        query.size() as i32,
    ))
}

/// Every matching row, for the XLSX writer. One load, no page loop.
pub async fn report_rows(
    pool: &PgPool,
    project: &ProjectRef,
    query: &DataControlQuery,
) -> ApiResult<Vec<DataControlRowDto>> {
    let facts = crate::qc_data::load(pool, project.id).await?;
    Ok(collect_rows(&facts, query, None, |joint| row(joint, project.timezone)).0)
}

fn collect_rows(
    facts: &crate::qc_data::JointFactsMap,
    query: &DataControlQuery,
    window: Option<std::ops::Range<usize>>,
    mut project_row: impl FnMut(&JointFacts) -> DataControlRowDto,
) -> (Vec<DataControlRowDto>, usize) {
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
        .filter(|value| !value.is_empty());

    let mut rows = Vec::new();
    let mut total = 0;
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
        // A status-filtered request still projects every candidate so the
        // filter uses exactly the same derived status as the workbook.
        let projected = if let Some(status) = status_filter {
            let projected = project_row(joint);
            if !projected
                .values
                .get("status")
                .is_some_and(|label| label.eq_ignore_ascii_case(status))
            {
                continue;
            }
            Some(projected)
        } else {
            None
        };

        // Count all matches in the existing facts order, but only build the
        // wide DTO on demand for regular pages.
        if window.as_ref().is_none_or(|window| window.contains(&total)) {
            rows.push(projected.unwrap_or_else(|| project_row(joint)));
        }
        total += 1;
    }
    (rows, total)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn joint(id: i64, drawing: &str, wps: &str, complete: bool) -> JointFacts {
        let created_at = DateTime::from_timestamp(0, 0).unwrap();
        let inspections = if complete {
            ["FitUp", "VT", "UT"]
                .into_iter()
                .enumerate()
                .map(|(i, method)| Inspection {
                    id: i as i64 + 1,
                    method: method.into(),
                    request_no: None,
                    request_date: None,
                    request_notes: None,
                    ndt_request_id: None,
                    result: Some("Accept".into()),
                    report_no: Some("ACC-001".into()),
                    inspection_date: None,
                    result_notes: None,
                    inspector: None,
                    acceptance_standard: None,
                    acceptance_clause: None,
                    coverage_percent: None,
                    result_created_at: None,
                    result_created_by_name: None,
                    created_at,
                    created_by_name: None,
                })
                .collect()
        } else {
            Vec::new()
        };
        JointFacts {
            weld_map_id: id,
            version: 1,
            drawing_no: drawing.into(),
            joint_no: format!("J-{id:04}"),
            facility_code: None,
            weld_type: None,
            structural_category: None,
            cat: None,
            wm_rev: None,
            rev: None,
            afc_rev: None,
            wm_sheet: None,
            afc_sheet: None,
            weld_location: Some("SHOP".into()),
            drawing_location: None,
            weld_position: Some("PA".into()),
            wps_no: Some(wps.into()),
            inspection_level: None,
            utlam_percent: None,
            ut_percent: None,
            paut_percent: None,
            rt_percent: None,
            mt_percent: None,
            pt_percent: None,
            pwht_percent: None,
            length_weld: None,
            thickness_weld: None,
            size: None,
            length_ndt: None,
            lam_thickness_mm: None,
            consumable_lot_no: None,
            is_subcontractor: None,
            deck: None,
            sub_deck: None,
            piece_mark_no: None,
            piece_description: None,
            piece_mark_no02: None,
            piece_description_no02: None,
            updated_at: created_at,
            updated_by_name: None,
            events: Vec::new(),
            inspections,
            defects: Vec::new(),
            ndt_requests: BTreeMap::new(),
            reports: complete
                .then(|| ReportDoc {
                    id: 10,
                    version: 7,
                    kind: "Summary".into(),
                    report_no: "S-2026".into(),
                    report_date: None,
                    notes: None,
                    updated_at: created_at,
                    updated_by_name: None,
                })
                .into_iter()
                .collect(),
            requirements: vec![wms_core::quality::NdtRequirement {
                method: "UT".into(),
                percent: Some(Decimal::new(100, 0)),
                needs_review: false,
            }],
            wps_revision_id: Some(1),
            wps_needs_review: false,
            spool_code: None,
            open_repair: false,
            open_holds: 0,
        }
    }

    #[test]
    fn projects_only_the_requested_window_in_deterministic_order() {
        let facts = (1..=5000)
            .rev()
            .map(|id| {
                let joint = joint(id, "DrAw-01", "WPS-01", false);
                ((joint.drawing_no.clone(), joint.joint_no.clone()), joint)
            })
            .collect();
        for (page, size, ids, page_count, has_more) in [
            (1, 2, vec![1, 2], 2500, true),
            (501, 2, vec![1001, 1002], 2500, true),
            (1667, 3, vec![4999, 5000], 1667, false),
            (i32::MAX, 1000, vec![], 5, false),
        ] {
            let query: DataControlQuery = serde_json::from_value(serde_json::json!({
                "page": page, "pageSize": size, "status": "  "
            }))
            .unwrap();
            let mut projections = 0;
            let (rows, total) = collect_rows(&facts, &query, query.window(), |joint| {
                projections += 1;
                row(joint, chrono_tz::UTC)
            });
            assert_eq!(projections, ids.len(), "page {page}");
            assert_eq!(total, 5000);
            assert_eq!(
                rows.iter().map(|row| row.weld_map_id).collect::<Vec<_>>(),
                ids
            );
            assert!(rows.iter().all(|row| row.values.len() == 104));
            let body = serde_json::to_value(crate::routes::PagedBody::new(
                rows,
                total as i64,
                page,
                size,
            ))
            .unwrap();
            assert_eq!(body["pageCount"], page_count);
            assert_eq!(body["hasMore"], has_more);
            assert_eq!(body["isEmpty"], ids.is_empty());
        }
    }

    #[test]
    fn filters_before_paging_and_exports_all_matching_rows() {
        let facts = [
            joint(1, "Draw-A", "Scope-WPS", false),
            joint(2, "Draw-A", "Scope-WPS", true),
            joint(3, "Draw-A", "Other-WPS", true),
            joint(4, "Draw-A", "Scope-WPS", true),
            joint(5, "Draw-B", "Scope-WPS", true),
        ]
        .into_iter()
        .map(|joint| ((joint.drawing_no.clone(), joint.joint_no.clone()), joint))
        .collect();
        let query = |status, page_size| {
            serde_json::from_value::<DataControlQuery>(serde_json::json!({
                "drawingNo": " w-a ", "q": " scope ", "status": status,
                "page": 2, "pageSize": page_size
            }))
            .unwrap()
        };
        let render = |joint: &JointFacts| row(joint, chrono_tz::Asia::Ho_Chi_Minh);
        let no_filter = query("", 1);
        let (rows, total) = collect_rows(&facts, &no_filter, no_filter.window(), render);
        assert_eq!(total, 3);
        assert_eq!(rows[0].joint_no, "J-0002");

        let completed = query(" cOmPlEtEd ", 1);
        let (rows, total) = collect_rows(&facts, &completed, completed.window(), render);
        assert_eq!(total, 2);
        assert_eq!(rows[0].joint_no, "J-0004");
        assert_eq!(rows[0].report_versions["Summary"].version, 7);

        let unbounded = query("Completed", 0);
        let (exported, export_count) = collect_rows(&facts, &completed, None, render);
        let (all, all_count) = collect_rows(&facts, &unbounded, unbounded.window(), render);
        assert_eq!((export_count, all_count), (2, 2));
        assert_eq!(all, exported);
        assert_eq!(all[0].joint_no, "J-0002");
        assert_eq!(rows, all[1..]);

        let (rejected, rejected_count) =
            collect_rows(&facts, &query("nonexistent", 1), None, render);
        assert_eq!(rejected_count, 0);
        assert!(rejected.is_empty());
    }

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
