//! QC Data Control — the 104-column master grid.
//!
//! <para>This screen is catalogue-driven: `DATA_CONTROL_COLUMNS` decides the
//! headers, group bands and widths, so the grid and the XLSX writer cannot
//! drift. It is an Excel-style entry sheet, not a register of buttons: one cell
//! is selected at a time, typing replaces its value, Enter/Tab move through the
//! editable cells and Ctrl+V pastes a whole block copied from Excel.</para>
//!
//! <para>Cells that the server refuses (results, defects, derived columns) are
//! drawn read-only. Everything else edits through the outbox with a PATCH —
//! never a direct call — so a dropped network leaves the change queued on this
//! computer.</para>

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use chrono::{DateTime, Utc};
use dioxus::prelude::*;
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use wms_api::WmsApi;
use wms_contract::PagedResult;
use wms_contract::columns::{ColumnSpec, DATA_CONTROL_COLUMNS};
use wms_contract::data_control::{DataControlPatch, DataControlRowDto};
use wms_storage::SqliteStore;
use wms_sync::{CachedResponse, OutboxEntry, OutboxStatus, SyncStore, cache_keys, resource_key};

use crate::ui::{EmptyState, Forbidden, PageHead, SkeletonRows};

const PAGE_SIZE: i32 = 200;

#[derive(Debug, Clone, PartialEq)]
enum Failure {
    Forbidden,
    Server(String),
}

/// The one cell the keyboard is on. `draft` only differs from `original` while
/// the person is typing; the displayed value always comes from the row unless
/// `editing` is true, so a reload cannot leave a stale value on screen.
#[derive(Debug, Clone, PartialEq)]
struct ActiveCell {
    row: String,
    key: String,
    draft: String,
    original: String,
    editing: bool,
}

impl ActiveCell {
    fn dirty(&self) -> bool {
        self.editing && self.draft.trim() != self.original.trim()
    }
}

/// The fixed corner of a Shift+click range. ActiveCell stays the moving end,
/// so every existing arrow/Tab handler keeps working without knowing about a
/// selection.
#[derive(Debug, Clone, PartialEq)]
struct CellRef {
    row: String,
    key: String,
}

/// Inclusive rectangle of a selection in visible-grid indices. Both corners
/// must still be on this page; a stale corner simply means no range.
fn selection_bounds(
    anchor: &CellRef,
    focus: &ActiveCell,
    rows: &[DataControlRowDto],
    columns: &[ColumnSpec],
) -> Option<(usize, usize, usize, usize)> {
    let anchor_row = rows.iter().position(|row| row_key(row) == anchor.row)?;
    let focus_row = rows.iter().position(|row| row_key(row) == focus.row)?;
    let anchor_column = columns.iter().position(|column| column.key == anchor.key)?;
    let focus_column = columns.iter().position(|column| column.key == focus.key)?;
    Some((
        anchor_row.min(focus_row),
        anchor_row.max(focus_row),
        anchor_column.min(focus_column),
        anchor_column.max(focus_column),
    ))
}

/// A range as Excel writes it: tabs between columns, newlines between rows and
/// quoted fields when a value contains a tab, a newline or a quote.
fn selection_tsv(
    rows: &[DataControlRowDto],
    columns: &[ColumnSpec],
    bounds: (usize, usize, usize, usize),
) -> String {
    let (row_start, row_end, column_start, column_end) = bounds;
    let mut out = String::new();
    for row in rows.iter().take(row_end + 1).skip(row_start) {
        for (index, column) in columns
            .iter()
            .enumerate()
            .take(column_end + 1)
            .skip(column_start)
        {
            if index > column_start {
                out.push('\t');
            }
            let value = row.values.get(column.key).map(String::as_str).unwrap_or("");
            if value.chars().any(|c| matches!(c, '\t' | '\n' | '\r' | '"')) {
                out.push('"');
                out.push_str(&value.replace('"', "\"\""));
                out.push('"');
            } else {
                out.push_str(value);
            }
        }
        out.push('\n');
    }
    out
}

/// Excel's Ctrl+D copies the top row of a range down. With one cell selected
/// there is no range, so the cell directly above is the source. Read-only
/// columns are skipped: the QC evidence there is append-only and cannot be
/// overwritten by a keyboard shortcut.
fn fill_plan(
    rows: &[DataControlRowDto],
    columns: &[ColumnSpec],
    bounds: (usize, usize, usize, usize),
) -> Vec<DataControlPatch> {
    let (row_start, row_end, column_start, column_end) = bounds;
    let source_index = if row_start == row_end {
        row_start.saturating_sub(1)
    } else {
        row_start
    };
    let Some(source) = rows.get(source_index) else {
        return Vec::new();
    };
    // One patch per row, same shape as plan_paste: a single failed PATCH can
    // then be retried as one unit instead of half a filled row landing twice.
    let mut changed: Vec<(usize, BTreeMap<String, Option<String>>)> = Vec::new();
    for row_index in row_start..=row_end {
        let Some(row) = rows.get(row_index) else {
            continue;
        };
        if row_key(row) == row_key(source) {
            continue;
        }
        for column in columns.iter().take(column_end + 1).skip(column_start) {
            if !editable(column.key) {
                continue;
            }
            let value = source.values.get(column.key).cloned().unwrap_or_default();
            let cleaned = value.trim();
            let current = row
                .values
                .get(column.key)
                .map(String::as_str)
                .unwrap_or("")
                .trim();
            if cleaned == current {
                continue;
            }
            let next = (!cleaned.is_empty()).then(|| cleaned.to_string());
            match changed.iter_mut().find(|(index, _)| *index == row_index) {
                Some((_, values)) => {
                    values.insert(column.key.to_string(), next);
                }
                None => {
                    changed.push((row_index, BTreeMap::from([(column.key.to_string(), next)])));
                }
            }
        }
    }
    changed
        .into_iter()
        .filter_map(|(row_index, values)| {
            let row = rows.get(row_index)?;
            Some(DataControlPatch {
                drawing_no: row.drawing_no.clone(),
                joint_no: row.joint_no.clone(),
                version: row.version,
                values,
                reason: None,
            })
        })
        .collect()
}

/// One pending PATCH. The outbox stores the method and body, so this screen
/// reuses the same drain as every other write; no new outbox command exists.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct PendingDataControlWrite {
    id: String,
    project_code: String,
    request: DataControlPatch,
    idempotency_key: String,
    resource_key: String,
    body: Vec<u8>,
    status: OutboxStatus,
    attempts: i32,
    next_retry_at: Option<DateTime<Utc>>,
    last_error: Option<String>,
    created_at: DateTime<Utc>,
}

