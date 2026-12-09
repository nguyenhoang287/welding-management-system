use std::collections::BTreeMap;
use std::sync::Arc;

use chrono::NaiveDate;
use dioxus::prelude::*;
use wms_api::{ApiFailure, WmsApi};
use wms_contract::PagedResult;
use wms_contract::columns::ColumnSpec;
use wms_contract::qc::{
    AddDefectRequest, ApproveJobRequest, CheckQualificationRequest, CreateInspectionRequest,
    CreateJobApprovalRequest, CreateRepairRequest, DefectDto, HoldDto, InspectionDto,
    InspectionMethod, InspectionResult, JobApprovalDto, JointQcSummaryDto, QualificationDto,
    RecordInspectionResultRequest, ReleaseHoldRequest, SetHoldRequest,
};
use wms_storage::SqliteStore;
use wms_sync::SyncStore;

use crate::grid::{self, ActiveCell, ActiveCellInput, CellRef};
use crate::qc_pending::PendingQcWrite;

/// The server's own default page size. A page this size still carries `total`,
/// so the screen can say when older attempts are on a later page instead of
/// pretending the newest 200 rows are the whole register.
const QC_PAGE_SIZE: i32 = 200;

/// The last page a list of `total` rows has. At least 1, because an empty list
/// still has a page 1 to show.
fn last_page(total: i32) -> i32 {
    if total <= QC_PAGE_SIZE {
        1
    } else {
        (total + QC_PAGE_SIZE - 1) / QC_PAGE_SIZE
    }
}

type FieldErrors = BTreeMap<String, String>;

#[derive(Clone, Copy)]
struct TransferState {
    busy: Signal<bool>,
    export_folder: Signal<crate::files::ExportFolder>,
}

/// The formats `GET .../qc/report` and `GET .../qc/jobs/{id}:report` accept
/// (docs/api-contract.md §3.3b), in the order the dropdown offers them.
const QC_REPORT_FORMATS: [&str; 3] = ["xlsx", "pdf", "docx"];

/// The pill tone for an inspection result. `Reject` and `Repair` are different
/// answers — a rejected joint goes back to the welder, a repair one goes through
/// a repair record and a re-exam — so they cannot share one grey "neutral" pill.
/// Colour is never the only signal: the label next to the pill is the result word.
fn result_tone(result: InspectionResult) -> &'static str {
    match result {
        InspectionResult::Pending => "neutral",
        InspectionResult::Accept => "ok",
        InspectionResult::Reject => "bad",
        // Rework and Repair both mean "not accepted, but the joint is not scrapped
        // either": warn keeps them apart from a plain rejection.
        InspectionResult::Repair | InspectionResult::Rework => "warn",
    }
}

/// The word shown in the result pill. The word, not the colour, carries the
/// meaning: `Reject` and `Repair` are different dispositions of the joint and the
/// label has to say which one, because a red-ish pill alone cannot.
fn result_label(result: InspectionResult) -> &'static str {
    match result {
        InspectionResult::Pending => "Pending",
        InspectionResult::Accept => "Accept",
        InspectionResult::Reject => "Reject",
        InspectionResult::Repair => "Repair",
        InspectionResult::Rework => "Rework",
    }
}

// ------------------------------------------------------------- QC sheets ---
//
// The inspection-attempts and hold-events registers are read-only Excel-style
// sheets: the same two-pane layout, row windowing and keyboard model as the QC
// workbooks (`qc_grid.rs`) and the Production register. QC evidence is
// append-only, so every cell here is a read-only view and the only writes stay
// on explicit buttons (set hold, release hold).

/// One row of the inspection-attempts sheet.
#[derive(Debug, Clone, PartialEq)]
struct InspectionSheetRow {
    id: i64,
    method: InspectionMethod,
    drawing: String,
    joint: String,
    result: InspectionResult,
    report_no: String,
    repair_id: String,
}

impl InspectionSheetRow {
    fn from_dto(row: &InspectionDto) -> Self {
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

    /// The tone of a cell that carries a verdict. Colour is never the only
    /// signal: the cell text is the result word itself.
    fn tone(&self, column: &str) -> Option<&'static str> {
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

/// The row key of an attempt, namespaced so a selection can never be confused
/// with a hold row that happens to share the numeric id.
fn inspection_key(id: i64) -> String {
    format!("attempt-{id}")
}

fn inspection_sheet_rows(rows: &[InspectionDto]) -> Vec<InspectionSheetRow> {
    rows.iter().map(InspectionSheetRow::from_dto).collect()
}

/// One row of the hold-events sheet.
#[derive(Debug, Clone, PartialEq)]
struct HoldSheetRow {
    id: i64,
    action: String,
    target: String,
    reason: String,
    actor: String,
    /// Maker-checker: the person who raised a hold may not release it.
    /// Decided once, when the page is projected, so the cell renderer stays a
    /// pure read and the rule is testable without a window.
    can_release: bool,
}

impl HoldSheetRow {
    fn tone(&self, column: &str) -> Option<&'static str> {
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

fn hold_key(id: i64) -> String {
    format!("hold-{id}")
}

fn hold_sheet_rows(rows: &[HoldDto], user_id: i64) -> Vec<HoldSheetRow> {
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
            // The server enforces maker-checker too; hiding the button is the
            // UI half of the same rule, so a self-release is never offered.
            can_release: row.action == "Set" && row.actor_id != Some(user_id),
        })
        .collect()
}

/// The inspection-attempts catalogue. The headers are the words the old table
/// used, so nothing has to be relearned; the widths are Excel units.
const INSPECTION_SHEET_COLUMNS: [ColumnSpec; 6] = [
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
        // "#123456" plus the cell padding still fits: a truncated id would be
        // an id nobody can read.
        width: 10.0,
    },
];

/// The hold-events catalogue. Target leads because it is the frozen identity:
/// an action without its target is just a word. The last column is the Release
/// button, not data, so its header stays empty exactly as it was.
const HOLD_SHEET_COLUMNS: [ColumnSpec; 5] = [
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
        // Wide enough for the Release button: the column is an action, not a
        // value, and a clipped button is not clickable.
        width: 12.0,
    },
];

/// Drawing and joint together are an attempt's identity: one without the other
/// names no joint.
fn inspection_frozen(key: &str) -> bool {
    matches!(key, "drawingNo" | "jointNo")
}

fn hold_frozen(key: &str) -> bool {
    key == "target"
}

/// What one keypress means for the cursor of a read-only sheet. Both sheets
/// share every movement rule; what Enter does is the caller's business.
#[derive(Debug, PartialEq)]
enum SheetNav {
    Move(Option<ActiveCell>),
    Copy,
    Clear,
    Activate,
    Ignore,
}

fn sheet_nav<R: grid::SheetRow>(
    rows: &[R],
    columns: &[ColumnSpec],
    cell: &ActiveCell,
    key: &Key,
    ctrl: bool,
    shift: bool,
) -> SheetNav {
    if ctrl {
        return match key {
            Key::Character(text) if text.eq_ignore_ascii_case("c") => SheetNav::Copy,
            _ => SheetNav::Ignore,
        };
    }
    match key {
        Key::Escape => SheetNav::Clear,
        Key::Enter => SheetNav::Activate,
        Key::Tab => SheetNav::Move(grid::tab_target(&|_| true, rows, columns, cell, !shift)),
        Key::ArrowDown => SheetNav::Move(grid::move_selection(rows, columns, cell, 1, 0)),
        Key::ArrowUp => SheetNav::Move(grid::move_selection(rows, columns, cell, -1, 0)),
        Key::ArrowLeft => SheetNav::Move(grid::move_selection(rows, columns, cell, 0, -1)),
        Key::ArrowRight => SheetNav::Move(grid::move_selection(rows, columns, cell, 0, 1)),
        Key::Home => SheetNav::Move(row_edge(rows, columns, cell, false)),
        Key::End => SheetNav::Move(row_edge(rows, columns, cell, true)),
        _ => SheetNav::Ignore,
    }
}

/// Home/End: the first/last column of the CURRENT row, like Excel.
fn row_edge<R: grid::SheetRow>(
    rows: &[R],
    columns: &[ColumnSpec],
    cell: &ActiveCell,
    last: bool,
) -> Option<ActiveCell> {
    let row = rows.iter().position(|row| grid::row_key(row) == cell.row)?;
    let column = if last {
        columns.len().saturating_sub(1)
    } else {
        0
    };
    grid::active_at(rows, columns, row, column, false)
}

/// The keys that start a selection on a sheet nobody has clicked yet.
fn starts_selection(key: &Key) -> bool {
    matches!(
        key,
        Key::ArrowDown | Key::ArrowUp | Key::ArrowLeft | Key::ArrowRight | Key::Tab
    )
}

/// Widen a row window so the active cell is always rendered, even when the
/// viewport has scrolled away from it: an unmounted input loses the keystroke
/// being typed into it.
fn window_with_active<R: grid::SheetRow>(
    window: (usize, usize),
    rows: &[R],
    active: Option<&ActiveCell>,
) -> (usize, usize) {
    let (start, end) = window;
    match active.and_then(|cell| rows.iter().position(|row| grid::row_key(row) == cell.row)) {
        Some(index) => (start.min(index), end.max(index + 1)),
        None => (start, end),
    }
}

/// Everything one sheet's cells need from the screen around it.
struct SheetView {
    active_cell: Option<ActiveCell>,
    active: Signal<Option<ActiveCell>>,
    anchor: Signal<Option<CellRef>>,
    /// Text being typed. Nothing on these sheets is editable, so it never
    /// changes; `ActiveCellInput` still requires one to exist.
    draft: Signal<String>,
    scroll_top: Signal<f64>,
    viewport_h: Signal<f64>,
    window_start: usize,
    window_end: usize,
}

/// What a sheet's cells and keyboard DO, kept apart from what they show.
struct SheetActions<R> {
    on_keydown: EventHandler<KeyboardEvent>,
    on_row_activate: EventHandler<String>,
    /// The one column that is an action instead of data, when there is one.
    cell_action: Option<SheetAction<R>>,
}

/// A column whose cell is a button. It stays outside the keyboard catalogue:
/// a write must never be one keystroke away.
struct SheetAction<R> {
    key: &'static str,
    enabled: fn(&R) -> bool,
    on_click: EventHandler<String>,
}

