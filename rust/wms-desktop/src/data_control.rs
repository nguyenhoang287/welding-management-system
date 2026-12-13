//! QC Data Control — the 104-column master grid.
//!
//! All spreadsheet mechanics (toolbar, debounced search, offline cache, Excel
//! selection/copy/paste/fill-down, virtualization, and outbox PATCH writes)
//! live in `crate::grid::MasterGrid`. This module owns only the Data Control
//! editability/frozen policy and the validation-only XLSX preview.

mod excel_preview;

use std::sync::Arc;

use dioxus::prelude::*;
use wms_api::WmsApi;
use wms_storage::SqliteStore;

use crate::grid::{MasterGrid, MasterGridKind};

pub(crate) fn editable(key: &str) -> bool {
    matches!(
        key,
        "isSubcontractor"
            | "facility"
            | "weldType"
            | "weldCategory"
            | "revNo"
            | "sheet"
            | "location"
            | "drawingLocation"
            | "weldPosition"
            | "wpsNo"
            | "lamRate"
            | "utPercent"
            | "pautPercent"
            | "rtPercent"
            | "mtPercent"
            | "ptPercent"
            | "pwhtPercent"
            | "size"
            | "length"
            | "lengthNdt"
            | "thick"
            | "lamThicknessMm"
            | "consumableLotNo"
            | "pieceNo1"
            | "pieceDescription1"
            | "pieceNo2"
            | "pieceDescription2"
            | "traceabilityReportNo"
            | "summaryReportNo"
            | "summaryReportDate"
            | "summaryRemark"
            | "irnReportNo"
            | "irnReportDate"
            | "hardnessReportNo"
            | "laminationReportNo"
            | "laminationReportDate"
            | "deck"
            | "subDeck"
    )
}

pub(crate) fn is_frozen(key: &str) -> bool {
    matches!(
        key,
        "isSubcontractor" | "facility" | "drawingNo" | "jointNo"
    )
}