impl PendingDataControlWrite {
    fn new(project_code: String, request: DataControlPatch) -> Result<Self, serde_json::Error> {
        let path = path_for(&project_code);
        let body = serde_json::to_vec(&request)?;
        let resource = format!(
            "{}:{}:{}",
            resource_key("PATCH", &path),
            request.drawing_no,
            request.joint_no
        );
        Ok(Self {
            id: Uuid::new_v4().to_string(),
            project_code,
            request,
            idempotency_key: Uuid::new_v4().to_string(),
            resource_key: resource,
            body,
            status: OutboxStatus::Pending,
            attempts: 0,
            next_retry_at: None,
            last_error: None,
            created_at: Utc::now(),
        })
    }

    fn path(&self) -> String {
        path_for(&self.project_code)
    }

    fn to_entry(&self) -> OutboxEntry {
        OutboxEntry {
            id: self.id.clone(),
            origin: None,
            resource_key: self.resource_key.clone(),
            method: "PATCH".into(),
            path: self.path(),
            project_code: Some(self.project_code.clone()),
            headers: [("Idempotency-Key".to_string(), self.idempotency_key.clone())]
                .into_iter()
                .collect(),
            body: self.body.clone(),
            status: self.status,
            attempts: self.attempts,
            next_retry_at: self.next_retry_at,
            last_error: self.last_error.clone(),
            conflict_json: None,
            created_at: self.created_at,
        }
    }
}

fn path_for(project_code: &str) -> String {
    format!(
        "/api/v1/projects/{}/data-control/rows",
        urlencoding::encode(project_code)
    )
}

fn editable(key: &str) -> bool {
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
            | "fitUpRequestNo"
            | "fitUpRequestDate"
            | "fitUpRemark"
            | "visualRequestNo"
            | "visualRequestDate"
            | "visualRemark"
            | "ndtRequestNo"
            | "ndtRequestDate"
            | "ndtRemark"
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

fn is_frozen(key: &str) -> bool {
    matches!(
        key,
        "isSubcontractor" | "facility" | "drawingNo" | "jointNo"
    )
}

fn width_style(column: ColumnSpec) -> String {
    // Frozen columns take their width from CSS; an inline catalogue width
    // would silently move the seam between the two panes.
    if is_frozen(column.key) {
        return String::new();
    }
    let px = (column.width * 7.0).clamp(60.0, 320.0);
    format!("min-width:{px:.0}px;max-width:{px:.0}px;")
}

fn cell_class(column: ColumnSpec) -> &'static str {
    match column.key {
        "isSubcontractor" => "dc-sub",
        "facility" => "dc-facility",
        "drawingNo" => "dc-drawing",
        "jointNo" => "dc-joint",
        _ => "",
    }
}

fn visible_columns(hidden: &BTreeSet<String>) -> Vec<ColumnSpec> {
    DATA_CONTROL_COLUMNS
        .iter()
        .copied()
        .filter(|column| !hidden.contains(column.key))
        .collect()
}

fn row_key(row: &DataControlRowDto) -> String {
    format!("{}/{}", row.drawing_no, row.joint_no)
}

fn active_at(
    rows: &[DataControlRowDto],
    columns: &[ColumnSpec],
    row: usize,
    column: usize,
    editing: bool,
) -> Option<ActiveCell> {
    let row = rows.get(row)?;
    let column = columns.get(column)?;
    let value = row.values.get(column.key).cloned().unwrap_or_default();
    Some(ActiveCell {
        row: row_key(row),
        key: column.key.to_string(),
        draft: value.clone(),
        original: value,
        editing,
    })
}

/// One step of arrow navigation. The target is clamped, not wrapped: an arrow
/// at the edge of the sheet stays put exactly like Excel.
fn move_selection(
    rows: &[DataControlRowDto],
    columns: &[ColumnSpec],
    cell: &ActiveCell,
    delta_row: i32,
    delta_column: i32,
) -> Option<ActiveCell> {
    let row = rows.iter().position(|row| row_key(row) == cell.row)?;
    let column = columns.iter().position(|column| column.key == cell.key)?;
    let next_row = (row as i32 + delta_row).clamp(0, rows.len() as i32 - 1) as usize;
    let next_column = (column as i32 + delta_column).clamp(0, columns.len() as i32 - 1) as usize;
    active_at(rows, columns, next_row, next_column, false)
}

/// Tab skips columns the server refuses. Enter still moves one row down the
/// same column, because every row has the same editable columns.
fn tab_target(
    rows: &[DataControlRowDto],
    columns: &[ColumnSpec],
    cell: &ActiveCell,
    forward: bool,
) -> Option<ActiveCell> {
    let row = rows.iter().position(|row| row_key(row) == cell.row)?;
    let column = columns.iter().position(|column| column.key == cell.key)?;
    let mut row = row;
    let mut column = column;
    for _ in 0..(rows.len().saturating_mul(columns.len()).max(1)) {
        if forward {
            column += 1;
            if column >= columns.len() {
                column = 0;
                row += 1;
            }
            if row >= rows.len() {
                return None;
            }
        } else if column == 0 {
            if row == 0 {
                return None;
            }
            row -= 1;
            column = columns.len().saturating_sub(1);
        } else {
            column -= 1;
        }
        if editable(columns[column].key) {
            return active_at(rows, columns, row, column, false);
        }
    }
    None
}

fn cell_patch(row: &DataControlRowDto, key: &str, value: &str) -> Option<DataControlPatch> {
    let cleaned = value.trim();
    let current = row.values.get(key).map(String::as_str).unwrap_or("").trim();
    if cleaned == current {
        return None;
    }
    Some(DataControlPatch {
        drawing_no: row.drawing_no.clone(),
        joint_no: row.joint_no.clone(),
        version: row.version,
        values: BTreeMap::from([(
            key.to_string(),
            (!cleaned.is_empty()).then(|| cleaned.to_string()),
        )]),
        reason: None,
    })
}

#[derive(Debug, Default, PartialEq)]
struct PastePlan {
    patches: Vec<DataControlPatch>,
    cells: usize,
    read_only: usize,
    clipped: usize,
}

/// Map a clipboard block onto the visible grid, starting at `anchor`. Only the
/// changed, editable cells become patches; read-only and out-of-page cells are
/// counted so the toast can say what was skipped instead of silently losing it.
fn plan_paste(
    rows: &[DataControlRowDto],
    columns: &[ColumnSpec],
    anchor_row: usize,
    anchor_column: usize,
    block: &[Vec<String>],
) -> PastePlan {
    let mut plan = PastePlan::default();
    let mut changed: Vec<(usize, BTreeMap<String, Option<String>>)> = Vec::new();
    for (block_row, line) in block.iter().enumerate() {
        for (block_column, text) in line.iter().enumerate() {
            let row_index = anchor_row + block_row;
            let column_index = anchor_column + block_column;
            if row_index >= rows.len() || column_index >= columns.len() {
                plan.clipped += 1;
                continue;
            }
            let column = columns[column_index];
            if !editable(column.key) {
                plan.read_only += 1;
                continue;
            }
            let current = rows[row_index]
                .values
                .get(column.key)
                .map(String::as_str)
                .unwrap_or("")
                .trim();
            let cleaned = text.trim();
            if cleaned == current {
                continue;
            }
            let value = (!cleaned.is_empty()).then(|| cleaned.to_string());
            match changed.iter_mut().find(|(index, _)| *index == row_index) {
                Some((_, values)) => {
                    values.insert(column.key.to_string(), value);
                }
                None => {
                    changed.push((row_index, BTreeMap::from([(column.key.to_string(), value)])));
                }
            }
            plan.cells += 1;
        }
    }
    plan.patches = changed
        .into_iter()
        .map(|(row_index, values)| DataControlPatch {
            drawing_no: rows[row_index].drawing_no.clone(),
            joint_no: rows[row_index].joint_no.clone(),
            version: rows[row_index].version,
            values,
            reason: None,
        })
        .collect();
    plan
}

