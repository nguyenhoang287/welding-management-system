//! Row models, column catalogues, and verdict helpers for the two QC sheets
//! (Inspection attempts and Hold events).

use dioxus::prelude::*;
use wms_contract::columns::ColumnSpec;
use wms_contract::qc::{HoldDto, InspectionDto, InspectionMethod, InspectionResult};

use crate::grid;

/// Server default page size for QC lists.
pub(super) const QC_PAGE_SIZE: i32 = 200;

/// Last page a list of `total` rows has (at least 1).
pub(super) fn last_page(total: i32) -> i32 {
    if total <= QC_PAGE_SIZE {
        1
    } else {
        (total + QC_PAGE_SIZE - 1) / QC_PAGE_SIZE
    }
}

/// The formats `GET .../qc/report` and `GET .../qc/jobs/{id}:report` accept.
pub(super) const QC_REPORT_FORMATS: [&str; 3] = ["xlsx", "pdf", "docx"];

pub(super) fn result_tone(result: InspectionResult) -> &'static str {
    match result {
        InspectionResult::Pending => "neutral",
        InspectionResult::Accept => "ok",
        InspectionResult::Reject => "bad",
        InspectionResult::Repair | InspectionResult::Rework => "warn",
    }
}

pub(super) fn result_label(result: InspectionResult) -> &'static str {
    match result {
        InspectionResult::Pending => "Pending",
        InspectionResult::Accept => "Accept",
        InspectionResult::Reject => "Reject",
        InspectionResult::Repair => "Repair",
        InspectionResult::Rework => "Rework",
    }
}

/// One row of the inspection-attempts sheet.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct InspectionSheetRow {
    pub(super) id: i64,
    pub(super) method: InspectionMethod,
    pub(super) drawing: String,
    pub(super) joint: String,
    pub(super) result: InspectionResult,
    pub(super) report_no: String,
    pub(super) repair_id: String,
}

impl InspectionSheetRow {
    pub(super) fn from_dto(row: &InspectionDto) -> Self {
        Self {
            id: row.id,
            method: row.method,
            drawing: row.weld_map_drawing_no.clone(),
            joint: row.joint_no.clone(),
            result: row.result,
            report_no: row.report_no.clone().unwrap_or_else(|| "—".into()),
            repair_id: row
                .repair_id
                .map(|id| format!("#{id}"))
                .unwrap_or_else(|| "—".into()),
        }
    }

    pub(super) fn tone(&self, column: &str) -> Option<&'static str> {
        (column == "result").then(|| result_tone(self.result))
    }
}

impl grid::SheetRow for InspectionSheetRow {
    fn key(&self) -> String {
        inspection_key(self.id)
    }

    fn text(&self, column: &str) -> String {
        match column {
            "drawingNo" => self.drawing.clone(),
            "jointNo" => self.joint.clone(),
            "method" => self.method.label().to_string(),
            "result" => result_label(self.result).to_string(),
            "reportNo" => self.report_no.clone(),
            "repairId" => self.repair_id.clone(),
            _ => String::new(),
        }
    }
}

pub(super) fn inspection_key(id: i64) -> String {
    format!("attempt-{id}")
}

pub(super) fn inspection_sheet_rows(rows: &[InspectionDto]) -> Vec<InspectionSheetRow> {
    rows.iter().map(InspectionSheetRow::from_dto).collect()
}

/// One row of the hold-events sheet.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct HoldSheetRow {
    pub(super) id: i64,
    pub(super) action: String,
    pub(super) target: String,
    pub(super) reason: String,
    pub(super) actor: String,
    /// Maker-checker: the person who raised a hold may not release it.
    pub(super) can_release: bool,
}

impl HoldSheetRow {
    pub(super) fn tone(&self, column: &str) -> Option<&'static str> {
        (column == "action").then(|| if self.action == "Set" { "warn" } else { "ok" })
    }
}

impl grid::SheetRow for HoldSheetRow {
    fn key(&self) -> String {
        hold_key(self.id)
    }

    fn text(&self, column: &str) -> String {
        match column {
            "target" => self.target.clone(),
            "action" => self.action.clone(),
            "reason" => self.reason.clone(),
            "actor" => self.actor.clone(),
            _ => String::new(),
        }
    }
}

pub(super) fn hold_key(id: i64) -> String {
    format!("hold-{id}")
}

pub(super) fn hold_sheet_rows(rows: &[HoldDto], user_id: i64) -> Vec<HoldSheetRow> {
    rows.iter()
        .map(|row| HoldSheetRow {
            id: row.id,
            action: row.action.clone(),
            target: row
                .spool_code
                .clone()
                .or_else(|| row.weld_map_drawing_no.clone())
                .unwrap_or_else(|| "—".into()),
            reason: row.reason.clone(),
            actor: row.actor_name.clone().unwrap_or_else(|| "—".into()),
            can_release: row.action == "Set" && row.actor_id != Some(user_id),
        })
        .collect()
}

pub(super) const INSPECTION_SHEET_COLUMNS: [ColumnSpec; 6] = [
    ColumnSpec {
        key: "drawingNo",
        header: "Drawing",
        group: "Attempt",
        width: 30.0,
    },
    ColumnSpec {
        key: "jointNo",
        header: "Joint",
        group: "Attempt",
        width: 11.0,
    },
    ColumnSpec {
        key: "method",
        header: "Method",
        group: "Inspection",
        width: 10.0,
    },
    ColumnSpec {
        key: "result",
        header: "Result",
        group: "Inspection",
        width: 10.0,
    },
    ColumnSpec {
        key: "reportNo",
        header: "Report",
        group: "Inspection",
        width: 16.0,
    },
    ColumnSpec {
        key: "repairId",
        header: "Repair",
        group: "Inspection",
        width: 10.0,
    },
];

pub(super) const HOLD_SHEET_COLUMNS: [ColumnSpec; 5] = [
    ColumnSpec {
        key: "target",
        header: "Target",
        group: "Hold",
        width: 16.0,
    },
    ColumnSpec {
        key: "action",
        header: "Action",
        group: "Hold",
        width: 9.0,
    },
    ColumnSpec {
        key: "reason",
        header: "Reason",
        group: "Hold",
        width: 34.0,
    },
    ColumnSpec {
        key: "actor",
        header: "Actor",
        group: "Hold",
        width: 16.0,
    },
    ColumnSpec {
        key: "release",
        header: "",
        group: "Hold",
        width: 12.0,
    },
];

pub(super) fn inspection_frozen(key: &str) -> bool {
    matches!(key, "drawingNo" | "jointNo")
}

pub(super) fn hold_frozen(key: &str) -> bool {
    key == "target"
}

/// Non-selectable action button cell for releasing a hold; sized to 24px so it
/// stays inside the 28px sheet row line.
pub(super) fn render_release_cell(
    row: &HoldSheetRow,
    column: ColumnSpec,
    on_click: EventHandler<String>,
) -> Element {
    let row_id = grid::row_key(row);
    let col_key = column.key;
    rsx! {
        td {
            key: "{col_key}",
            style: grid::width_style(column, false),
            if row.can_release {
                button {
                    class: "btn sm",
                    style: "height:24px;padding:0 8px",
                    onclick: move |_| on_click.call(row_id.clone()),
                    "Release"
                }
            } else {
                span { class: "dc-cell ro", "—" }
            }
        }
    }
}