#[component]
pub fn DataControl(
    project_code: String,
    user_id: i64,
    api: ReadSignal<Arc<WmsApi>>,
    store: ReadSignal<Arc<SqliteStore>>,
    on_error: EventHandler<String>,
    on_notice: EventHandler<String>,
    #[props(default)] on_pop_out: Option<EventHandler<()>>,
) -> Element {
    let mut preview_open = use_signal(|| false);
    let origin = api.read().origin().to_string();
    let header_actions = rsx! {
        button {
            class: "btn",
            id: "check-data-control-workbook",
            r#type: "button",
            "aria-haspopup": "dialog",
            onclick: move |_| preview_open.set(true),
            "Check .xlsx"
        }
    };
    rsx! {
        MasterGrid {
            kind: MasterGridKind::DataControl,
            project_code: project_code.clone(),
            api,
            store,
            on_error,
            on_notice,
            on_pop_out,
            header_actions: Some(header_actions),
        }
        if preview_open() {
            excel_preview::ExcelPreview {
                key: "{user_id}:{origin}:{project_code}",
                project_code,
                api,
                on_close: move |_| preview_open.set(false),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use chrono::Utc;
    use wms_contract::columns::ColumnSpec;
    use wms_contract::data_control::{DataControlPatch, DataControlRowDto};
    use wms_sync::{OutboxEntry, OutboxStatus};

    use super::*;
    use crate::grid::{
        self, PendingDataControlWrite, QueueOutcome, parse_tsv, queue_outcome, selection_tsv,
    };

    fn row(drawing: &str, joint: &str, version: i32, values: &[(&str, &str)]) -> DataControlRowDto {
        DataControlRowDto {
            report_versions: Default::default(),
            weld_map_id: 1,
            drawing_no: drawing.into(),
            joint_no: joint.into(),
            version,
            values: values
                .iter()
                .map(|(key, value)| (key.to_string(), value.to_string()))
                .collect(),
        }
    }

    fn column(key: &'static str, header: &'static str) -> ColumnSpec {
        ColumnSpec {
            key,
            header,
            group: "Test",
            width: 12.0,
        }
    }

    fn entry(resource_key: &str, status: OutboxStatus, retry: bool) -> OutboxEntry {
        OutboxEntry {
            id: resource_key.into(),
            origin: None,
            resource_key: resource_key.into(),
            method: "PATCH".into(),
            path: "/api/v1/projects/P/data-control/rows".into(),
            project_code: Some("P".into()),
            headers: Default::default(),
            body: Vec::new(),
            status,
            attempts: 0,
            next_retry_at: retry.then(Utc::now),
            last_error: Some("refused".into()),
            conflict_json: None,
            created_at: Utc::now(),
        }
    }

    #[test]
    fn only_source_metadata_is_editable() {
        assert!(editable("weldPosition"));
        assert!(editable("summaryReportNo"));
        assert!(!editable("fitUpRequestNo"));
        assert!(!editable("visualRequestDate"));
        assert!(!editable("ndtRequestNo"));
        assert!(!editable("utResult"));
        assert!(!editable("status"));
        assert!(!editable("defectType"));
    }

    #[test]
    fn excel_blocks_keep_crlf_quotes_and_drop_the_trailing_newline() {
        assert_eq!(
            parse_tsv("A\tB\r\nC\tD\r\n"),
            vec![
                vec!["A".to_string(), "B".to_string()],
                vec!["C".to_string(), "D".to_string()]
            ]
        );
        assert_eq!(
            parse_tsv("\"a\tb\"\t\"say \"\"hi\"\"\"\n"),
            vec![vec!["a\tb".to_string(), "say \"hi\"".to_string()]]
        );
        assert!(parse_tsv("\r\n").is_empty());
    }

    #[test]
    fn a_paste_plan_skips_read_only_cells_and_groups_rows() {
        let rows = vec![
            row(
                "D-1",
                "J-1",
                3,
                &[("wpsNo", "WPS-OLD"), ("weldPosition", "3G")],
            ),
            row(
                "D-1",
                "J-2",
                7,
                &[("wpsNo", "WPS-OLD"), ("weldPosition", "3G")],
            ),
        ];
        let columns = vec![
            column("wpsNo", "WPS"),
            column("utResult", "UT Result"),
            column("weldPosition", "Position"),
        ];
        let block = vec![
            vec!["WPS-9".to_string(), "ACC".to_string(), "5G".to_string()],
            vec!["WPS-10".to_string(), "REJ".to_string(), "6G".to_string()],
            vec!["WPS-11".to_string(), "ACC".to_string(), "6G".to_string()],
        ];
        let plan = grid::plan_paste(&editable, &rows, &columns, 0, 0, &block);
        assert_eq!(plan.cells, 4);
        assert_eq!(plan.read_only, 2);
        assert_eq!(plan.clipped, 3);
        assert_eq!(plan.patches.len(), 2);
        assert_eq!(plan.patches[0].version, 3);
        assert_eq!(plan.patches[0].values["wpsNo"].as_deref(), Some("WPS-9"));
        assert_eq!(
            plan.patches[0].values["weldPosition"].as_deref(),
            Some("5G")
        );
        assert!(!plan.patches[0].values.contains_key("utResult"));
        assert_eq!(plan.patches[1].version, 7);
    }

    #[test]
    fn a_copied_range_quotes_tabs_and_newlines() {
        let rows = vec![
            row(
                "D-1",
                "J-1",
                1,
                &[("wpsNo", "a\tb"), ("weldPosition", "3G")],
            ),
            row(
                "D-1",
                "J-2",
                2,
                &[("wpsNo", "say \"hi\""), ("weldPosition", "5G")],
            ),
        ];
        let columns = vec![column("wpsNo", "WPS"), column("weldPosition", "Position")];
        assert_eq!(
            selection_tsv(&rows, &columns, (0, 1, 0, 1)),
            "\"a\tb\"\t3G\n\"say \"\"hi\"\"\"\t5G\n"
        );
    }

    #[test]
    fn fill_down_copies_the_top_row_and_skips_read_only_cells() {
        let rows = vec![
            row(
                "D-1",
                "J-1",
                1,
                &[
                    ("wpsNo", "WPS-1"),
                    ("utResult", "ACC"),
                    ("weldPosition", "3G"),
                ],
            ),
            row(
                "D-1",
                "J-2",
                2,
                &[("wpsNo", ""), ("utResult", ""), ("weldPosition", "")],
            ),
            row(
                "D-1",
                "J-3",
                3,
                &[("wpsNo", ""), ("utResult", ""), ("weldPosition", "")],
            ),
        ];
        let columns = vec![
            column("wpsNo", "WPS"),
            column("utResult", "UT Result"),
            column("weldPosition", "Position"),
        ];
        let patches = grid::fill_plan(&editable, &rows, &columns, (0, 2, 0, 2));
        assert_eq!(patches.len(), 2);
        assert_eq!(patches[0].version, 2);
        assert_eq!(patches[0].values["wpsNo"].as_deref(), Some("WPS-1"));
        assert_eq!(patches[0].values["weldPosition"].as_deref(), Some("3G"));
        assert!(!patches[0].values.contains_key("utResult"));
        assert_eq!(patches[1].version, 3);
        // One selected cell has no range: the cell above is the source.
        let single = grid::fill_plan(&editable, &rows, &columns, (1, 1, 0, 0));
        assert_eq!(single.len(), 1);
        assert_eq!(single[0].values["wpsNo"].as_deref(), Some("WPS-1"));
    }

    #[test]
    fn queue_outcome_never_calls_a_refusal_saved() {
        let mut keys = BTreeSet::new();
        keys.insert("row".to_string());
        assert_eq!(queue_outcome(&[], &keys), QueueOutcome::Sent);
        assert_eq!(
            queue_outcome(&[entry("row", OutboxStatus::Pending, false)], &keys),
            QueueOutcome::Waiting
        );
        assert_eq!(
            queue_outcome(&[entry("row", OutboxStatus::Failed, true)], &keys),
            QueueOutcome::Waiting
        );
        assert_eq!(
            queue_outcome(&[entry("row", OutboxStatus::Failed, false)], &keys),
            QueueOutcome::Refused("refused".into())
        );
        assert!(matches!(
            queue_outcome(&[entry("row", OutboxStatus::Conflict, false)], &keys),
            QueueOutcome::Refused(_)
        ));
        // Another resource's failure is not this edit's answer.
        assert_eq!(
            queue_outcome(&[entry("other", OutboxStatus::Failed, false)], &keys),
            QueueOutcome::Sent
        );
    }

    #[test]
    fn a_cell_patch_is_a_patch_with_its_own_idempotency_key() {
        let patch = DataControlPatch {
            report_versions: Default::default(),
            drawing_no: "D/1".into(),
            joint_no: "J-1".into(),
            version: 2,
            values: BTreeMap::from([("weldPosition".to_string(), Some("5G".to_string()))]),
        };
        let write = PendingDataControlWrite::new("P-1".into(), patch).expect("serialise");
        let entry = write.to_entry();
        assert_eq!(entry.method, "PATCH");
        assert!(entry.path.ends_with("/projects/P-1/data-control/rows"));
        assert!(entry.headers.contains_key("Idempotency-Key"));
        assert!(!write.idempotency_key.is_empty());
        assert!(entry.resource_key.starts_with("PATCH:"));
    }
}