/// One sheet: a frozen identity pane plus a scrolling pane, both windowed to
/// the rows the viewport can show.
fn sheet_scroll<R: grid::SheetRow>(
    rows: &[R],
    columns: &[ColumnSpec],
    frozen: fn(&str) -> bool,
    tone: fn(&R, &str) -> Option<&'static str>,
    view: &SheetView,
    actions: SheetActions<R>,
) -> Element {
    // The action column is LAST, so a text column's index in the selectable
    // catalogue is also its index in the rendered table. The selection rules
    // never see the action column: a write must not be one keystroke away.
    let selectable_len = if actions.cell_action.is_some() {
        columns.len().saturating_sub(1)
    } else {
        columns.len()
    };
    let selectable = &columns[..selectable_len];
    let anchor = (view.anchor)();
    let selection = match (&anchor, &view.active_cell) {
        (Some(anchor), Some(focus)) => grid::selection_bounds(anchor, focus, rows, selectable),
        _ => None,
    };
    let active_key = view.active_cell.as_ref().map(|cell| cell.key.as_str());
    let frozen_count = columns.iter().filter(|column| frozen(column.key)).count();
    let scrolling_count = columns.len() - frozen_count;
    let trailing = ((rows.len().saturating_sub(view.window_end)) as f64 * grid::ROW_HEIGHT) as i64;
    let window_start = view.window_start;
    let window_end = view.window_end;
    let on_keydown = actions.on_keydown;
    let on_row_activate = actions.on_row_activate;
    let cell_action = actions.cell_action;
    let mut scroll_top = view.scroll_top;
    let mut viewport_h = view.viewport_h;

    rsx! {
        div {
            class: "dc-scroll",
            tabindex: "0",
            onkeydown: move |event| on_keydown.call(event),
            // The window follows the scrollbar; the height is re-read here as
            // well as on mount so a resized window still fills.
            onmounted: move |event| {
                let mounted = event.data();
                spawn(async move {
                    if let Ok(rect) = mounted.get_client_rect().await {
                        viewport_h.set(rect.height());
                    }
                });
            },
            onscroll: move |event| {
                let data = event.data();
                scroll_top.set(data.scroll_top());
                let height = f64::from(data.client_height());
                if (viewport_h() - height).abs() > 0.5 {
                    viewport_h.set(height);
                }
            },
            // The rows below the window are this padding: the container is the
            // scroll content, so the scrollbar keeps the height of the full
            // sheet while the tables only hold the window.
            div { class: "dc-grid-inner", style: "padding-bottom:{trailing}px",
                div { class: "dc-left",
                    table { class: "tbl data-control-table dc-left-table",
                        thead {
                            tr {
                                for column in columns.iter().filter(|column| frozen(column.key)) {
                                    { head_cell(*column, active_key) }
                                }
                            }
                        }
                        tbody {
                            // The rows above the window are one empty cell whose
                            // height is exactly what those rows would take.
                            if window_start > 0 {
                                tr {
                                    td {
                                        class: "dc-spacer",
                                        colspan: "{frozen_count}",
                                        style: "height:{window_start as f64 * grid::ROW_HEIGHT}px",
                                    }
                                }
                            }
                            for (row_index, row) in rows.iter().enumerate().skip(window_start).take(window_end.saturating_sub(window_start)) {
                                {
                                    let row_id = grid::row_key(row);
                                    let row_active = view.active_cell.as_ref().is_some_and(|cell| cell.row == row_id);
                                    let activate = row_id.clone();
                                    rsx! {
                                        tr {
                                            key: "{row_id}",
                                            class: if row_active { "dc-active-row" } else { "" },
                                            ondoubleclick: move |_| on_row_activate.call(activate.clone()),
                                            for (column_index, column) in columns.iter().enumerate().filter(|(_, column)| frozen(column.key)) {
                                                {
                                                    let action = cell_action.as_ref().filter(|action| action.key == column.key);
                                                    rsx! {
                                                        if let Some(action) = action {
                                                            { action_cell(row, *column, action) }
                                                        } else {
                                                            { sheet_cell(row, *column, row_index, column_index, view, selection, tone(row, column.key)) }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                div { class: "dc-right",
                    table { class: "tbl data-control-table dc-right-table",
                        thead {
                            tr {
                                for column in columns.iter().filter(|column| !frozen(column.key)) {
                                    { head_cell(*column, active_key) }
                                }
                            }
                        }
                        tbody {
                            // Same window as the frozen pane, or the two tables
                            // would not share a row line.
                            if window_start > 0 {
                                tr {
                                    td {
                                        class: "dc-spacer",
                                        colspan: "{scrolling_count}",
                                        style: "height:{window_start as f64 * grid::ROW_HEIGHT}px",
                                    }
                                }
                            }
                            for (row_index, row) in rows.iter().enumerate().skip(window_start).take(window_end.saturating_sub(window_start)) {
                                {
                                    let row_id = grid::row_key(row);
                                    let row_active = view.active_cell.as_ref().is_some_and(|cell| cell.row == row_id);
                                    let activate = row_id.clone();
                                    rsx! {
                                        tr {
                                            key: "{row_id}",
                                            class: if row_active { "dc-active-row" } else { "" },
                                            ondoubleclick: move |_| on_row_activate.call(activate.clone()),
                                            for (column_index, column) in columns.iter().enumerate().filter(|(_, column)| !frozen(column.key)) {
                                                {
                                                    let action = cell_action.as_ref().filter(|action| action.key == column.key);
                                                    rsx! {
                                                        if let Some(action) = action {
                                                            { action_cell(row, *column, action) }
                                                        } else {
                                                            { sheet_cell(row, *column, row_index, column_index, view, selection, tone(row, column.key)) }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

fn head_cell(column: ColumnSpec, active_key: Option<&str>) -> Element {
    let mut head_class = grid::cell_class(column).to_string();
    if active_key == Some(column.key) {
        head_class.push_str(" dc-active-col");
    }
    rsx! {
        th {
            key: "{column.key}",
            scope: "col",
            class: "{head_class}",
            style: grid::width_style(column, false),
            title: "{column.header}",
            "{column.header}"
        }
    }
}

/// One read-only text cell. The selected cell becomes the sheet's single
/// (readonly) input so the keyboard keeps focus on the cell it is moving,
/// exactly like the QC workbooks.
fn sheet_cell<R: grid::SheetRow>(
    row: &R,
    column: ColumnSpec,
    row_index: usize,
    column_index: usize,
    view: &SheetView,
    selection: Option<(usize, usize, usize, usize)>,
    tone: Option<&'static str>,
) -> Element {
    let row_id = grid::row_key(row);
    let key = column.key.to_string();
    let value = row.text(column.key);
    let is_active = view
        .active_cell
        .as_ref()
        .is_some_and(|cell| cell.row == row_id && cell.key == key);
    let in_range = selection.is_some_and(|(first_row, last_row, first_column, last_column)| {
        row_index >= first_row
            && row_index <= last_row
            && column_index >= first_column
            && column_index <= last_column
    });
    let mut cell_class = grid::cell_class(column).to_string();
    if in_range {
        cell_class.push_str(" dc-selected");
    }
    let inner_class = match tone {
        Some(tone) => format!("dc-cell ro tone-{tone}"),
        None => "dc-cell ro".to_string(),
    };
    let mut active = view.active;
    let mut anchor = view.anchor;
    let click_row = row_id.clone();
    let click_key = key.clone();
    let click_value = value.clone();
    let title = value.clone();
    rsx! {
        td {
            key: "{key}",
            class: "{cell_class}",
            style: grid::width_style(column, false),
            if is_active {
                ActiveCellInput {
                    value: value.clone(),
                    can_edit: false,
                    editing: false,
                    title,
                    draft: view.draft,
                    on_input: move |_| {},
                    on_click: move |_| {},
                    on_blur: move |_| {},
                }
            } else {
                div {
                    class: "{inner_class}",
                    role: "gridcell",
                    tabindex: "-1",
                    title: "{title}",
                    onclick: move |event: MouseEvent| {
                        // Shift+click extends the range; a plain click starts a new one.
                        if !event.modifiers().shift() || anchor().is_none() {
                            anchor.set(Some(CellRef {
                                row: click_row.clone(),
                                key: click_key.clone(),
                            }));
                        }
                        active.set(Some(ActiveCell {
                            row: click_row.clone(),
                            key: click_key.clone(),
                            draft: click_value.clone(),
                            original: click_value.clone(),
                            editing: false,
                        }));
                    },
                    "{value}"
                }
            }
        }
    }
}

/// The action cell: a button for the rows the rules allow, a dash otherwise.
/// It is never the active cell, so it can never be triggered by a key.
fn action_cell<R: grid::SheetRow>(row: &R, column: ColumnSpec, action: &SheetAction<R>) -> Element {
    let row_id = grid::row_key(row);
    let enabled = (action.enabled)(row);
    let on_click = action.on_click;
    rsx! {
        td {
            key: "{column.key}",
            style: grid::width_style(column, false),
            if enabled {
                button {
                    class: "btn sm",
                    // .btn.sm is 32px tall while a sheet row is exactly
                    // grid::ROW_HEIGHT (28px): a taller button would stretch one
                    // row and the two panes would stop sharing row lines.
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

/// Every attempt-scoped draft on the screen, so selecting a row resets exactly
/// the same fields wherever it is picked (Enter, double-click).
#[derive(Clone, Copy)]
struct AttemptForm {
    selected: Signal<Option<i64>>,
    drawing: Signal<String>,
    joint: Signal<String>,
    report: Signal<String>,
    standard: Signal<String>,
    clause: Signal<String>,
    verdict: Signal<InspectionResult>,
    result_date: Signal<String>,
    result_date_error: Signal<Option<String>>,
    defect_type: Signal<String>,
    defect_location: Signal<String>,
    defect_length: Signal<String>,
    defect_unit: Signal<String>,
    defect_errors: Signal<BTreeMap<String, String>>,
    repair_method: Signal<InspectionMethod>,
}

impl AttemptForm {
    /// What picking an attempt means: remember it, seed the New inspection form
    /// with its joint, drop the drafts that belonged to the previous attempt (a
    /// carried report number can collide with another joint's unique key), and
    /// seed the repair form with the method that was inspected.
    fn select(&mut self, row: &InspectionSheetRow) {
        self.selected.set(Some(row.id));
        self.drawing.set(row.drawing.clone());
        self.joint.set(row.joint.clone());
        self.reset_attempt_drafts();
        self.repair_method.set(row.method);
    }

    /// Clear the selection: the attempt drafts go, the joint fields stay
    /// because the New inspection form is still about them.
    fn clear(&mut self) {
        self.selected.set(None);
        self.reset_attempt_drafts();
    }

    fn reset_attempt_drafts(&mut self) {
        self.report.set(String::new());
        self.standard.set(String::new());
        self.clause.set(String::new());
        self.verdict.set(InspectionResult::Accept);
        self.result_date.set(today());
        self.result_date_error.set(None);
        self.defect_type.set(String::new());
        self.defect_location.set(String::new());
        self.defect_length.set(String::new());
        self.defect_unit.set(String::new());
        self.defect_errors.set(BTreeMap::new());
    }
}

#[component]
pub fn Quality(
    project_code: String,
    api: ReadSignal<std::sync::Arc<WmsApi>>,
    store: ReadSignal<std::sync::Arc<SqliteStore>>,
    #[props(!default)] user_id: i64,
    #[props(!default)] on_error: EventHandler<String>,
    /// Success messages (an import summary, the path a report was saved to).
    /// They used to travel through `on_error`, so "12 rows imported" arrived as a
    /// red refusal banner — and a banner that cries wolf stops being read.
    #[props(default)]
    on_notice: EventHandler<String>,
    #[props(default)] on_pop_out: Option<EventHandler<()>>,
) -> Element {
    let mut inspections = use_signal(Vec::<InspectionDto>::new);
    let mut inspection_total = use_signal(|| 0i32);
    let mut inspection_page = use_signal(|| 1i32);
    let mut defects = use_signal(Vec::<DefectDto>::new);
    let mut holds = use_signal(Vec::<HoldDto>::new);
    let mut hold_total = use_signal(|| 0i32);
    let mut hold_page = use_signal(|| 1i32);
    let mut inspections_offline = use_signal(|| false);
    let mut holds_offline = use_signal(|| false);
    let mut summary = use_signal(|| None::<JointQcSummaryDto>);
    let selected = use_signal(|| None::<i64>);
    // Which attempt the `defects`/`summary` signals currently describe. Without
    // it, a row picked after another would show the previous joint's evidence
    // until the fetch came back, and clearing the selection had nothing to compare.
    let mut evidence_for = use_signal(|| None::<i64>);
    let mut drawing = use_signal(String::new);
    let mut joint = use_signal(String::new);
    let mut request_date = use_signal(today);
    let mut reexam_repair = use_signal(String::new);
    let mut inspection_errors = use_signal(BTreeMap::<String, String>::new);
    let mut method = use_signal(|| InspectionMethod::RT);
    let mut report = use_signal(String::new);
    let mut standard = use_signal(String::new);
    let mut clause = use_signal(String::new);
    let mut verdict = use_signal(|| InspectionResult::Accept);
    let mut result_date = use_signal(today);
    let mut result_date_error = use_signal(|| None::<String>);
    let mut defect_type = use_signal(String::new);
    let mut defect_location = use_signal(String::new);
    let mut defect_length = use_signal(String::new);
    let mut defect_unit = use_signal(String::new);
    let mut defect_errors = use_signal(BTreeMap::<String, String>::new);
    let mut repair_date = use_signal(today);
    let mut repair_method = use_signal(|| InspectionMethod::VT);
    let mut repair_errors = use_signal(BTreeMap::<String, String>::new);
    let mut hold_spool = use_signal(String::new);
    let mut hold_reason = use_signal(String::new);
    let mut repair_id = use_signal(String::new);
    let mut repair_welder = use_signal(String::new);
    let mut repair_wps = use_signal(String::new);
    let mut repair_certificate = use_signal(String::new);
    let mut repair_process = use_signal(String::new);
    let mut repair_position = use_signal(String::new);
    let mut repair_material = use_signal(String::new);
    let mut repair_thickness = use_signal(String::new);
    let mut repair_od = use_signal(String::new);
    let mut repair_backing = use_signal(String::new);
    let mut use_joint_requirements = use_signal(|| true);
    let qualification = use_signal(|| None::<QualificationDto>);
    let mut job_note = use_signal(String::new);
    let mut decision_note = use_signal(String::new);
    let mut job_id = use_signal(String::new);
    let job = use_signal(|| None::<JobApprovalDto>);
    let mut report_format = use_signal(|| "xlsx".to_string());
    let transfer = TransferState {
        busy: use_signal(|| false),
        export_folder: use_signal(crate::files::ExportFolder::default),
    };
    let mut transferring = transfer.busy;
    let export_folder = transfer.export_folder;
    // Bumped after every drained write: the server has changed, so the list on
    // screen is stale. A counter instead of a bool because two writes in a row
    // must each trigger a reload, not coalesce into one.
    let mut reload = use_signal(|| 0u32);

    // --- The two read-only QC sheets --------------------------------------
    // One cursor, one Shift+click corner and one scroll position per sheet.
    // The draft signal is shared and never changes: nothing in either sheet is
    // editable, but ActiveCellInput needs a draft to exist.
    let mut inspection_active = use_signal(|| None::<ActiveCell>);
    let mut inspection_anchor = use_signal(|| None::<CellRef>);
    let inspection_scroll_top = use_signal(|| 0f64);
    let inspection_viewport_h = use_signal(|| 1000f64);
    let mut hold_active = use_signal(|| None::<ActiveCell>);
    let mut hold_anchor = use_signal(|| None::<CellRef>);
    let hold_scroll_top = use_signal(|| 0f64);
    let hold_viewport_h = use_signal(|| 1000f64);
    let draft = use_signal(String::new);
    // One value per attempt-scoped draft: selecting a row resets the same
    // fields whether it was picked by Enter or by double-click.
    let attempt_form = AttemptForm {
        selected,
        drawing,
        joint,
        report,
        standard,
        clause,
        verdict,
        result_date,
        result_date_error,
        defect_type,
        defect_location,
        defect_length,
        defect_unit,
        defect_errors,
        repair_method,
    };

    let api_value = api.read().clone();
    let store_value = store.read().clone();
    let selected_row = inspections
        .read()
        .iter()
        .find(|row| Some(row.id) == selected())
        .cloned();
    let inspection_list = inspections.read().clone();
    let defect_list = defects.read().clone();
    let hold_list = holds.read().clone();
    let summary_value = summary();
    let inspection_form_errors = inspection_errors();
    let repair_form_errors = repair_errors();
    let inspection_shown = inspection_list.len();
    let inspection_page_no = inspection_page();
    let inspection_count = inspection_total();
    let hold_shown = hold_list.len();
    let hold_page_no = hold_page();
    let hold_count = hold_total();
    let project = use_signal(|| project_code.clone());

    // One loader for both the Refresh button and every successful write. The
    // effect watches `reload` and the page number, so user actions, paging and
    // outbox drains share one code path and the list can never silently
    // disagree with the server.
    let loader_api = api_value.clone();
    let loader_store = store_value.clone();
    let loader_project = project();
    use_effect(move || {
        let _tick = reload();
        let page_no = inspection_page();
        let api = loader_api.clone();
        let store = loader_store.clone();
        let project = loader_project.clone();
        let on_error = on_error;
        spawn(async move {
            let base = format!(
                "/api/v1/projects/{}/qc/inspections",
                urlencoding::encode(&project)
            );
            let query = format!("page={page_no}&pageSize={QC_PAGE_SIZE}");
            match fetch_page::<InspectionDto>(&api, store.as_ref(), &base, &query).await {
                Ok((page, cached)) => {
                    inspections_offline.set(cached);
                    inspection_total.set(page.total);
                    inspections.set(page.items);
                    // A page past the end is empty and silently hides the register.
                    // Clamping re-runs this effect once at the last real page
                    // (append-only QC facts never shrink total, so it converges).
                    let last = last_page(page.total);
                    if page_no > last {
                        inspection_page.set(last);
                    }
                }
                // Only a transport failure may show the last page read on this
                // machine. A 403 is the server speaking; covering it with
                // yesterday's rows would hide a withdrawn permission.
                Err(error) if error.is_offline() => {
                    inspections_offline.set(true);
                    on_error.call(format!(
                        "Offline — no cached QC page on this computer. {error}"
                    ));
                }
                Err(error) => {
                    inspections_offline.set(false);
                    on_error.call(error.to_string());
                }
            }
        });
    });

    let loader_api = api_value.clone();
    let loader_store = store_value.clone();
    let loader_project = project();
    use_effect(move || {
        let _tick = reload();
        let page_no = hold_page();
        let api = loader_api.clone();
        let store = loader_store.clone();
        let project = loader_project.clone();
        let on_error = on_error;
        spawn(async move {
            let base = format!(
                "/api/v1/projects/{}/qc/holds",
                urlencoding::encode(&project)
            );
            let query = format!("page={page_no}&pageSize={QC_PAGE_SIZE}");
            match fetch_page::<HoldDto>(&api, store.as_ref(), &base, &query).await {
                Ok((page, cached)) => {
                    holds_offline.set(cached);
                    hold_total.set(page.total);
                    holds.set(page.items);
                    let last = last_page(page.total);
                    if page_no > last {
                        hold_page.set(last);
                    }
                }
                Err(error) if error.is_offline() => {
                    holds_offline.set(true);
                    on_error.call(format!(
                        "Offline — no cached hold page on this computer. {error}"
                    ));
                }
                Err(error) => {
                    holds_offline.set(false);
                    on_error.call(error.to_string());
                }
            }
        });
    });

    // This effect tracks the SELECTED attempt, not a snapshot of it. The old code
    // captured `selected_row` at render time, so it only ever saw the selection
    // that existed when the screen mounted: picking another attempt never
    // reloaded its defects/summary, and clearing the selection left the previous
    // attempt's evidence on screen. Reading `selected` and `inspections` here
    // subscribes to both — choosing a row, paging and every post-write reload
    // re-run the fetch, so the evidence always belongs to the row on screen.
    let effect_project = project();
    let effect_api = api_value.clone();
    use_effect(move || {
        let project = effect_project.clone();
        // `selected()` and `inspections.read()` are read HERE, inside the effect
        // body, so the effect subscribes to both signals. Re-running is what makes
        // choosing another attempt (or a post-write reload) refetch its evidence.
        let selection = selected();
        let row =
            selection.and_then(|id| inspections.read().iter().find(|row| row.id == id).cloned());
        let Some(row) = row else {
            // Nothing selected (or the selected row is not on the current page):
            // clear rather than keep showing another joint's defects and summary.
            if evidence_for.peek().is_some() {
                defects.set(Vec::new());
                summary.set(None);
                evidence_for.set(None);
            }
            return;
        };
        if evidence_for.peek().as_ref() != Some(&row.id) {
            // The previously fetched evidence belongs to a different attempt; drop
            // it now so the panel never shows one joint's defects under another's
            // heading while the new fetch is in flight.
            defects.set(Vec::new());
            summary.set(None);
            evidence_for.set(Some(row.id));
        }
        let api = effect_api.clone();
        let project = project.clone();
        spawn(async move {
            // A slower fetch for a row the user has already left must not write
            // its evidence over the row now selected.
            match api.qc_defects(&project, row.id).await {
                Ok(rows) => {
                    if selected.peek().as_ref() == Some(&row.id) {
                        defects.set(rows);
                    }
                }
                Err(error) => on_error.call(error.to_string()),
            }
            match api
                .joint_qc_summary(&project, &row.weld_map_drawing_no, &row.joint_no)
                .await
            {
                Ok(value) => {
                    if selected.peek().as_ref() == Some(&row.id) {
                        summary.set(Some(value));
                    }
                }
                Err(error) => on_error.call(error.to_string()),
            }
        });
    });

    // The job card must name its own target. Reading the drawing/joint fields of
    // the inspection form is how a prepared job used to pick up a half-typed
    // joint and send Some("") — the selected attempt is the only honest source.
    let job_target = selected_row.clone();
    let job_ready = job_target.as_ref().is_some_and(|target| {
        !target.weld_map_drawing_no.trim().is_empty() && !target.joint_no.trim().is_empty()
    });
    // The joint a defect or repair belongs to is the one on the SELECTED attempt,
    // never the New inspection form's type-ahead fields: a shared key made two
    // joints share one queue slot, so a blocked write on one stopped the other.

    // --- The two read-only sheets: rows, windows and keyboards -------------
    let inspection_rows = inspection_sheet_rows(&inspection_list);
    let hold_rows = hold_sheet_rows(&hold_list, user_id);

    // Only the rows the viewport can show are rendered (grid::row_window). A
    // memo keeps a scroll that stays inside the same rows from repainting the
    // sheet, which is what makes a 200-attempt page cheap.
    let inspection_window = use_memo(move || {
        grid::row_window(
            inspection_scroll_top(),
            inspection_viewport_h(),
            inspections.read().len(),
            grid::ROW_HEIGHT,
            grid::ROW_OVERSCAN,
        )
    });
    let hold_window = use_memo(move || {
        grid::row_window(
            hold_scroll_top(),
            hold_viewport_h(),
            holds.read().len(),
            grid::ROW_HEIGHT,
            grid::ROW_OVERSCAN,
        )
    });

    // A page change can drop the row a cursor or a Shift+click corner points at.
    // Keeping the key would make every later arrow key silently do nothing.
    use_effect(move || {
        let active = inspection_active();
        let anchor = inspection_anchor();
        let ids: Vec<String> = inspections
            .read()
            .iter()
            .map(|row| inspection_key(row.id))
            .collect();
        if let Some(cell) = active
            && !ids.contains(&cell.row)
        {
            inspection_active.set(None);
        }
        if let Some(corner) = anchor
            && !ids.contains(&corner.row)
        {
            inspection_anchor.set(None);
        }
    });
    use_effect(move || {
        let active = hold_active();
        let anchor = hold_anchor();
        let ids: Vec<String> = holds.read().iter().map(|row| hold_key(row.id)).collect();
        if let Some(cell) = active
            && !ids.contains(&cell.row)
        {
            hold_active.set(None);
        }
        if let Some(corner) = anchor
            && !ids.contains(&corner.row)
        {
            hold_anchor.set(None);
        }
    });

    // The Release column is outside the keyboard catalogue: a write must not be
    // one keystroke away, so the cursor never lands on it.
    let hold_selectable = &HOLD_SHEET_COLUMNS[..HOLD_SHEET_COLUMNS.len() - 1];

    // One keyboard owner per sheet. The selected cell keeps focus (its input is
    // the only focused element), so moving does not rebuild a handler per cell.
    let inspection_keyboard = EventHandler::new({
        let rows = inspection_rows.clone();
        let mut active = inspection_active;
        let mut anchor = inspection_anchor;
        let mut form = attempt_form;
        move |event: KeyboardEvent| {
            if event.modifiers().alt() || event.modifiers().meta() {
                return;
            }
            let key = event.key();
            let Some(cell) = active() else {
                if starts_selection(&key) {
                    event.prevent_default();
                    if let Some(first) =
                        grid::active_at(&rows, &INSPECTION_SHEET_COLUMNS, 0, 0, false)
                    {
                        active.set(Some(first));
                    }
                }
                return;
            };
            match sheet_nav(
                &rows,
                &INSPECTION_SHEET_COLUMNS,
                &cell,
                &key,
                event.modifiers().ctrl(),
                event.modifiers().shift(),
            ) {
                SheetNav::Ignore => {}
                SheetNav::Move(next) => {
                    event.prevent_default();
                    if let Some(next) = next {
                        active.set(Some(next));
                    }
                }
                SheetNav::Copy => {
                    event.prevent_default();
                    // A single cell has no range; use the cell itself as both
                    // corners so copy works without a Shift+click.
                    let corner = anchor().unwrap_or(CellRef {
                        row: cell.row.clone(),
                        key: cell.key.clone(),
                    });
                    grid::copy_selection(
                        &rows,
                        &INSPECTION_SHEET_COLUMNS,
                        &corner,
                        &cell,
                        on_error,
                        on_notice,
                    );
                }
                SheetNav::Clear => {
                    event.prevent_default();
                    active.set(None);
                    anchor.set(None);
                }
                SheetNav::Activate => {
                    event.prevent_default();
                    if let Some(row) = rows.iter().find(|row| grid::row_key(row) == cell.row) {
                        form.select(row);
                    }
                }
            }
        }
    });

    let hold_keyboard = EventHandler::new({
        let rows = hold_rows.clone();
        let mut active = hold_active;
        let mut anchor = hold_anchor;
        move |event: KeyboardEvent| {
            if event.modifiers().alt() || event.modifiers().meta() {
                return;
            }
            let key = event.key();
            let Some(cell) = active() else {
                if starts_selection(&key) {
                    event.prevent_default();
                    if let Some(first) = grid::active_at(&rows, hold_selectable, 0, 0, false) {
                        active.set(Some(first));
                    }
                }
                return;
            };
            match sheet_nav(
                &rows,
                hold_selectable,
                &cell,
                &key,
                event.modifiers().ctrl(),
                event.modifiers().shift(),
            ) {
                SheetNav::Ignore => {}
                SheetNav::Move(next) => {
                    event.prevent_default();
                    if let Some(next) = next {
                        active.set(Some(next));
                    }
                }
                SheetNav::Copy => {
                    event.prevent_default();
                    let corner = anchor().unwrap_or(CellRef {
                        row: cell.row.clone(),
                        key: cell.key.clone(),
                    });
                    grid::copy_selection(
                        &rows,
                        hold_selectable,
                        &corner,
                        &cell,
                        on_error,
                        on_notice,
                    );
                }
                SheetNav::Clear => {
                    event.prevent_default();
                    active.set(None);
                    anchor.set(None);
                }
                // Enter never releases a hold: the Release button is the only
                // way to write one, so a keystroke cannot close a hold.
                SheetNav::Activate => event.prevent_default(),
            }
        }
    });

    let inspection_active_now = inspection_active();
    let hold_active_now = hold_active();
    let (inspection_window_start, inspection_window_end) = window_with_active(
        inspection_window(),
        &inspection_rows,
        inspection_active_now.as_ref(),
    );
    let (hold_window_start, hold_window_end) =
        window_with_active(hold_window(), &hold_rows, hold_active_now.as_ref());

    let inspection_view = SheetView {
        active_cell: inspection_active_now,
        active: inspection_active,
        anchor: inspection_anchor,
        draft,
        scroll_top: inspection_scroll_top,
        viewport_h: inspection_viewport_h,
        window_start: inspection_window_start,
        window_end: inspection_window_end,
    };
    let hold_view = SheetView {
        active_cell: hold_active_now,
        active: hold_active,
        anchor: hold_anchor,
        draft,
        scroll_top: hold_scroll_top,
        viewport_h: hold_viewport_h,
        window_start: hold_window_start,
        window_end: hold_window_end,
    };

    // Enter and double-click both select an attempt; the old Select button did
    // the same work, so it lives here once instead of in two handlers.
    let activate_attempt = EventHandler::new(move |row_key: String| {
        let found = inspections
            .read()
            .iter()
            .find(|row| inspection_key(row.id) == row_key)
            .map(InspectionSheetRow::from_dto);
        let Some(row) = found else {
            return;
        };
        let mut form = attempt_form;
        form.select(&row);
    });
    // A release is a real write: it names the hold it closes, so a retry can
    // never release a second one.
    let release_hold = EventHandler::new(move |row_key: String| {
        let Some(hold_id) = holds
            .read()
            .iter()
            .find(|hold| hold_key(hold.id) == row_key)
            .map(|hold| hold.id)
        else {
            return;
        };
        let request = ReleaseHoldRequest {
            hold_id,
            reason: Some("Released from the desktop".into()),
        };
        enqueue(
            api.read().clone(),
            store.read().clone(),
            PendingQcWrite::release(project(), request),
            on_error,
            reload,
        );
    });

    let inspection_actions: SheetActions<InspectionSheetRow> = SheetActions {
        on_keydown: inspection_keyboard,
        on_row_activate: activate_attempt,
        cell_action: None,
    };
    let hold_actions: SheetActions<HoldSheetRow> = SheetActions {
        on_keydown: hold_keyboard,
        on_row_activate: EventHandler::default(),
        cell_action: Some(SheetAction {
            key: "release",
            enabled: |row: &HoldSheetRow| row.can_release,
            on_click: release_hold,
        }),
    };

    rsx! {
        div { class: "page",
            crate::ui::PageHead {
                title: "QC".to_string(),
                sub: Some(format!("{project_code} · inspections, defects, repairs and holds")),
                on_pop_out,
                button {
                class: "btn",
                "aria-label": "Refresh",
                title: "Refresh",
                onclick: move |_| reload += 1,
                crate::ui::Icon { name: "refresh-cw".to_string() }
            }
                // The endpoint takes xlsx|pdf|docx, but the screen had no control:
                // `report_format` was always the literal "xlsx", so the other two
                // formats existed on the server and nowhere in the app. The button
                // repeats the chosen format, so the dropdown is never a mystery box.
                div { class: "field", style: "width: 110px", title: "Report format",
                    crate::ui::Select {
                        value: report_format(),
                        options: QC_REPORT_FORMATS
                            .iter()
                            .map(|format| (format.to_string(), format.to_uppercase()))
                            .collect(),
                        on_change: move |next: String| report_format.set(next),
                    }
                }
                button { class: "btn primary", disabled: transferring(), onclick:move|_|{
                    if transferring() {
                        return;
                    }
                    transferring.set(true);
                    let path=format!("/api/v1/projects/{}/qc/report?format={}",urlencoding::encode(&project()),urlencoding::encode(&report_format()));
                    crate::files::save_download(
                        api.read().clone(),
                        path,
                        export_folder,
                        transferring,
                        on_notice,
                        on_error,
                    );
                }, if transferring() { "Exporting…" } else { "Download QC report ({report_format().to_uppercase()})" } }
            }

            if inspections_offline() || holds_offline() {
                div { class: "banner", role: "status",
                    span { class: "dot", "aria-hidden": "true" }
                    span { "No server connection: this is the last QC page read on this computer." }
                    span { class: "spacer" }
                    button { class: "btn ghost sm", onclick: move |_| reload += 1, "Try again" }
                }
            }

            if let Some(value)=summary_value.clone() {
                // The summary is the answer to "can this job be signed off", so it
                // is a banner rather than a sentence buried under the title.
                div { class: "banner blocked", role: "status",
                    span { class: "dot", "aria-hidden": "true" }
                    span { "{value.weld_map_drawing_no}/{value.joint_no}" }
                    span {
                        if value.complete { "QC complete" } else { "QC incomplete" }
                    }
                    span { class: "spacer" }
                    span {
                        if value.has_unresolved_reject_or_repair {
                            "Unresolved rejection or repair"
                        } else {
                            "No unresolved rejection or repair"
                        }
                    }
                    if value.methods.iter().any(|method| method.pending) {
                        span { "Awaiting a result" }
                    }
                    span { "Open holds: {value.open_hold_count}" }
                }
            }

        div { class: "grid2",
            div { class: "card",
                header { h2 { "QC import / export" } }
                div { class: "card-body", style: "display:flex;flex-direction:column;gap:8px",
                    crate::ui::FileZone {
                        label: "Choose an inspections workbook".to_string(),
                        hint: "Excel .xlsx. Import is online-only and all-or-nothing; a refusal names every broken row by its Excel line number.".to_string(),
                        accept: ".xlsx".to_string(),
                        disabled: transferring(),
                        on_files: move |files: Vec<dioxus::html::FileData>| import_qc(files, ImportQcContext {
                            api: api.read().clone(),
                            store: store.read().clone(),
                            project: project(),
                            transfer,
                            on_notice,
                            on_error,
                            reload,
                        }),
                    }
                    div { class: "filters",
                        button { class: "btn", disabled: transferring(), onclick:move|_|{
                            if transferring() {
                                return;
                            }
                            transferring.set(true);
                            let path=format!("/api/v1/projects/{}/qc/inspections:export?template=true",urlencoding::encode(&project()));
                            crate::files::save_download(
                                api.read().clone(),
                                path,
                                export_folder,
                                transferring,
                                on_notice,
                                on_error,
                            );
                        }, if transferring() { "Exporting…" } else { "Download template" } }
                        button { class: "btn", disabled: transferring(), onclick:move|_|{
                            if transferring() {
                                return;
                            }
                            transferring.set(true);
                            let path=format!("/api/v1/projects/{}/qc/inspections:export",urlencoding::encode(&project()));
                            crate::files::save_download(
                                api.read().clone(),
                                path,
                                export_folder,
                                transferring,
                                on_notice,
                                on_error,
                            );
                        }, if transferring() { "Exporting…" } else { "Export register" } }
                    }
                }
            }
            div { class: "card",
                header { h2 { "New inspection" } }
                div { class: "card-body", style: "display:flex;flex-direction:column;gap:8px",
                    div { class: "field", label { "Drawing" }
                        input { class: "inp", value:"{drawing}", oninput:move|e|drawing.set(e.value()) }
                        if let Some(message)=inspection_form_errors.get("weldMapDrawingNo") {
                            p { class: "field-error", "{message}" }
                        }
                    }
                    div { class: "field", label { "Joint" }
                        input { class: "inp", value:"{joint}", oninput:move|e|joint.set(e.value()) }
                        if let Some(message)=inspection_form_errors.get("jointNo") {
                            p { class: "field-error", "{message}" }
                        }
                    }
                    div { class: "field", label { "Request date" }
                        crate::ui::DateField {
                            value: request_date(),
                            on_change: move |next: String| request_date.set(next),
                        }
                        if let Some(message)=inspection_form_errors.get("requestDate") {
                            p { class: "field-error", "{message}" }
                        }
                    }
                    div { class: "field", label { "Method" }
                        crate::ui::Select {
                            value: format!("{:?}", method()),
                            options: InspectionMethod::ALL
                                .iter()
                                .map(|option| (format!("{option:?}"), option.label().to_string()))
                                .collect(),
                            on_change: move |next: String| method.set(parse_method(&next)),
                        }
                    }
                    div { class: "field", label { "Re-exam of repair id (optional)" }
                        input {
                            class: "inp",
                            placeholder: "Repair id",
                            value: "{reexam_repair}",
                            oninput: move |e| reexam_repair.set(e.value()),
                        }
                        if let Some(message)=inspection_form_errors.get("reexamRepairId") {
                            p { class: "field-error", "{message}" }
                        }
                        p { class: "page-sub",
                            "Leave empty for a first attempt. A re-exam must name the repair id, the same joint, "
                            "the method the repair requires, and a request date on or after the repair date."
                        }
                    }
                    button { class: "btn primary", onclick:move|_|{
                        let draft = match draft_inspection(&drawing(),&joint(),&request_date(),&reexam_repair()) {
                            Ok(draft) => {
                                inspection_errors.set(BTreeMap::new());
                                draft
                            }
                            Err(errors) => {
                                inspection_errors.set(errors);
                                return;
                            }
                        };
                        let request=CreateInspectionRequest{
                            weld_map_drawing_no:draft.drawing,joint_no:draft.joint,
                            method:method(),request_date:draft.request_date,
                            request_no:None,inspector:None,coverage_percent:None,
                            reexam_repair_id:draft.reexam_repair_id,notes:None,
                        };
                        enqueue(api.read().clone(),store.read().clone(),PendingQcWrite::inspection(project(),request),on_error,reload);
                    }, "Queue inspection" }
                }
            }
        }

        div { class: "card dc-grid-card",
            header {
                h2 { "Inspection attempts" }
                // The Select button is gone: row activation is the way in now,
                // and the sheet says so instead of leaving it to be guessed.
                span { class: "hint", "Enter or double-click a row to select the attempt" }
            }
            { sheet_scroll(
                &inspection_rows,
                &INSPECTION_SHEET_COLUMNS,
                inspection_frozen,
                |row: &InspectionSheetRow, column: &str| row.tone(column),
                &inspection_view,
                inspection_actions,
            ) }
            div { class: "filters", style:"justify-content:space-between;align-items:center;padding:8px 12px",
                span { class: "page-sub",
                    "Showing {inspection_shown} of {inspection_count} inspections · page {inspection_page_no}"
                    if inspection_count > QC_PAGE_SIZE {
                        " · older attempts are on the next page"
                    }
                }
                div { class: "filters",
                    button { class: "btn sm", disabled: inspection_page_no <= 1, onclick: move |_| {
                        inspection_active.set(None);
                        inspection_anchor.set(None);
                        inspection_page -= 1;
                    }, "Previous" }
                    button { class: "btn sm", disabled: inspection_page_no * QC_PAGE_SIZE >= inspection_count, onclick: move |_| {
                        inspection_active.set(None);
                        inspection_anchor.set(None);
                        inspection_page += 1;
                    }, "Next" }
                }
            }
        }

        if let Some(row)=selected_row.clone() {
            div { class: "card",
                div { class: "card-body",
                h3 { "Selected attempt #{row.id} — {row.weld_map_drawing_no}/{row.joint_no}" }
                div { class: "filters",
                    span { class: "page-sub", "Current result:" }
                    crate::ui::Pill {
                        tone: result_tone(row.result).to_string(),
                        label: result_label(row.result).to_string(),
                    }
                    // Without a way to clear the selection the evidence panel can
                    // only ever move sideways: the effect's clear branch would be
                    // unreachable, and the card would keep describing a joint after
                    // the user is done with it. Pushed to the far edge so it reads
                    // as an action on the card, not as part of the status.
                    button {
                        class: "btn ghost sm",
                        style: "margin-left: auto",
                        onclick: move |_| {
                            let mut form = attempt_form;
                            form.clear();
                        },
                        "Clear selection"
                    }
                }
                if let Some(id)=row.repair_id {
                    div { class: "filters",
                        span { class: "page-sub", "Repair #{id} was opened from this attempt." }
                        button { class: "btn sm", onclick:{
                            let drawing_value = row.weld_map_drawing_no.clone();
                            let joint_value = row.joint_no.clone();
                            move|_|{
                                reexam_repair.set(id.to_string());
                                drawing.set(drawing_value.clone());
                                joint.set(joint_value.clone());
                            }
                        }, "Use as re-exam repair" }
                    }
                }
                if row.result == InspectionResult::Pending {
                    div { style:"display:grid;grid-template-columns:repeat(3,1fr);gap:8px;",
                        input { class: "inp", placeholder:"Report no",value:"{report}",oninput:move|e|report.set(e.value()) }
                        input { class: "inp", placeholder:"Standard",value:"{standard}",oninput:move|e|standard.set(e.value()) }
                        input { class: "inp", placeholder:"Clause",value:"{clause}",oninput:move|e|clause.set(e.value()) }
                    }
                    div { class: "field", label { "Inspection date" }
                        crate::ui::DateField {
                            value: result_date(),
                            on_change: move |next: String| result_date.set(next),
                        }
                        if let Some(message)=result_date_error() {
                            p { class: "field-error", "{message}" }
                        }
                    }
                    div { class: "field", label { "Verdict" }
                        crate::ui::Select {
                            value: format!("{:?}", verdict()),
                            options: vec![
                                ("Accept".to_string(), "Accept".to_string()),
                                ("Reject".to_string(), "Reject".to_string()),
                                ("Repair".to_string(), "Repair".to_string()),
                                ("Rework".to_string(), "Rework".to_string()),
                            ],
                            on_change: move |next: String| verdict.set(parse_result(&next)),
                        }
                    }
                    button { class: "btn", onclick:move|_|{
                        let Some(date) = parse_date(&result_date()) else {
                            // No today() fallback: the inspection date is evidence,
                            // and a silent "today" would date work that did not
                            // happen when the record claims it did.
                            result_date_error.set(Some("Enter the inspection date as YYYY-MM-DD.".into()));
                            return;
                        };
                        result_date_error.set(None);
                        let request=RecordInspectionResultRequest{
                            inspection_id:row.id,inspection_date:date,report_no:nonempty(&report()),
                            acceptance_standard:nonempty(&standard()),acceptance_clause:nonempty(&clause()),
                            result:verdict(),inspector:None,notes:None,
                        };
                        enqueue(api.read().clone(),store.read().clone(),PendingQcWrite::result(project(),request),on_error,reload);
                    }, "Queue result" }
                } else {
                    div { class: "page-sub", style: "margin-top:12px",
                        "Record a result first: defects attach to an inspection result."
                    }
                }
                if row.result != InspectionResult::Pending {
                    div { style:"margin-top:12px;",
                        h4 { "Defects" }
                        if defect_list.is_empty() {
                            p { class: "page-sub", "No defects recorded for this result." }
                        }
                        for defect in defect_list.iter() {
                            div { key:"{defect.id}",
                                p { "{defect.defect_type} at {defect.location}" }
                                if defect.length.is_some() || defect.unit.is_some() || defect.notes.is_some() {
                                    p { class: "page-sub",
                                        if let Some(length) = defect.length {
                                            "Length: {length}"
                                        }
                                        if let Some(unit) = defect.unit.clone() {
                                            " {unit}"
                                        }
                                        if let Some(notes) = defect.notes.clone() {
                                            " · {notes}"
                                        }
                                    }
                                }
                            }
                        }
                        if !defect_errors().is_empty() {
                            ul { class: "field-error",
                                for (field, message) in defect_errors().iter() {
                                    li { key: "{field}", "{field}: {message}" }
                                }
                            }
                        }
                        input { class: "inp", placeholder:"Defect type",value:"{defect_type}",oninput:move|e|defect_type.set(e.value()) }
                        input { class: "inp", placeholder:"Location",value:"{defect_location}",oninput:move|e|defect_location.set(e.value()) }
                        input { class: "inp", placeholder:"Length",value:"{defect_length}",oninput:move|e|defect_length.set(e.value()) }
                        input { class: "inp", placeholder:"Unit",value:"{defect_unit}",oninput:move|e|defect_unit.set(e.value()) }
                        button { class: "btn", onclick:{
                            let drawing_value = row.weld_map_drawing_no.clone();
                            let joint_value = row.joint_no.clone();
                            let inspection_id = row.id;
                            move|_|{
                                let draft = match draft_defect(&defect_type(), &defect_location(), &defect_length(), &defect_unit()) {
                                    Ok(draft) => {
                                        defect_errors.set(BTreeMap::new());
                                        draft
                                    }
                                    Err(errors) => {
                                        defect_errors.set(errors);
                                        return;
                                    }
                                };
                                let request=AddDefectRequest{inspection_id,defect_type:draft.defect_type,location:draft.location,size:None,length:draft.length,unit:draft.unit,notes:None};
                                // The resource key follows the SELECTED attempt's joint,
                                // not the New inspection form: two joints must not share
                                // a queue slot, or one blocked write stops the other.
                                let write=PendingQcWrite::defect(project(),drawing_value.clone(),joint_value.clone(),request);
                                enqueue(api.read().clone(),store.read().clone(),write,on_error,reload);
                            }
                        }, "Queue defect" }
                    }
                }
                if matches!(row.result,InspectionResult::Reject|InspectionResult::Repair|InspectionResult::Rework) {
                    div { style:"margin-top:12px;",
                        h4 { "Repair" }
                    div { style:"display:grid;grid-template-columns:repeat(3,1fr);gap:8px;",
                        div { class: "field", label { "Repair date" }
                            crate::ui::DateField {
                                value: repair_date(),
                                on_change: move |next: String| repair_date.set(next),
                            }
                        }
                            div { class: "field", label { "Required re-exam method" }
                                crate::ui::Select {
                                    value: format!("{:?}", repair_method()),
                                    options: InspectionMethod::ALL
                                        .iter()
                                        .map(|option| (format!("{option:?}"), option.label().to_string()))
                                        .collect(),
                                    on_change: move |next: String| repair_method.set(parse_method(&next)),
                                }
                            }
                            input { class: "inp", placeholder:"Welder id",value:"{repair_welder}",oninput:move|e|repair_welder.set(e.value()) }
                            input { class: "inp", placeholder:"WPS revision id",value:"{repair_wps}",oninput:move|e|repair_wps.set(e.value()) }
                            input { class: "inp", placeholder:"Certificate id",value:"{repair_certificate}",oninput:move|e|repair_certificate.set(e.value()) }
                            input { class: "inp", placeholder:"Process",value:"{repair_process}",oninput:move|e|repair_process.set(e.value()) }
                            input { class: "inp", placeholder:"Position",value:"{repair_position}",oninput:move|e|repair_position.set(e.value()) }
                            input { class: "inp", placeholder:"Base material",value:"{repair_material}",oninput:move|e|repair_material.set(e.value()) }
                            input { class: "inp", placeholder:"Thickness",value:"{repair_thickness}",oninput:move|e|repair_thickness.set(e.value()) }
                            input { class: "inp", placeholder:"Outside diameter",value:"{repair_od}",oninput:move|e|repair_od.set(e.value()) }
                            input { class: "inp", placeholder:"Backing",value:"{repair_backing}",oninput:move|e|repair_backing.set(e.value()) }
                        }
                        p { "The certificate/WPS must carry a process, a position, a material, thickness/OD and a valid date. The server refuses a repair without them." }
                        p { class: "page-sub",
                            "The required re-exam method is the method the re-exam request must use. It is not forced "
                            "to the method that failed — pick what the repair actually requires."
                        }
                        input { class: "inp", placeholder:"Repair id (once created)",value:"{repair_id}",oninput:move|e|repair_id.set(e.value()) }
                        label {
                            input { r#type:"checkbox",checked:use_joint_requirements(),onchange:move|e|use_joint_requirements.set(e.checked()) }
                            " Take the requirements from the current weld map (process, material, thickness, OD)"
                        }
                        if !repair_form_errors.is_empty() {
                            ul { class: "field-error",
                                for (field, message) in repair_form_errors.iter() {
                                    li { key:"{field}", "{field}: {message}" }
                                }
                            }
                        }
                        button { class: "btn", onclick:{
                            let drawing_value = row.weld_map_drawing_no.clone();
                            let joint_value = row.joint_no.clone();
                            let inspection_id = row.id;
                            move|_|{
                                let draft = match draft_repair(&repair_date(),&repair_welder(),&repair_wps(),&repair_certificate(),&repair_thickness(),&repair_od()) {
                                    Ok(draft) => {
                                        repair_errors.set(BTreeMap::new());
                                        draft
                                    }
                                    Err(errors) => {
                                        repair_errors.set(errors);
                                        return;
                                    }
                                };
                                let request=CreateRepairRequest{
                                    inspection_id,repair_date:draft.repair_date,required_reexam_method:repair_method(),
                                    welder_id:draft.welder_id,wps_revision_id:draft.wps_revision_id,certificate_id:draft.certificate_id,
                                    process:nonempty(&repair_process()),position:nonempty(&repair_position()),base_material:nonempty(&repair_material()),
                                    thickness:draft.thickness,outside_diameter:draft.outside_diameter,backing:nonempty(&repair_backing()),notes:None,
                                };
                                // The queue key names the joint on the SELECTED attempt, not
                                // the New inspection form's type-ahead fields.
                                let write=PendingQcWrite::repair(project(),drawing_value.clone(),joint_value.clone(),request);
                                enqueue(api.read().clone(),store.read().clone(),write,on_error,reload);
                            }
                        }, "Create repair" }
                        button { class: "btn", onclick:move|_|{
                            let id = match optional_id(&repair_id()) {
                                Ok(Some(id)) => id,
                                Ok(None) => {
                                    repair_errors.set(BTreeMap::from([(
                                        "repairId".to_string(),
                                        "Repair id is required for a qualification check.".to_string(),
                                    )]));
                                    return;
                                }
                                Err(message) => {
                                    repair_errors.set(BTreeMap::from([("repairId".to_string(), message.to_string())]));
                                    return;
                                }
                            };
                            let draft = match draft_repair(&repair_date(),&repair_welder(),&repair_wps(),&repair_certificate(),&repair_thickness(),&repair_od()) {
                                Ok(draft) => {
                                    repair_errors.set(BTreeMap::new());
                                    draft
                                }
                                Err(errors) => {
                                    repair_errors.set(errors);
                                    return;
                                }
                            };
                            let request=CheckQualificationRequest{
                                repair_id:id,action_date:draft.repair_date,
                                process:nonempty(&repair_process()),position:nonempty(&repair_position()),base_material:nonempty(&repair_material()),
                                thickness:draft.thickness,outside_diameter:draft.outside_diameter,backing:nonempty(&repair_backing()),
                                use_joint_requirements:use_joint_requirements(),
                            };
                            check_qualification(api.read().clone(),project(),request,qualification,on_error);
                        }, "Check the welder is qualified" }
                        if let Some(value)=qualification() {
                            p { "Kết luận: {value.decision} · Rule {value.rule_version}" }
                            for reason in value.reasons { p { key:"{reason}","{reason}" } }
                        }
                    }
                }
            }
        }
        }

        div { class: "card",
            header { h2 { "QC job approval" } }
            div { class: "card-body", style: "display:flex;flex-direction:column;gap:8px",
                p { class: "page-sub",
                    "Preparing and approving are two different people. The server re-checks all the evidence; "
                    "this screen never signs anything off by itself."
                }
                input {
                    class: "inp",
                    placeholder: "Job note",
                    value: "{job_note}",
                    oninput: move |e| job_note.set(e.value()),
                }
                if let Some(target)=job_target.clone() {
                    p { class: "page-sub",
                        "Target joint: {target.weld_map_drawing_no} / {target.joint_no}"
                    }
                } else {
                    p { class: "page-sub",
                        "Select an inspection attempt first: the job names the joint it is prepared for."
                    }
                }
                div { class: "filters",
                    button {
                        class: "btn",
                        disabled: !job_ready,
                        onclick: move |_| {
                            let Some(target) = job_target.clone() else {
                                on_error.call("Select an inspection attempt before preparing a job.".into());
                                return;
                            };
                            let drawing = target.weld_map_drawing_no.trim();
                            let joint = target.joint_no.trim();
                            if drawing.is_empty() || joint.is_empty() {
                                on_error.call(
                                    "The selected attempt has no joint, so a job cannot name it.".into(),
                                );
                                return;
                            }
                            let request = CreateJobApprovalRequest {
                                target_type: "Joint".into(),
                                spool_code: None,
                                weld_map_drawing_no: Some(drawing.to_string()),
                                joint_no: Some(joint.to_string()),
                                note: nonempty(&job_note()),
                            };
                            enqueue(
                                api.read().clone(),
                                store.read().clone(),
                                PendingQcWrite::job(project(), request),
                                on_error,
                                reload,
                            );
                        },
                        "Prepare the job"
                    }
                    input {
                        class: "inp",
                        style: "max-width: 140px",
                        placeholder: "Job id",
                        value: "{job_id}",
                        oninput: move |e| job_id.set(e.value()),
                    }
                    button {
                        class: "btn",
                        onclick: move |_| {
                            let Ok(id) = job_id().trim().parse::<i64>() else {
                                on_error.call("Job id is required.".into());
                                return;
                            };
                            load_job(api.read().clone(), project(), id, job, on_error);
                        },
                        "View the job"
                    }
                }
                if job().as_ref().is_some_and(|value| value.prepared_by == user_id) {
                    // Maker-checker is a rule, not a suggestion, and the screen says
                    // WHY the button is not there rather than showing it disabled.
                    p { class: "page-sub",
                        "You prepared this job; maker-checker does not allow you to approve it yourself."
                    }
                } else {
                    div { class: "filters",
                        input {
                            class: "inp",
                            placeholder: "Reason for the decision",
                            value: "{decision_note}",
                            oninput: move |e| decision_note.set(e.value()),
                        }
                        button {
                            class: "btn primary",
                            onclick: move |_| {
                                let Ok(id) = job_id().trim().parse::<i64>() else {
                                    on_error.call("Job id is required.".into());
                                    return;
                                };
                                if decision_note().trim().is_empty() {
                                    on_error.call("A decision note is required.".into());
                                    return;
                                }
                                let request = ApproveJobRequest { note: decision_note().trim().into() };
                                enqueue(
                                    api.read().clone(),
                                    store.read().clone(),
                                    PendingQcWrite::approve_job(project(), id, request),
                                    on_error,
                                    reload,
                                );
                            },
                            "Approve the job"
                        }
                    }
                }
                if let Some(value) = job() {
                    div { class: "rows",
                        div { class: "row",
                            div { class: "row-main",
                                // The job number and its state are what identifies
                                // the row; who prepared it is the second line. One
                                // string carrying all three truncates in a half
                                // window and drops the last field first.
                                div { class: "row-name with-pill",
                                    span { class: "row-id", "{value.job_no}" }
                                    crate::ui::Pill {
                                        tone: if value.status == "Approved" { "ok".to_string() } else { "warn".to_string() },
                                        label: value.status.clone(),
                                    }
                                }
                                div { class: "row-meta",
                                    "Prepared by {value.prepared_by_name.clone().unwrap_or_default()}"
                                    if value.status == "Approved" {
                                        " · Approved by {value.approved_by_name.clone().unwrap_or_default()}"
                                    }
                                    if let Some(rule) = value.rule_version.clone() {
                                        " · Rule {rule}"
                                    }
                                }
                            }
                            button {
                                class: "btn sm",
                                disabled: transferring(),
                                onclick: move |_| {
                                    let Ok(id) = job_id().trim().parse::<i64>() else {
                                        on_error.call("Job id is required.".into());
                                        return;
                                    };
                                    if transferring() {
                                        return;
                                    }
                                    transferring.set(true);
                                    let path = format!(
                                        "/api/v1/projects/{}/qc/jobs/{id}:report?format={}",
                                        urlencoding::encode(&project()),
                                        urlencoding::encode(&report_format()),
                                    );
                                    crate::files::save_download(
                                        api.read().clone(),
                                        path,
                                        export_folder,
                                        transferring,
                                        on_notice,
                                        on_error,
                                    );
                                },
                                if transferring() { "Exporting…" } else { "Download the report" }
                            }
                        }
                        for joint in value.snapshot.iter() {
                            div { class: "row", key: "{joint.weld_map_drawing_no}:{joint.joint_no}",
                                div { class: "row-main",
                                    div { class: "row-name", "{joint.weld_map_drawing_no} / {joint.joint_no}" }
                                    div { class: "row-meta",
                                        "{joint.evidence.len()} evidence · "
                                        if joint.complete { "Complete" } else { "Not complete" }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        div { class: "card dc-grid-card",
            header {
                h2 { "Hold events" }
                span { class: "hint", "A hold stops work on a spool until somebody releases it" }
            }
            div { class: "card-body", style: "display:flex;flex-direction:column;gap:8px",
                div { class: "filters",
                    input {
                        class: "inp",
                        placeholder: "Spool code",
                        value: "{hold_spool}",
                        oninput: move |e| hold_spool.set(e.value()),
                    }
                    input {
                        class: "inp",
                        placeholder: "Reason",
                        value: "{hold_reason}",
                        oninput: move |e| hold_reason.set(e.value()),
                    }
                    button {
                        class: "btn danger",
                        onclick: move |_| {
                            let request = SetHoldRequest {
                                target_type: "Spool".into(),
                                spool_code: nonempty(&hold_spool()),
                                weld_map_drawing_no: None,
                                joint_no: None,
                                reason: hold_reason().trim().into(),
                            };
                            enqueue(
                                api.read().clone(),
                                store.read().clone(),
                                PendingQcWrite::hold(project(), request),
                                on_error,
                                reload,
                            );
                        },
                        "Set spool hold"
                    }
                }
                { sheet_scroll(
                    &hold_rows,
                    &HOLD_SHEET_COLUMNS,
                    hold_frozen,
                    |row: &HoldSheetRow, column: &str| row.tone(column),
                    &hold_view,
                    hold_actions,
                ) }
                div { class: "filters", style:"justify-content:space-between;align-items:center;padding:8px 12px",
                    span { class: "page-sub",
                        "Showing {hold_shown} of {hold_count} hold events · page {hold_page_no}"
                        if hold_count > QC_PAGE_SIZE {
                            " · older events are on the next page"
                        }
                    }
                    div { class: "filters",
                        button { class: "btn sm", disabled: hold_page_no <= 1, onclick: move |_| {
                            hold_active.set(None);
                            hold_anchor.set(None);
                            hold_page -= 1;
                        }, "Previous" }
                        button { class: "btn sm", disabled: hold_page_no * QC_PAGE_SIZE >= hold_count, onclick: move |_| {
                            hold_active.set(None);
                            hold_anchor.set(None);
                            hold_page += 1;
                        }, "Next" }
                    }
                }
            }
        }
        }
    }
}

/// Reads one page of a QC list and keeps it under the SAME key the cache
/// invalidation rules drop (`cache_keys::key_for`). A private key such as
/// `"qc:{project}"` never matches the `/api/v1/projects/{code}/qc` prefix that
/// `drain_outbox` drops, so the screen would keep replaying pre-write rows
/// while offline — a failure that looks like "my edit did not save".
///
/// Returns `(page, served_from_cache)`. Only a transport failure falls back:
/// a 403/422 is the server answering, and yesterday's rows must not cover it.
async fn fetch_page<T>(
    api: &WmsApi,
    store: &SqliteStore,
    base: &str,
    query: &str,
) -> Result<(PagedResult<T>, bool), ApiFailure>
where
    T: serde::de::DeserializeOwned + serde::Serialize,
{
    let key = wms_sync::cache_keys::key_for(base, Some(query));
    let path = format!("{base}?{query}");
    let fetched: Result<PagedResult<T>, ApiFailure> = api.get(&path).await;
    match fetched {
        Ok(page) => {
            if let Ok(body) = serde_json::to_vec(&page) {
                let _ = store
                    .cache_put(wms_sync::CachedResponse {
                        resource_key: key,
                        body,
                        fetched_at: chrono::Utc::now(),
                    })
                    .await;
            }
            Ok((page, false))
        }
        Err(error) if error.is_offline() => match store.cache_get(&key).await {
            Ok(Some(cached)) => match serde_json::from_slice(&cached.body) {
                Ok(page) => Ok((page, true)),
                Err(_) => Err(error),
            },
            _ => Err(error),
        },
        Err(error) => Err(error),
    }
}

/// A defect attaches to a completed result, so type and location are evidence
/// identity fields. Validate them before parking a doomed write in the outbox.
#[derive(Debug, Clone, PartialEq)]
struct DefectDraft {
    defect_type: String,
    location: String,
    length: Option<f64>,
    unit: Option<String>,
}

fn draft_defect(
    defect_type: &str,
    location: &str,
    length: &str,
    unit: &str,
) -> Result<DefectDraft, FieldErrors> {
    let mut errors = FieldErrors::new();
    let defect_type = defect_type.trim();
    if defect_type.is_empty() {
        errors.insert("defectType".into(), "A defect type is required.".into());
    }
    let location = location.trim();
    if location.is_empty() {
        errors.insert("location".into(), "A location is required.".into());
    }
    let length = record_measure(&mut errors, "length", optional_measure("Length", length));
    if !errors.is_empty() {
        return Err(errors);
    }
    Ok(DefectDraft {
        defect_type: defect_type.to_string(),
        location: location.to_string(),
        length,
        unit: nonempty(unit),
    })
}

/// A validated inspection form. Built by `draft_inspection`, never by the rsx
/// handler directly, so the same checks back the tests.
#[derive(Debug, Clone, PartialEq)]
struct InspectionDraft {
    drawing: String,
    joint: String,
    request_date: NaiveDate,
    reexam_repair_id: Option<i64>,
}

fn draft_inspection(
    drawing: &str,
    joint: &str,
    request_date: &str,
    reexam_repair_id: &str,
) -> Result<InspectionDraft, FieldErrors> {
    let mut errors = FieldErrors::new();

    let drawing = drawing.trim();
    if drawing.is_empty() {
        errors.insert(
            "weldMapDrawingNo".into(),
            "A drawing number is required.".into(),
        );
    }
    let joint = joint.trim();
    if joint.is_empty() {
        errors.insert("jointNo".into(), "A joint number is required.".into());
    }
    let request_date = match parse_date(request_date) {
        Some(date) => Some(date),
        None => {
            // No today() fallback. A typo must never become an accepted date in
            // an append-only evidence ledger.
            errors.insert(
                "requestDate".into(),
                "Enter the request date as YYYY-MM-DD.".into(),
            );
            None
        }
    };
    let reexam_repair_id = match optional_id(reexam_repair_id) {
        Ok(value) => value,
        Err(message) => {
            errors.insert("reexamRepairId".into(), message.to_string());
            None
        }
    };

    if !errors.is_empty() {
        return Err(errors);
    }
    let Some(request_date) = request_date else {
        return Err(errors);
    };
    Ok(InspectionDraft {
        drawing: drawing.to_string(),
        joint: joint.to_string(),
        request_date,
        reexam_repair_id,
    })
}

/// A validated repair form. The required re-exam method is NOT derived from the
/// inspected row: the repair decides what the re-exam must be, and the server
/// rejects a re-exam whose method differs.
#[derive(Debug, Clone, PartialEq)]
struct RepairDraft {
    repair_date: NaiveDate,
    welder_id: Option<i64>,
    wps_revision_id: Option<i64>,
    certificate_id: Option<i64>,
    thickness: Option<f64>,
    outside_diameter: Option<f64>,
}

fn draft_repair(
    repair_date: &str,
    welder_id: &str,
    wps_revision_id: &str,
    certificate_id: &str,
    thickness: &str,
    outside_diameter: &str,
) -> Result<RepairDraft, FieldErrors> {
    let mut errors = FieldErrors::new();

    let repair_date = match parse_date(repair_date) {
        Some(date) => Some(date),
        None => {
            errors.insert(
                "repairDate".into(),
                "Enter the repair date as YYYY-MM-DD.".into(),
            );
            None
        }
    };
    let welder_id = record_id(&mut errors, "welderId", optional_id(welder_id));
    let wps_revision_id = record_id(&mut errors, "wpsRevisionId", optional_id(wps_revision_id));
    let certificate_id = record_id(&mut errors, "certificateId", optional_id(certificate_id));
    let thickness = record_measure(
        &mut errors,
        "thickness",
        optional_measure("Thickness", thickness),
    );
    let outside_diameter = record_measure(
        &mut errors,
        "outsideDiameter",
        optional_measure("Outside diameter", outside_diameter),
    );

    if !errors.is_empty() {
        return Err(errors);
    }
    let Some(repair_date) = repair_date else {
        return Err(errors);
    };
    Ok(RepairDraft {
        repair_date,
        welder_id,
        wps_revision_id,
        certificate_id,
        thickness,
        outside_diameter,
    })
}

fn record_id(
    errors: &mut FieldErrors,
    field: &str,
    result: Result<Option<i64>, &'static str>,
) -> Option<i64> {
    match result {
        Ok(value) => value,
        Err(message) => {
            errors.insert(field.to_string(), message.to_string());
            None
        }
    }
}

fn record_measure(
    errors: &mut FieldErrors,
    field: &str,
    result: Result<Option<f64>, String>,
) -> Option<f64> {
    match result {
        Ok(value) => value,
        Err(message) => {
            errors.insert(field.to_string(), message);
            None
        }
    }
}

/// Empty means "not supplied"; anything else must be a positive whole number.
/// A silently dropped id (the old `.parse().ok()`) loses the welder or a repair
/// link without a word.
fn optional_id(value: &str) -> Result<Option<i64>, &'static str> {
    let value = value.trim();
    if value.is_empty() {
        return Ok(None);
    }
    match value.parse::<i64>() {
        Ok(id) if id > 0 => Ok(Some(id)),
        _ => Err("Use a whole number greater than zero."),
    }
}

fn optional_measure(label: &str, value: &str) -> Result<Option<f64>, String> {
    let value = value.trim();
    if value.is_empty() {
        return Ok(None);
    }
    match value.parse::<f64>() {
        Ok(number) if number.is_finite() && number >= 0.0 => Ok(Some(number)),
        _ => Err(format!("{label} must be a number that is zero or greater.")),
    }
}

fn enqueue(
    api: Arc<WmsApi>,
    store: Arc<SqliteStore>,
    write: Result<PendingQcWrite, serde_json::Error>,
    on_error: EventHandler<String>,
    mut reload: Signal<u32>,
) {
    spawn(async move {
        match write {
            Ok(write) => {
                if let Err(error) = store.enqueue(api.stamp_entry(write.to_entry())).await {
                    on_error.call(error.to_string());
                }
                if let Err(error) = api.drain_outbox(store.as_ref()).await {
                    on_error.call(error.to_string());
                }
            }
            Err(error) => on_error.call(error.to_string()),
        }
        // Reload even on failure: a queued-but-unsent write still changed the
        // outbox, and a rejected one left the list as the server sees it.
        reload += 1;
    });
}

struct ImportQcContext {
    api: Arc<WmsApi>,
    store: Arc<SqliteStore>,
    project: String,
    transfer: TransferState,
    on_notice: EventHandler<String>,
    on_error: EventHandler<String>,
    reload: Signal<u32>,
}

fn import_qc(files: Vec<dioxus::html::FileData>, mut context: ImportQcContext) {
    if (context.transfer.busy)() {
        return;
    }
    context.transfer.busy.set(true);
    spawn(async move {
        let Some(file) = files.into_iter().next() else {
            context.transfer.busy.set(false);
            return;
        };
        let path = format!(
            "/api/v1/projects/{}/qc/inspections:import",
            urlencoding::encode(&context.project)
        );
        let imported = match file.read_bytes().await {
            Ok(bytes) => {
                context
                    .api
                    .import_file(context.store.as_ref(), &path, &file.name(), bytes.to_vec())
                    .await
            }
            Err(error) => Err(ApiFailure::Invalid(error.to_string())),
        };
        context.transfer.busy.set(false);
        // An import that worked is a NOTICE: route it through `on_error`
        // and a green "12 rows imported" arrives as a red banner.
        match imported {
            Ok(report) => context.on_notice.call(format!(
                "QC import: {} rows, {} created, {} updated.",
                report.row_count, report.created, report.updated
            )),
            Err(error) => context.on_error.call(error.to_string()),
        }
        context.reload += 1;
    });
}

fn check_qualification(
    api: Arc<WmsApi>,
    project: String,
    request: CheckQualificationRequest,
    mut qualification: Signal<Option<QualificationDto>>,
    on_error: EventHandler<String>,
) {
    spawn(async move {
        match api
            .qc_repair_qualification(&project, request.repair_id, &request)
            .await
        {
            Ok(value) => qualification.set(Some(value)),
            Err(error) => on_error.call(error.to_string()),
        }
    });
}

fn load_job(
    api: Arc<WmsApi>,
    project: String,
    job_id: i64,
    mut job: Signal<Option<JobApprovalDto>>,
    on_error: EventHandler<String>,
) {
    spawn(async move {
        match api.qc_job(&project, job_id).await {
            Ok(value) => job.set(Some(value)),
            Err(error) => on_error.call(error.to_string()),
        }
    });
}

/// The date a new inspection is given. A QC date is evidence written on a form
/// at the site, so it is the calendar date of the clock in front of the person —
/// `Utc::now()` would date work done at 07:00 in UTC+7 as the previous day.
fn today() -> String {
    crate::today::local_today_text()
}

fn parse_date(value: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(value, "%Y-%m-%d").ok()
}

fn parse_method(value: &str) -> InspectionMethod {
    match value {
        "FitUp" => InspectionMethod::FitUp,
        "VT" => InspectionMethod::VT,
        "UT" => InspectionMethod::UT,
        "MT" => InspectionMethod::MT,
        "PT" => InspectionMethod::PT,
        "PMI" => InspectionMethod::PMI,
        "PWHT" => InspectionMethod::PWHT,
        "PAUT" => InspectionMethod::PAUT,
        "MTAG" => InspectionMethod::MTAG,
        _ => InspectionMethod::RT,
    }
}

fn parse_result(value: &str) -> InspectionResult {
    match value {
        "Reject" => InspectionResult::Reject,
        "Repair" => InspectionResult::Repair,
        "Rework" => InspectionResult::Rework,
        _ => InspectionResult::Accept,
    }
}

fn nonempty(value: &str) -> Option<String> {
    let value = value.trim();
    if value.is_empty() {
        None
    } else {
        Some(value.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grid::SheetRow;

    #[test]
    fn a_bad_date_blocks_the_inspection_instead_of_becoming_today() {
        // The old code did parse_date(..).unwrap_or_else(today): a typo was
        // written to an append-only ledger as today's date, which is a fact the
        // record cannot later correct.
        let errors = draft_inspection("WM-1", "J-1", "2026-13-40", "").unwrap_err();
        assert!(errors.contains_key("requestDate"), "{errors:?}");
        assert!(!errors.contains_key("weldMapDrawingNo"), "{errors:?}");
    }

    #[test]
    fn the_request_date_comes_from_the_typed_value() {
        let draft = draft_inspection(" WM-1 ", " J-1 ", "2026-11-03", "").unwrap();
        assert_eq!(draft.drawing, "WM-1");
        assert_eq!(draft.joint, "J-1");
        assert_eq!(
            draft.request_date,
            NaiveDate::from_ymd_opt(2026, 11, 3).unwrap()
        );
        assert_eq!(draft.reexam_repair_id, None);
    }

    #[test]
    fn blank_identity_fields_are_reported_on_their_own_field() {
        let errors = draft_inspection("  ", "", "2026-11-03", "").unwrap_err();
        assert!(errors.contains_key("weldMapDrawingNo"), "{errors:?}");
        assert!(errors.contains_key("jointNo"), "{errors:?}");
    }

    #[test]
    fn a_reexam_id_must_be_a_positive_whole_number() {
        let draft = draft_inspection("WM-1", "J-1", "2026-11-03", "42").unwrap();
        assert_eq!(draft.reexam_repair_id, Some(42));

        for bad in ["abc", "0", "-7", "1.5"] {
            let errors = draft_inspection("WM-1", "J-1", "2026-11-03", bad).unwrap_err();
            assert!(errors.contains_key("reexamRepairId"), "{bad}: {errors:?}");
        }
    }

    #[test]
    fn a_repair_with_an_unparsable_date_is_refused() {
        let errors = draft_repair("not-a-date", "", "", "", "", "").unwrap_err();
        assert!(errors.contains_key("repairDate"), "{errors:?}");
    }

    #[test]
    fn a_repair_with_bad_numbers_names_each_field() {
        let errors = draft_repair("2026-11-03", "x", "0", "-1", "abc", "-2").unwrap_err();
        for field in [
            "welderId",
            "wpsRevisionId",
            "certificateId",
            "thickness",
            "outsideDiameter",
        ] {
            assert!(errors.contains_key(field), "{field}: {errors:?}");
        }
    }

    #[test]
    fn a_valid_repair_keeps_its_optional_ids_and_measures() {
        let draft = draft_repair("2026-11-03", "7", "", "9", "12.5", "").unwrap();
        assert_eq!(draft.welder_id, Some(7));
        assert_eq!(draft.wps_revision_id, None);
        assert_eq!(draft.certificate_id, Some(9));
        assert_eq!(draft.thickness, Some(12.5));
        assert_eq!(draft.outside_diameter, None);
    }

    #[test]
    fn a_defect_requires_identity_fields_before_it_reaches_the_outbox() {
        let errors = draft_defect("  ", "", "12.5", "mm").unwrap_err();
        assert!(errors.contains_key("defectType"), "{errors:?}");
        assert!(errors.contains_key("location"), "{errors:?}");

        let draft = draft_defect(" Porosity ", " Seam A ", "12.5", " mm ").unwrap();
        assert_eq!(draft.defect_type, "Porosity");
        assert_eq!(draft.location, "Seam A");
        assert_eq!(draft.length, Some(12.5));
        assert_eq!(draft.unit.as_deref(), Some("mm"));
    }

    #[test]
    fn a_defect_with_a_bad_length_names_only_that_field() {
        let errors = draft_defect("Porosity", "Seam A", "wide", "").unwrap_err();
        assert!(errors.contains_key("length"), "{errors:?}");
        assert!(!errors.contains_key("defectType"), "{errors:?}");
        assert!(!errors.contains_key("location"), "{errors:?}");
    }

    #[test]
    fn the_qc_cache_key_falls_under_the_prefix_a_qc_write_drops() {
        // This is the guard for the old "qc:{project}" key: it never matched a
        // URL prefix, so drain_outbox could not invalidate it.
        let key = wms_sync::cache_keys::key_for(
            "/api/v1/projects/P-1/qc/inspections",
            Some("page=1&pageSize=200"),
        );
        let dropped = wms_sync::cache_keys::invalidate_for(
            "POST",
            "/api/v1/projects/P-1/qc/inspections/7:result",
            None,
        );
        assert!(
            dropped.iter().any(|prefix| key.starts_with(prefix)),
            "key {key} is not under any prefix in {dropped:?}"
        );
    }

    #[test]
    fn every_qc_read_page_key_is_invalidated_by_a_qc_write() {
        // Paging multiplies the keys. If any page's key escapes the prefix, an
        // offline screen keeps serving pre-write rows for exactly that page.
        let dropped = wms_sync::cache_keys::invalidate_for(
            "POST",
            "/api/v1/projects/P-1/qc/inspections/7:defects",
            None,
        );
        for base in [
            "/api/v1/projects/P-1/qc/inspections",
            "/api/v1/projects/P-1/qc/holds",
        ] {
            for page in 1..=3 {
                let query = format!("page={page}&pageSize={QC_PAGE_SIZE}");
                let key = wms_sync::cache_keys::key_for(base, Some(&query));
                assert!(
                    dropped.iter().any(|prefix| key.starts_with(prefix)),
                    "{key} is not under any prefix in {dropped:?}"
                );
            }
        }
    }

    #[test]
    fn the_last_page_of_a_list_covers_the_remainder() {
        assert_eq!(last_page(0), 1);
        assert_eq!(last_page(1), 1);
        assert_eq!(last_page(QC_PAGE_SIZE), 1);
        assert_eq!(last_page(QC_PAGE_SIZE + 1), 2);
        assert_eq!(last_page(QC_PAGE_SIZE * 2), 2);
        assert_eq!(last_page(QC_PAGE_SIZE * 2 + 1), 3);
    }

    #[test]
    fn a_rejected_and_a_repaired_attempt_do_not_look_the_same() {
        // Both used to be a neutral pill labelled `{:?}`, so a rejection — the one
        // that sends the joint back to the welder — was visually identical to a
        // repair and to a still-pending attempt.
        assert_eq!(result_tone(InspectionResult::Reject), "bad");
        assert_eq!(result_tone(InspectionResult::Repair), "warn");
        assert_ne!(
            result_tone(InspectionResult::Reject),
            result_tone(InspectionResult::Repair)
        );
        assert_ne!(
            result_tone(InspectionResult::Repair),
            result_tone(InspectionResult::Pending)
        );
        assert_eq!(result_tone(InspectionResult::Accept), "ok");
    }

    #[test]
    fn the_result_pill_always_carries_the_word_not_only_the_colour() {
        // Colour may never be the only carrier: every tone must still be named.
        for result in [
            InspectionResult::Pending,
            InspectionResult::Accept,
            InspectionResult::Reject,
            InspectionResult::Repair,
            InspectionResult::Rework,
        ] {
            assert!(!result_label(result).is_empty(), "{result:?} has no label");
        }
        assert_eq!(result_label(InspectionResult::Reject), "Reject");
        assert_eq!(result_label(InspectionResult::Repair), "Repair");
    }

    #[test]
    fn every_offered_report_format_is_one_the_endpoint_accepts() {
        // The dropdown must not offer a word the server reads as "not xlsx, not
        // pdf" and silently falls back to docx.
        for format in QC_REPORT_FORMATS {
            assert!(
                matches!(format, "xlsx" | "pdf" | "docx"),
                "{format} is not a documented format"
            );
        }
        assert_eq!(QC_REPORT_FORMATS[0], "xlsx");
    }

    // ---------------------------------------------------------- QC sheets --

    fn attempt(id: i64, drawing: &str, joint: &str) -> InspectionDto {
        InspectionDto {
            id,
            weld_map_drawing_no: drawing.into(),
            joint_no: joint.into(),
            method: InspectionMethod::RT,
            request_date: NaiveDate::from_ymd_opt(2026, 12, 1).unwrap(),
            request_no: None,
            coverage_percent: None,
            result: InspectionResult::Pending,
            inspection_date: None,
            report_no: None,
            acceptance_standard: None,
            acceptance_clause: None,
            inspector: None,
            notes: None,
            result_inspection_id: None,
            repair_id: None,
            created_by: None,
            created_by_name: None,
            created_at: chrono::Utc::now(),
        }
    }

    fn attempt_rows(count: i64) -> Vec<InspectionSheetRow> {
        let dtos: Vec<InspectionDto> = (1..=count)
            .map(|id| attempt(id, "WM-1", &format!("J-{id}")))
            .collect();
        inspection_sheet_rows(&dtos)
    }

    fn hold_event(id: i64, action: &str, actor_id: Option<i64>) -> HoldDto {
        HoldDto {
            id,
            target_type: "Spool".into(),
            spool_code: Some("SP-1".into()),
            weld_map_drawing_no: None,
            joint_no: None,
            hold_id: None,
            action: action.into(),
            reason: "Fit-up mismatch".into(),
            actor_id,
            actor_name: Some("QC One".into()),
            created_at: chrono::Utc::now(),
        }
    }

    #[test]
    fn an_attempt_row_projects_every_register_field() {
        let mut dto = attempt(7, "WM-1", "J-1");
        dto.method = InspectionMethod::UT;
        dto.result = InspectionResult::Reject;
        dto.report_no = Some("UT-1".into());
        dto.repair_id = Some(12);
        let rows = inspection_sheet_rows(&[dto]);
        let row = &rows[0];

        // The key is the attempt id, namespaced: a hold row can share the id.
        assert_eq!(row.key(), "attempt-7");
        assert_eq!(row.text("drawingNo"), "WM-1");
        assert_eq!(row.text("jointNo"), "J-1");
        assert_eq!(row.text("method"), "UT");
        assert_eq!(row.text("result"), "Reject");
        assert_eq!(row.text("reportNo"), "UT-1");
        assert_eq!(row.text("repairId"), "#12");
        // The verdict tone follows the result, and only the result has one.
        assert_eq!(row.tone("result"), Some("bad"));
        assert_eq!(row.tone("drawingNo"), None);
    }

    #[test]
    fn a_missing_report_or_repair_reads_as_a_dash() {
        // The old table printed "—" for both; an empty cell would read as
        // "not loaded" instead of "none".
        let rows = inspection_sheet_rows(&[attempt(1, "WM-1", "J-1")]);
        assert_eq!(rows[0].text("reportNo"), "—");
        assert_eq!(rows[0].text("repairId"), "—");
    }

    #[test]
    fn every_inspection_column_is_projected_and_unique() {
        let mut dto = attempt(1, "WM-1", "J-1");
        dto.report_no = Some("RT-1".into());
        dto.repair_id = Some(2);
        let row = InspectionSheetRow::from_dto(&dto);
        let mut keys = std::collections::BTreeSet::new();
        for column in INSPECTION_SHEET_COLUMNS {
            assert!(keys.insert(column.key), "duplicate column {}", column.key);
            assert!(
                !row.text(column.key).is_empty(),
                "column {} has no projection",
                column.key
            );
        }
    }

    #[test]
    fn the_sheet_headers_are_the_words_the_table_used() {
        let inspections: Vec<&str> = INSPECTION_SHEET_COLUMNS
            .iter()
            .map(|column| column.header)
            .collect();
        // The old trailing "Select" column is gone: row activation replaced it.
        assert_eq!(
            inspections,
            vec!["Drawing", "Joint", "Method", "Result", "Report", "Repair"]
        );
        let holds: Vec<&str> = HOLD_SHEET_COLUMNS
            .iter()
            .map(|column| column.header)
            .collect();
        assert_eq!(holds, vec!["Target", "Action", "Reason", "Actor", ""]);
    }

    #[test]
    fn the_inspection_sheet_pins_drawing_and_joint() {
        let frozen: Vec<&str> = INSPECTION_SHEET_COLUMNS
            .iter()
            .map(|column| column.key)
            .filter(|key| inspection_frozen(key))
            .collect();
        assert_eq!(frozen, vec!["drawingNo", "jointNo"]);
    }

    #[test]
    fn the_hold_sheet_pins_the_target_and_keeps_the_action_column_last() {
        let frozen: Vec<&str> = HOLD_SHEET_COLUMNS
            .iter()
            .map(|column| column.key)
            .filter(|key| hold_frozen(key))
            .collect();
        assert_eq!(frozen, vec!["target"]);
        // The Release button is an action, not data: last column, and outside
        // the catalogue the keyboard walks.
        assert_eq!(
            HOLD_SHEET_COLUMNS.last().map(|column| column.key),
            Some("release")
        );
    }

    #[test]
    fn a_hold_can_only_be_released_by_somebody_else() {
        // Maker-checker: the person who raised a hold may not release it.
        let rows = hold_sheet_rows(
            &[
                hold_event(1, "Set", Some(9)),
                hold_event(2, "Set", Some(4)),
                hold_event(3, "Released", Some(4)),
            ],
            4,
        );
        assert!(rows[0].can_release);
        assert!(
            !rows[1].can_release,
            "the maker cannot release their own hold"
        );
        assert!(!rows[2].can_release, "a released hold is already closed");
        assert_eq!(rows[0].key(), "hold-1");
        assert_eq!(rows[0].text("target"), "SP-1");
        assert_eq!(rows[0].tone("action"), Some("warn"));
        assert_eq!(rows[2].tone("action"), Some("ok"));
    }

    #[test]
    fn a_hold_without_a_spool_or_actor_falls_back_to_the_drawing_and_a_dash() {
        let mut dto = hold_event(1, "Set", Some(1));
        dto.spool_code = None;
        dto.weld_map_drawing_no = Some("WM-9".into());
        dto.actor_name = None;
        let rows = hold_sheet_rows(&[dto], 1);
        assert_eq!(rows[0].text("target"), "WM-9");
        assert_eq!(rows[0].text("actor"), "—");
    }

    #[test]
    fn every_hold_column_is_projected_and_unique() {
        let rows = hold_sheet_rows(&[hold_event(1, "Set", Some(2))], 1);
        let row = &rows[0];
        let mut keys = std::collections::BTreeSet::new();
        for column in HOLD_SHEET_COLUMNS {
            assert!(keys.insert(column.key), "duplicate column {}", column.key);
            // The release column is an action, not data.
            if column.key != "release" {
                assert!(
                    !row.text(column.key).is_empty(),
                    "column {} has no projection",
                    column.key
                );
            }
        }
    }

    #[test]
    fn the_keyboard_moves_like_excel_over_a_read_only_sheet() {
        let rows = attempt_rows(3);
        let columns = &INSPECTION_SHEET_COLUMNS;
        let start = grid::active_at(&rows, columns, 0, 0, false).unwrap();

        assert_eq!(
            sheet_nav(&rows, columns, &start, &Key::ArrowDown, false, false),
            SheetNav::Move(grid::active_at(&rows, columns, 1, 0, false))
        );
        assert_eq!(
            sheet_nav(&rows, columns, &start, &Key::ArrowRight, false, false),
            SheetNav::Move(grid::active_at(&rows, columns, 0, 1, false))
        );
        // An arrow at the edge clamps instead of wrapping.
        assert_eq!(
            sheet_nav(&rows, columns, &start, &Key::ArrowUp, false, false),
            SheetNav::Move(Some(start.clone()))
        );
        // Home/End stay on the current row.
        let middle = grid::active_at(&rows, columns, 1, 3, false).unwrap();
        assert_eq!(
            sheet_nav(&rows, columns, &middle, &Key::End, false, false),
            SheetNav::Move(grid::active_at(
                &rows,
                columns,
                1,
                INSPECTION_SHEET_COLUMNS.len() - 1,
                false
            ))
        );
        assert_eq!(
            sheet_nav(&rows, columns, &middle, &Key::Home, false, false),
            SheetNav::Move(grid::active_at(&rows, columns, 1, 0, false))
        );
        assert_eq!(
            sheet_nav(&rows, columns, &start, &Key::Escape, false, false),
            SheetNav::Clear
        );
        assert_eq!(
            sheet_nav(&rows, columns, &start, &Key::Enter, false, false),
            SheetNav::Activate
        );
        assert_eq!(
            sheet_nav(
                &rows,
                columns,
                &start,
                &Key::Character("c".into()),
                true,
                false
            ),
            SheetNav::Copy
        );
        // Ctrl+V goes nowhere: nothing on the sheet is editable.
        assert_eq!(
            sheet_nav(
                &rows,
                columns,
                &start,
                &Key::Character("v".into()),
                true,
                false
            ),
            SheetNav::Ignore
        );
    }

    #[test]
    fn tab_walks_to_the_next_cell_and_wraps_to_the_next_row() {
        let rows = attempt_rows(3);
        let columns = &INSPECTION_SHEET_COLUMNS;
        let last = grid::active_at(&rows, columns, 0, columns.len() - 1, false).unwrap();
        assert_eq!(
            sheet_nav(&rows, columns, &last, &Key::Tab, false, false),
            SheetNav::Move(grid::active_at(&rows, columns, 1, 0, false))
        );
        let first_of_second = grid::active_at(&rows, columns, 1, 0, false).unwrap();
        assert_eq!(
            sheet_nav(&rows, columns, &first_of_second, &Key::Tab, false, true),
            SheetNav::Move(grid::active_at(&rows, columns, 0, columns.len() - 1, false))
        );
    }

    #[test]
    fn the_row_window_widens_to_keep_the_active_cell_rendered() {
        let rows = attempt_rows(6);
        let active = grid::active_at(&rows, &INSPECTION_SHEET_COLUMNS, 2, 1, false).unwrap();
        // Above the window: the start moves up to it.
        assert_eq!(window_with_active((4, 6), &rows, Some(&active)), (2, 6));
        // Below the window: the end moves down past it.
        assert_eq!(window_with_active((0, 2), &rows, Some(&active)), (0, 3));
        // No active cell: the window is exactly what the viewport asked for.
        assert_eq!(window_with_active((0, 2), &rows, None), (0, 2));
    }

    #[test]
    fn a_range_of_attempts_copies_as_excel_tsv() {
        let rows = attempt_rows(2);
        let columns = &INSPECTION_SHEET_COLUMNS;
        let anchor = CellRef {
            row: rows[0].key(),
            key: "jointNo".into(),
        };
        let focus = grid::active_at(&rows, columns, 1, 2, false).unwrap();
        let bounds = grid::selection_bounds(&anchor, &focus, &rows, columns).unwrap();
        assert_eq!(
            grid::selection_tsv(&rows, columns, bounds),
            "J-1\tRT\nJ-2\tRT\n"
        );
    }
}