/// Excel writes a quoted field when it contains a tab or newline; a plain
/// split would cut those cells in half. CRLF and the trailing newline Excel
/// adds are both accepted.
fn parse_tsv(text: &str) -> Vec<Vec<String>> {
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut row: Vec<String> = Vec::new();
    let mut field = String::new();
    let mut quoted = false;
    let mut chars = text.chars().peekable();
    while let Some(character) = chars.next() {
        if quoted {
            if character == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    field.push('"');
                } else {
                    quoted = false;
                }
            } else {
                field.push(character);
            }
            continue;
        }
        match character {
            '"' if field.is_empty() => quoted = true,
            '\t' => row.push(std::mem::take(&mut field)),
            '\n' => {
                row.push(std::mem::take(&mut field));
                rows.push(std::mem::take(&mut row));
            }
            '\r' => {}
            _ => field.push(character),
        }
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    while rows
        .last()
        .is_some_and(|row| row.len() == 1 && row[0].is_empty())
    {
        rows.pop();
    }
    rows
}

#[derive(Debug, PartialEq, Eq)]
enum QueueOutcome {
    Sent,
    Waiting,
    Refused(String),
}

/// `drain_outbox` returns `Ok` even when the server refuses an entry: the
/// refusal is parked in the queue. Reading the queue back is what lets this
/// screen say "Saved" only when the row actually reached the server. A conflict
/// is named here too, because the Waiting screen is no longer in the sidebar.
fn queue_outcome(pending: &[OutboxEntry], keys: &BTreeSet<String>) -> QueueOutcome {
    let mut waiting = false;
    for entry in pending
        .iter()
        .filter(|entry| keys.contains(&entry.resource_key))
    {
        match entry.status {
            OutboxStatus::Conflict => {
                return QueueOutcome::Refused(entry.last_error.clone().unwrap_or_else(|| {
                    "Somebody else changed this row while you were editing. Refresh and try again."
                        .to_string()
                }));
            }
            OutboxStatus::Failed if entry.next_retry_at.is_none() => {
                return QueueOutcome::Refused(
                    entry
                        .last_error
                        .clone()
                        .unwrap_or_else(|| "The server refused this change.".to_string()),
                );
            }
            OutboxStatus::Pending | OutboxStatus::Sending | OutboxStatus::Failed => {
                waiting = true;
            }
        }
    }
    if waiting {
        QueueOutcome::Waiting
    } else {
        QueueOutcome::Sent
    }
}

#[allow(clippy::too_many_arguments)]
fn queue_patches(
    client: Arc<WmsApi>,
    local: Arc<SqliteStore>,
    project_code: String,
    patches: Vec<DataControlPatch>,
    success: String,
    on_error: EventHandler<String>,
    on_notice: EventHandler<String>,
    mut reload: Signal<u32>,
) {
    if patches.is_empty() {
        return;
    }
    spawn(async move {
        let mut keys = BTreeSet::new();
        for patch in patches {
            let write = match PendingDataControlWrite::new(project_code.clone(), patch) {
                Ok(write) => write,
                Err(error) => {
                    on_error.call(format!(
                        "This change could not be prepared for the queue. {error}"
                    ));
                    reload += 1;
                    return;
                }
            };
            keys.insert(write.resource_key.clone());
            if let Err(error) = local.enqueue(client.stamp_entry(write.to_entry())).await {
                on_error.call(format!(
                    "This change could not be saved on this computer. {error}"
                ));
                reload += 1;
                return;
            }
        }
        if let Err(error) = client.drain_outbox(local.as_ref()).await {
            on_error.call(error.to_string());
            reload += 1;
            return;
        }
        let pending = local.pending().await.unwrap_or_default();
        match queue_outcome(&pending, &keys) {
            QueueOutcome::Sent => on_notice.call(success),
            QueueOutcome::Waiting => on_notice.call(format!(
                "{success} Saved on this computer; it is still waiting to be sent."
            )),
            QueueOutcome::Refused(message) => on_error.call(message),
        }
        reload += 1;
    });
}

#[allow(clippy::too_many_arguments)]
fn commit_and_move(
    client: Arc<WmsApi>,
    local: Arc<SqliteStore>,
    project_code: String,
    rows: &[DataControlRowDto],
    cell: &ActiveCell,
    next: Option<ActiveCell>,
    mut active: Signal<Option<ActiveCell>>,
    on_error: EventHandler<String>,
    on_notice: EventHandler<String>,
    reload: Signal<u32>,
) {
    let patch = cell
        .dirty()
        .then(|| {
            rows.iter()
                .find(|row| row_key(row) == cell.row)
                .and_then(|row| cell_patch(row, &cell.key, &cell.draft))
        })
        .flatten();
    // Move BEFORE the old input unmounts. Its blur handler reads this signal;
    // if the active cell were still the dirty one, the same edit would be
    // queued twice.
    match next {
        Some(next) => active.set(Some(next)),
        None => {
            if let Some(current) = active.write().as_mut() {
                if current.row == cell.row && current.key == cell.key {
                    current.editing = false;
                    current.draft = current.original.clone();
                }
            }
        }
    }
    if let Some(patch) = patch {
        queue_patches(
            client,
            local,
            project_code,
            vec![patch],
            "Saved.".to_string(),
            on_error,
            on_notice,
            reload,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn paste_from_clipboard(
    client: Arc<WmsApi>,
    local: Arc<SqliteStore>,
    project_code: String,
    rows: Signal<Vec<DataControlRowDto>>,
    hidden: Signal<BTreeSet<String>>,
    mut active: Signal<Option<ActiveCell>>,
    on_error: EventHandler<String>,
    on_notice: EventHandler<String>,
    reload: Signal<u32>,
) {
    let Some(cell) = active() else {
        on_error.call("Click the cell where the paste should start, then paste again.".into());
        return;
    };
    if !editable(&cell.key) {
        on_error.call("Paste starts in a read-only column. Select an editable cell first.".into());
        return;
    }
    let columns = visible_columns(&hidden());
    let rows = rows();
    let Some(row_index) = rows.iter().position(|row| row_key(row) == cell.row) else {
        on_error.call("That row is no longer on this page. Select a cell and paste again.".into());
        return;
    };
    let Some(column_index) = columns.iter().position(|column| column.key == cell.key) else {
        on_error.call("That column is hidden. Show it before pasting.".into());
        return;
    };
    let text = match crate::clipboard::read_text() {
        Ok(text) => text,
        Err(error) => {
            on_error.call(error);
            return;
        }
    };
    let block = parse_tsv(&text);
    if block.is_empty() {
        on_notice.call("The clipboard has no cells.".into());
        return;
    }
    if block.len() == 1 && block[0].len() == 1 {
        // A single value is a normal edit: leave it in the input so Enter can
        // commit it and Escape can abandon it.
        let value = block[0][0].clone();
        let original = rows[row_index]
            .values
            .get(&cell.key)
            .cloned()
            .unwrap_or_default();
        active.set(Some(ActiveCell {
            row: cell.row,
            key: cell.key,
            draft: value,
            original,
            editing: true,
        }));
        return;
    }
    let plan = plan_paste(&rows, &columns, row_index, column_index, &block);
    if plan.patches.is_empty() {
        let mut message = "Nothing to paste".to_string();
        if plan.read_only > 0 {
            message.push_str(&format!(
                "; {} read-only cell(s) were skipped",
                plan.read_only
            ));
        }
        if plan.clipped > 0 {
            message.push_str(&format!(
                "; {} cell(s) fell outside this page",
                plan.clipped
            ));
        }
        on_notice.call(format!("{message}."));
        return;
    }
    let written = plan.patches.len();
    let mut success = format!("Pasted {} cell(s) in {} row(s).", plan.cells, written);
    if plan.read_only > 0 {
        success.push_str(&format!(" {} read-only cell(s) skipped.", plan.read_only));
    }
    if plan.clipped > 0 {
        success.push_str(&format!(
            " {} cell(s) outside this page ignored.",
            plan.clipped
        ));
    }
    // Keep the anchor selected; the reload paints the values the server stored.
    active.set(Some(ActiveCell {
        editing: false,
        ..cell
    }));
    queue_patches(
        client,
        local,
        project_code,
        plan.patches,
        success,
        on_error,
        on_notice,
        reload,
    );
}

/// Ctrl+C replaces the browser context menu's Copy. A copy always produces
/// TSV, so a range pasted into Excel lands in the same cells it came from.
fn copy_selection(
    rows: &[DataControlRowDto],
    columns: &[ColumnSpec],
    anchor: &CellRef,
    cell: &ActiveCell,
    on_error: EventHandler<String>,
    on_notice: EventHandler<String>,
) {
    let Some(bounds) = selection_bounds(anchor, cell, rows, columns) else {
        return;
    };
    let text = selection_tsv(rows, columns, bounds);
    let cells = (bounds.1 - bounds.0 + 1) * (bounds.3 - bounds.2 + 1);
    match crate::clipboard::write_text(&text) {
        Ok(()) => on_notice.call(format!("Copied {cells} cell(s).")),
        Err(error) => on_error.call(error),
    }
}

#[allow(clippy::too_many_arguments)]
fn fill_down(
    client: Arc<WmsApi>,
    local: Arc<SqliteStore>,
    project_code: String,
    rows: &[DataControlRowDto],
    columns: &[ColumnSpec],
    anchor: &CellRef,
    cell: &ActiveCell,
    on_error: EventHandler<String>,
    on_notice: EventHandler<String>,
    reload: Signal<u32>,
) {
    let Some(bounds) = selection_bounds(anchor, cell, rows, columns) else {
        return;
    };
    let patches = fill_plan(rows, columns, bounds);
    if patches.is_empty() {
        on_notice.call("Nothing to fill from the cell above.".into());
        return;
    }
    let written = patches.len();
    queue_patches(
        client,
        local,
        project_code,
        patches,
        format!("Filled {written} cell(s) from the cell above."),
        on_error,
        on_notice,
        reload,
    );
}

#[component]
pub fn DataControl(
    project_code: String,
    api: ReadSignal<Arc<WmsApi>>,
    store: ReadSignal<Arc<SqliteStore>>,
    on_error: EventHandler<String>,
    on_notice: EventHandler<String>,
) -> Element {
    let mut rows = use_signal(Vec::<DataControlRowDto>::new);
    let mut total = use_signal(|| 0i32);
    let mut loading = use_signal(|| true);
    let mut failure = use_signal(|| None::<Failure>);
    let mut search = use_signal(String::new);
    let mut drawing = use_signal(String::new);
    let mut status = use_signal(|| "All".to_string());
    let mut page = use_signal(|| 1i32);
    let mut hidden = use_signal(BTreeSet::<String>::new);
    let mut picker_open = use_signal(|| false);
    let mut active = use_signal(|| None::<ActiveCell>);
    let mut anchor = use_signal(|| None::<CellRef>);
    let mut reload = use_signal(|| 0u32);

    let loader_code = project_code.clone();
    use_effect(move || {
        let _tick = reload();
        let current_page = page();
        let term = search();
        let drawing_no = drawing();
        let chosen_status = status();
        let code = loader_code.clone();
        let client = api.read().clone();
        let local = store.read().clone();
        spawn(async move {
            loading.set(true);
            let mut query = String::new();
            if !term.trim().is_empty() {
                query.push_str("&q=");
                query.push_str(&urlencoding::encode(term.trim()));
            }
            if !drawing_no.trim().is_empty() {
                query.push_str("&drawingNo=");
                query.push_str(&urlencoding::encode(drawing_no.trim()));
            }
            if chosen_status != "All" {
                query.push_str("&status=");
                query.push_str(&urlencoding::encode(&chosen_status));
            }
            let path = format!(
                "/api/v1/projects/{}/data-control",
                urlencoding::encode(&code)
            );
            let key = cache_keys::key_for(
                &path,
                Some(&format!("page={current_page}&pageSize={PAGE_SIZE}{query}")),
            );
            match client
                .data_control(&code, current_page, PAGE_SIZE, &query)
                .await
            {
                Ok(result) => {
                    if let Ok(bytes) = serde_json::to_vec(&result) {
                        let _ = local
                            .cache_put(CachedResponse {
                                resource_key: key.clone(),
                                body: bytes,
                                fetched_at: Utc::now(),
                            })
                            .await;
                    }
                    failure.set(None);
                    total.set(result.total);
                    rows.set(result.items);
                }
                Err(error) if error.is_offline() => {
                    failure.set(None);
                    if let Ok(Some(cached)) = local.cache_get(&key).await {
                        if let Ok(result) =
                            serde_json::from_slice::<PagedResult<DataControlRowDto>>(&cached.body)
                        {
                            total.set(result.total);
                            rows.set(result.items);
                        }
                    }
                }
                Err(error) => {
                    failure.set(Some(if error.status() == Some(403) {
                        Failure::Forbidden
                    } else {
                        Failure::Server(error.to_string())
                    }));
                    on_error.call(error.to_string());
                    rows.set(Vec::new());
                    total.set(0);
                }
            }
            loading.set(false);
        });
    });

    // A page change, a filter or a delete can remove the selected row. Keeping
    // the active cell pointed at a row that is no longer loaded would make the
    // next paste fail with "that row is gone".
    use_effect(move || {
        let present = active()
            .as_ref()
            .is_some_and(|cell| rows().iter().any(|row| row_key(row) == cell.row));
        if active().is_some() && !present {
            active.set(None);
        }
    });

    // A filter or page change can drop the fixed corner of a Shift+click range.
    // Dropping the range is kinder than silently copying a different rectangle.
    use_effect(move || {
        let present = anchor()
            .as_ref()
            .is_some_and(|cell| rows().iter().any(|row| row_key(row) == cell.row));
        if anchor().is_some() && !present {
            anchor.set(None);
        }
    });

    let user_hidden = hidden();
    let columns = visible_columns(&user_hidden);
    let current_page = page();
    let page_count = ((total() + PAGE_SIZE - 1) / PAGE_SIZE).max(1);
    let status_options = vec![
        ("All".to_string(), "All".to_string()),
        ("Completed".to_string(), "Completed".to_string()),
        ("Not Complete".to_string(), "Not complete".to_string()),
    ];
    let failure_now = failure();
    let rows_now = rows();
    let client = api.read().clone();
    let local = store.read().clone();
    let code = project_code.clone();
    let active_cell = active();
    let active_key = active_cell.as_ref().map(|cell| cell.key.as_str());
    let anchor_cell = anchor();
    let selection = match (&anchor_cell, &active_cell) {
        (Some(anchor), Some(focus)) => selection_bounds(anchor, focus, &rows_now, &columns),
        _ => None,
    };

    // One keyboard owner for the whole sheet. The selected input keeps focus;
    // its keydown bubbles here, so moving a cell does not rebuild 104 handlers.
    let keyboard = {
        let client = client.clone();
        let local = local.clone();
        let code = code.clone();
        let mut active = active;
        let anchor = anchor;
        let rows = rows;
        let hidden = hidden;
        let reload = reload;
        move |event: KeyboardEvent| {
            let Some(cell) = active() else {
                return;
            };
            if event.modifiers().ctrl() {
                match event.key() {
                    Key::Character(text) if text.eq_ignore_ascii_case("v") => {
                        event.prevent_default();
                        paste_from_clipboard(
                            client.clone(),
                            local.clone(),
                            code.clone(),
                            rows,
                            hidden,
                            active,
                            on_error,
                            on_notice,
                            reload,
                        );
                    }
                    // A single cell has no range; use the cell itself as both
                    // corners so copy still works without a Shift+click.
                    Key::Character(text) if text.eq_ignore_ascii_case("c") && !cell.editing => {
                        event.prevent_default();
                        let corner = anchor().unwrap_or(CellRef {
                            row: cell.row.clone(),
                            key: cell.key.clone(),
                        });
                        copy_selection(
                            &rows(),
                            &visible_columns(&hidden()),
                            &corner,
                            &cell,
                            on_error,
                            on_notice,
                        );
                    }
                    Key::Character(text) if text.eq_ignore_ascii_case("d") && !cell.editing => {
                        event.prevent_default();
                        let corner = anchor().unwrap_or(CellRef {
                            row: cell.row.clone(),
                            key: cell.key.clone(),
                        });
                        fill_down(
                            client.clone(),
                            local.clone(),
                            code.clone(),
                            &rows(),
                            &visible_columns(&hidden()),
                            &corner,
                            &cell,
                            on_error,
                            on_notice,
                            reload,
                        );
                    }
                    _ => {}
                }
                return;
            }
            if event.modifiers().alt() || event.modifiers().meta() {
                return;
            }
            let all = rows();
            let columns = visible_columns(&hidden());
            let editing = cell.editing;
            match event.key() {
                Key::Escape => {
                    event.prevent_default();
                    if editing {
                        if let Some(current) = active.write().as_mut() {
                            if current.row == cell.row && current.key == cell.key {
                                current.draft = current.original.clone();
                                current.editing = false;
                            }
                        }
                    } else {
                        active.set(None);
                    }
                }
                Key::Enter => {
                    event.prevent_default();
                    let next = if event.modifiers().shift() {
                        move_selection(&all, &columns, &cell, -1, 0)
                    } else {
                        move_selection(&all, &columns, &cell, 1, 0)
                    };
                    commit_and_move(
                        client.clone(),
                        local.clone(),
                        code.clone(),
                        &all,
                        &cell,
                        next,
                        active,
                        on_error,
                        on_notice,
                        reload,
                    );
                }
                Key::Tab => {
                    event.prevent_default();
                    let next = tab_target(&all, &columns, &cell, !event.modifiers().shift());
                    commit_and_move(
                        client.clone(),
                        local.clone(),
                        code.clone(),
                        &all,
                        &cell,
                        next,
                        active,
                        on_error,
                        on_notice,
                        reload,
                    );
                }
                Key::ArrowDown => {
                    event.prevent_default();
                    let next = move_selection(&all, &columns, &cell, 1, 0);
                    commit_and_move(
                        client.clone(),
                        local.clone(),
                        code.clone(),
                        &all,
                        &cell,
                        next,
                        active,
                        on_error,
                        on_notice,
                        reload,
                    );
                }
                Key::ArrowUp => {
                    event.prevent_default();
                    let next = move_selection(&all, &columns, &cell, -1, 0);
                    commit_and_move(
                        client.clone(),
                        local.clone(),
                        code.clone(),
                        &all,
                        &cell,
                        next,
                        active,
                        on_error,
                        on_notice,
                        reload,
                    );
                }
                Key::ArrowLeft if !editing => {
                    event.prevent_default();
                    if let Some(next) = move_selection(&all, &columns, &cell, 0, -1) {
                        active.set(Some(next));
                    }
                }
                Key::ArrowRight if !editing => {
                    event.prevent_default();
                    if let Some(next) = move_selection(&all, &columns, &cell, 0, 1) {
                        active.set(Some(next));
                    }
                }
                Key::Home if !editing => {
                    event.prevent_default();
                    if let Some(row) = all.iter().position(|row| row_key(row) == cell.row) {
                        if let Some(next) = active_at(&all, &columns, row, 0, false) {
                            active.set(Some(next));
                        }
                    }
                }
                Key::End if !editing => {
                    event.prevent_default();
                    if let Some(row) = all.iter().position(|row| row_key(row) == cell.row) {
                        if let Some(next) =
                            active_at(&all, &columns, row, columns.len().saturating_sub(1), false)
                        {
                            active.set(Some(next));
                        }
                    }
                }
                Key::F2 if !editing && editable(&cell.key) => {
                    event.prevent_default();
                    if let Some(row) = all.iter().find(|row| row_key(row) == cell.row) {
                        let value = row.values.get(&cell.key).cloned().unwrap_or_default();
                        active.set(Some(ActiveCell {
                            draft: value.clone(),
                            original: value,
                            editing: true,
                            ..cell
                        }));
                    }
                }
                Key::Backspace if !editing && editable(&cell.key) => {
                    event.prevent_default();
                    if let Some(row) = all.iter().find(|row| row_key(row) == cell.row) {
                        let original = row.values.get(&cell.key).cloned().unwrap_or_default();
                        active.set(Some(ActiveCell {
                            draft: String::new(),
                            original,
                            editing: true,
                            ..cell
                        }));
                    }
                }
                Key::Delete if !editing && editable(&cell.key) => {
                    event.prevent_default();
                    if let Some(row) = all.iter().find(|row| row_key(row) == cell.row) {
                        if let Some(patch) = cell_patch(row, &cell.key, "") {
                            queue_patches(
                                client.clone(),
                                local.clone(),
                                code.clone(),
                                vec![patch],
                                "Cleared.".to_string(),
                                on_error,
                                on_notice,
                                reload,
                            );
                        }
                    }
                }
                Key::Character(text)
                    if !editing
                        && editable(&cell.key)
                        && !text.is_empty()
                        && !text.chars().any(char::is_control) =>
                {
                    event.prevent_default();
                    if let Some(row) = all.iter().find(|row| row_key(row) == cell.row) {
                        let original = row.values.get(&cell.key).cloned().unwrap_or_default();
                        active.set(Some(ActiveCell {
                            draft: text,
                            original,
                            editing: true,
                            ..cell
                        }));
                    }
                }
                _ => {}
            }
        }
    };

    rsx! {
        div { class: "dc-page",
        PageHead {
            title: "Data Control".to_string(),
            sub: Some(format!(
                "{} joints · {} columns · Excel-style entry",
                total(),
                columns.len()
            )),
            compact: true,
            button { class: "btn", onclick: move |_| reload += 1, "Refresh" }
            button {
                class: "btn",
                "aria-expanded": if picker_open() { "true" } else { "false" },
                onclick: move |_| picker_open.set(!picker_open()),
                "Columns"
            }
            button {
                class: "btn",
                onclick: {
                    let client = client.clone();
                    let local = local.clone();
                    let code = code.clone();
                    move |_| {
                        paste_from_clipboard(
                            client.clone(),
                            local.clone(),
                            code.clone(),
                            rows,
                            hidden,
                            active,
                            on_error,
                            on_notice,
                            reload,
                        );
                    }
                },
                "Paste from Excel"
            }
        }

        if picker_open() {
            div { class: "dc-picker-panel",
                div { class: "dc-picker-head",
                    strong { "Columns" }
                    button {
                        class: "btn ghost sm",
                        onclick: move |_| hidden.set(BTreeSet::new()),
                        "Show all"
                    }
                }
                div { class: "dc-picker-grid",
                    for column in DATA_CONTROL_COLUMNS.iter() {
                        {
                            let fixed = is_frozen(column.key);
                            let checked = fixed || !hidden().contains(column.key);
                            rsx! {
                                label { key: "{column.key}", class: "dc-pick",
                                    input {
                                        r#type: "checkbox",
                                        checked,
                                        disabled: fixed,
                                        onchange: move |_| {
                                            if fixed { return; }
                                            let mut set = hidden.write();
                                            if !set.remove(column.key) {
                                                set.insert(column.key.to_string());
                                                if active().as_ref().is_some_and(|cell| cell.key == column.key) {
                                                    active.set(None);
                                                }
                                            }
                                        }
                                    }
                                    span { "{column.header}" }
                                }
                            }
                        }
                    }
                }
            }
        }

        div { class: "toolbar",
            input {
                class: "inp",
                r#type: "search",
                placeholder: "Search drawing, joint, WPS",
                value: "{search}",
                oninput: move |event| {
                    active.set(None);
                    search.set(event.value());
                    page.set(1);
                }
            }
            input {
                class: "inp",
                placeholder: "Drawing no",
                value: "{drawing}",
                oninput: move |event| {
                    active.set(None);
                    drawing.set(event.value());
                    page.set(1);
                }
            }
            crate::ui::Select {
                value: status(),
                options: status_options,
                on_change: move |next: String| {
                    active.set(None);
                    status.set(next);
                    page.set(1);
                }
            }
            span { class: "result-note num", "Page {current_page} of {page_count}" }
        }


        if let Some(Failure::Forbidden) = failure_now {
            Forbidden {
                title: "Data Control is for project members with QC access.".to_string(),
                detail: Some("Ask an administrator if you need to read or edit this project's QC data.".to_string()),
            }
        } else if let Some(Failure::Server(message)) = failure_now {
            div { class: "banner blocked", role: "alert",
                span { class: "dot", "aria-hidden": "true" }
                span { "{message}" }
            }
        } else if loading() && rows_now.is_empty() {
            SkeletonRows { rows: 8 }
        } else if rows_now.is_empty() {
            EmptyState {
                title: "No joints in Data Control".to_string(),
                detail: Some("Import a Weld Map or clear the filters.".to_string()),
            }
        } else {
            div { class: "card dc-grid-card",
                div {
                    class: "dc-scroll",
                    tabindex: "0",
                    onkeydown: keyboard,
                    div { class: "dc-grid-inner",
                        // Frozen pane. Sticky is on this DIV, not on table cells:
                        // a 104-column table with separate borders cannot keep
                        // header cells and body cells pinned in step.
                        div { class: "dc-left",
                            table { class: "tbl data-control-table dc-left-table",
                                thead {
                                    tr {
                                        for column in columns.iter().filter(|column| is_frozen(column.key)) {
                                            {
                                                let mut head_class = cell_class(*column).to_string();
                                                if active_key == Some(column.key) {
                                                    head_class.push_str(" dc-active-col");
                                                }
                                                rsx! {
                                                    th {
                                                        key: "{column.key}",
                                                        scope: "col",
                                                        class: "{head_class}",
                                                        title: "{column.header}",
                                                        "{column.header}"
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                                tbody {
                                    for (row_index, row) in rows_now.iter().enumerate() {
                                        {
                                            let row_id = row_key(row);
                                            let row_active = active_cell
                                                .as_ref()
                                                .is_some_and(|cell| cell.row == row_id);
                                            rsx! {
                                                tr {
                                                    key: "{row_id}",
                                                    class: if row_active { "dc-active-row" } else { "" },
                                                    for (column_index, column) in columns.iter().enumerate().filter(|(_, column)| is_frozen(column.key)) {
                                                        {
                                                            let key = column.key.to_string();
                                                            let value = row.values.get(column.key).cloned().unwrap_or_default();
                                                            let can_edit = editable(column.key);
                                                            let is_active = active_cell
                                                                .as_ref()
                                                                .is_some_and(|cell| cell.row == row_id && cell.key == key);
                                                            let is_editing = is_active
                                                                && active_cell.as_ref().is_some_and(|cell| cell.editing);
                                                            let input_value = if is_editing {
                                                                active_cell.as_ref().map(|cell| cell.draft.clone()).unwrap_or_default()
                                                            } else {
                                                                value.clone()
                                                            };
                                                            let mut cell_class_name = cell_class(*column).to_string();
                                                            let in_range = selection.is_some_and(|(first_row, last_row, first_column, last_column)| {
                                                                row_index >= first_row
                                                                    && row_index <= last_row
                                                                    && column_index >= first_column
                                                                    && column_index <= last_column
                                                            });
                                                            if in_range {
                                                                cell_class_name.push_str(" dc-selected");
                                                            }
                                                            if !can_edit {
                                                                cell_class_name.push_str(" dc-readonly-cell");
                                                            }
                                                            let row_id = row_id.clone();
                                                            let value_for_click = value.clone();
                                                            let value_for_title = value.clone();
                                                            let mut active_for_cell = active;
                                                            let row_for_click = row_id.clone();
                                                            let key_for_click = key.clone();
                                                            let row_for_input = row_id.clone();
                                                            let key_for_input = key.clone();
                                                            rsx! {
                                                                td {
                                                                    key: "{key}",
                                                                    class: "{cell_class_name}",
                                                                    style: "{width_style(*column)}",
                                                                    if is_active {
                                                                        input {
                                                                            class: "dc-cell-input",
                                                                            value: "{input_value}",
                                                                            readonly: !can_edit || !is_editing,
                                                                            tabindex: "0",
                                                                            title: if can_edit { value_for_title } else { format!("{value_for_title} — append-only QC evidence") },
                                                                            onmounted: move |event| async move {
                                                                                let _ = event.data().set_focus(true).await;
                                                                            },
                                                                            onclick: {
                                                                                move |_| {
                                                                                    if can_edit && !is_editing {
                                                                                        if let Some(current) = active_for_cell.write().as_mut() {
                                                                                            if current.row == row_for_click && current.key == key_for_click {
                                                                                                current.editing = true;
                                                                                            }
                                                                                        }
                                                                                    }
                                                                                }
                                                                            },
                                                                            oninput: {
                                                                                move |event| {
                                                                                    if !can_edit {
                                                                                        return;
                                                                                    }
                                                                                    if let Some(current) = active_for_cell.write().as_mut() {
                                                                                        if current.row == row_for_input && current.key == key_for_input {
                                                                                            current.draft = event.value();
                                                                                            current.editing = true;
                                                                                        }
                                                                                    }
                                                                                }
                                                                            },
                                                                            onblur: {
                                                                                let client = client.clone();
                                                                                let local = local.clone();
                                                                                let code = code.clone();
                                                                                move |_| {
                                                                                    let Some(cell) = active() else { return };
                                                                                    if !cell.dirty() {
                                                                                        return;
                                                                                    }
                                                                                    let all = rows();
                                                                                    let Some(row) = all
                                                                                        .iter()
                                                                                        .find(|row| row_key(row) == cell.row)
                                                                                        .cloned()
                                                                                    else {
                                                                                        return;
                                                                                    };
                                                                                    if let Some(current) = active.write().as_mut() {
                                                                                        if current.row == cell.row && current.key == cell.key {
                                                                                            current.editing = false;
                                                                                        }
                                                                                    }
                                                                                    if let Some(patch) = cell_patch(&row, &cell.key, &cell.draft) {
                                                                                        queue_patches(
                                                                                            client.clone(),
                                                                                            local.clone(),
                                                                                            code.clone(),
                                                                                            vec![patch],
                                                                                            "Saved.".to_string(),
                                                                                            on_error,
                                                                                            on_notice,
                                                                                            reload,
                                                                                        );
                                                                                    }
                                                                                }
                                                                            },
                                                                        }
                                                                    } else {
                                                                        div {
                                                                            class: if can_edit { "dc-cell editable" } else { "dc-cell ro" },
                                                                            role: "gridcell",
                                                                            tabindex: "-1",
                                                                            title: if can_edit { value_for_title } else { format!("{value_for_title} — append-only QC evidence") },
                                                                            onclick: {
                                                                                let value = value_for_click;
                                                                                let mut anchor_for_click = anchor;
                                                                                let row_for_anchor = row_id.clone();
                                                                                let key_for_anchor = key.clone();
                                                                                move |event| {
                                                                                    // Shift+click extends the range; a plain click starts a new one.
                                                                                    if !event.modifiers().shift() || anchor_for_click().is_none() {
                                                                                        anchor_for_click.set(Some(CellRef {
                                                                                            row: row_for_anchor.clone(),
                                                                                            key: key_for_anchor.clone(),
                                                                                        }));
                                                                                    }
                                                                                    active_for_cell.set(Some(ActiveCell {
                                                                                        row: row_id.clone(),
                                                                                        key: key.clone(),
                                                                                        draft: value.clone(),
                                                                                        original: value.clone(),
                                                                                        editing: false,
                                                                                    }));
                                                                                }
                                                                            },
                                                                            "{value}"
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
                        div { class: "dc-right",
                            table { class: "tbl data-control-table dc-right-table",
                                thead {
                                    tr {
                                        for column in columns.iter().filter(|column| !is_frozen(column.key)) {
                                            {
                                                let mut head_class = cell_class(*column).to_string();
                                                if active_key == Some(column.key) {
                                                    head_class.push_str(" dc-active-col");
                                                }
                                                rsx! {
                                                    th {
                                                        key: "{column.key}",
                                                        scope: "col",
                                                        class: "{head_class}",
                                                        style: "{width_style(*column)}",
                                                        title: "{column.header}",
                                                        "{column.header}"
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                        tbody {
                            for (row_index, row) in rows_now.iter().enumerate() {
                                {
                                    let row_id = row_key(row);
                                    let row_active = active_cell
                                        .as_ref()
                                        .is_some_and(|cell| cell.row == row_id);
                                    rsx! {
                                        tr {
                                            key: "{row_id}",
                                            class: if row_active { "dc-active-row" } else { "" },
                                            for (column_index, column) in columns.iter().enumerate().filter(|(_, column)| !is_frozen(column.key)) {
                                                {
                                                    let key = column.key.to_string();
                                                    let value = row.values.get(column.key).cloned().unwrap_or_default();
                                                    let can_edit = editable(column.key);
                                                    let is_active = active_cell
                                                        .as_ref()
                                                        .is_some_and(|cell| cell.row == row_id && cell.key == key);
                                                    let is_editing = is_active
                                                        && active_cell.as_ref().is_some_and(|cell| cell.editing);
                                                    let input_value = if is_editing {
                                                        active_cell.as_ref().map(|cell| cell.draft.clone()).unwrap_or_default()
                                                    } else {
                                                        value.clone()
                                                    };
                                                    let mut cell_class_name = cell_class(*column).to_string();
                                                    let in_range = selection.is_some_and(|(first_row, last_row, first_column, last_column)| {
                                                        row_index >= first_row
                                                            && row_index <= last_row
                                                            && column_index >= first_column
                                                            && column_index <= last_column
                                                    });
                                                    if in_range {
                                                        cell_class_name.push_str(" dc-selected");
                                                    }
                                                    if !can_edit {
                                                        cell_class_name.push_str(" dc-readonly-cell");
                                                    }
                                                    let row_id = row_id.clone();
                                                    let value_for_click = value.clone();
                                                    let value_for_title = value.clone();
                                                    let mut active_for_cell = active;
                                                    let row_for_click = row_id.clone();
                                                    let key_for_click = key.clone();
                                                    let row_for_input = row_id.clone();
                                                    let key_for_input = key.clone();
                                                    rsx! {
                                                        td {
                                                            key: "{key}",
                                                            class: "{cell_class_name}",
                                                            style: "{width_style(*column)}",
                                                            if is_active {
                                                                input {
                                                                    class: "dc-cell-input",
                                                                    value: "{input_value}",
                                                                    readonly: !can_edit || !is_editing,
                                                                    tabindex: "0",
                                                                    title: if can_edit { value_for_title } else { format!("{value_for_title} — append-only QC evidence") },
                                                                    onmounted: move |event| async move {
                                                                        let _ = event.data().set_focus(true).await;
                                                                    },
                                                                    onclick: {
                                                                        move |_| {
                                                                            if can_edit && !is_editing {
                                                                                if let Some(current) = active_for_cell.write().as_mut() {
                                                                                    if current.row == row_for_click && current.key == key_for_click {
                                                                                        current.editing = true;
                                                                                    }
                                                                                }
                                                                            }
                                                                        }
                                                                    },
                                                                    oninput: {
                                                                        move |event| {
                                                                            if !can_edit {
                                                                                return;
                                                                            }
                                                                            if let Some(current) = active_for_cell.write().as_mut() {
                                                                                if current.row == row_for_input && current.key == key_for_input {
                                                                                    current.draft = event.value();
                                                                                    current.editing = true;
                                                                                }
                                                                            }
                                                                        }
                                                                    },
                                                                    onblur: {
                                                                        let client = client.clone();
                                                                        let local = local.clone();
                                                                        let code = code.clone();
                                                                        move |_| {
                                                                            let Some(cell) = active() else { return };
                                                                            if !cell.dirty() {
                                                                                return;
                                                                            }
                                                                            let all = rows();
                                                                            let Some(row) = all
                                                                                .iter()
                                                                                .find(|row| row_key(row) == cell.row)
                                                                                .cloned()
                                                                            else {
                                                                                return;
                                                                            };
                                                                            if let Some(current) = active.write().as_mut() {
                                                                                if current.row == cell.row && current.key == cell.key {
                                                                                    current.editing = false;
                                                                                }
                                                                            }
                                                                            if let Some(patch) = cell_patch(&row, &cell.key, &cell.draft) {
                                                                                queue_patches(
                                                                                    client.clone(),
                                                                                    local.clone(),
                                                                                    code.clone(),
                                                                                    vec![patch],
                                                                                    "Saved.".to_string(),
                                                                                    on_error,
                                                                                    on_notice,
                                                                                    reload,
                                                                                );
                                                                            }
                                                                        }
                                                                    },
                                                                }
                                                            } else {
                                                                div {
                                                                    class: if can_edit { "dc-cell editable" } else { "dc-cell ro" },
                                                                    role: "gridcell",
                                                                    tabindex: "-1",
                                                                    title: if can_edit { value_for_title } else { format!("{value_for_title} — append-only QC evidence") },
                                                                    onclick: {
                                                                        let value = value_for_click;
                                                                        let mut anchor_for_click = anchor;
                                                                        let row_for_anchor = row_id.clone();
                                                                        let key_for_anchor = key.clone();
                                                                        move |event| {
                                                                            // Shift+click extends the range; a plain click starts a new one.
                                                                            if !event.modifiers().shift() || anchor_for_click().is_none() {
                                                                                anchor_for_click.set(Some(CellRef {
                                                                                    row: row_for_anchor.clone(),
                                                                                    key: key_for_anchor.clone(),
                                                                                }));
                                                                            }
                                                                            active_for_cell.set(Some(ActiveCell {
                                                                                row: row_id.clone(),
                                                                                key: key.clone(),
                                                                                draft: value.clone(),
                                                                                original: value.clone(),
                                                                                editing: false,
                                                                            }));
                                                                        }
                                                                    },
                                                                    "{value}"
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
            }

            div { class: "dc-pager",
                button {
                    class: "btn",
                    disabled: current_page <= 1,
                    onclick: move |_| {
                        active.set(None);
                        page -= 1;
                    },
                    "Previous"
                }
                span { class: "muted num", "Page {current_page} of {page_count} · {total()} joints" }
                button {
                    class: "btn",
                    disabled: current_page >= page_count,
                    onclick: move |_| {
                        active.set(None);
                        page += 1;
                    },
                    "Next"
                }
            }
        }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(drawing: &str, joint: &str, version: i32, values: &[(&str, &str)]) -> DataControlRowDto {
        DataControlRowDto {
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
        assert!(editable("fitUpRequestNo"));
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
        let plan = plan_paste(&rows, &columns, 0, 0, &block);
        assert_eq!(plan.cells, 4);
        // The third block row is outside the two-row page, so its three cells
        // are clipped before their read-only middle column can be counted.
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
        let patches = fill_plan(&rows, &columns, (0, 2, 0, 2));
        assert_eq!(patches.len(), 2);
        assert_eq!(patches[0].version, 2);
        assert_eq!(patches[0].values["wpsNo"].as_deref(), Some("WPS-1"));
        assert_eq!(patches[0].values["weldPosition"].as_deref(), Some("3G"));
        assert!(!patches[0].values.contains_key("utResult"));
        assert_eq!(patches[1].version, 3);
        // One selected cell has no range: the cell above is the source.
        let single = fill_plan(&rows, &columns, (1, 1, 0, 0));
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
            drawing_no: "D/1".into(),
            joint_no: "J-1".into(),
            version: 2,
            values: BTreeMap::from([("weldPosition".to_string(), Some("5G".to_string()))]),
            reason: None,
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
