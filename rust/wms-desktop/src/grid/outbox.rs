//! Outbox writes, clipboard TSV copy/paste, and Excel fill-down for Data Control
//! and the QC workbooks.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use chrono::{DateTime, Utc};
use dioxus::prelude::*;
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use wms_api::WmsApi;
use wms_contract::columns::ColumnSpec;
use wms_contract::data_control::{DataControlPatch, DataControlRowDto};
use wms_storage::SqliteStore;
use wms_sync::{OutboxEntry, OutboxStatus, SyncStore, resource_key};

use super::model::{
    ActiveCell, CellRef, SheetColumn, SheetRow, row_key, selection_bounds, selection_tsv,
};

/// Excel's Ctrl+D copies the top row of a range down. With one cell selected
/// there is no range, so the cell directly above is the source. Read-only
/// columns are skipped because QC evidence is append-only.
pub(crate) fn fill_plan(
    editable: &dyn Fn(&str) -> bool,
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
    // One patch per row, same shape as plan_paste, so a failed PATCH retries as
    // one unit instead of half a filled row landing twice.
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
                report_versions: row.report_versions.clone(),
            })
        })
        .collect()
}

/// One pending PATCH. The outbox stores method and body, reusing the same drain
/// pipeline as every other desktop write.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct PendingDataControlWrite {
    pub(crate) id: String,
    pub(crate) project_code: String,
    pub(crate) request: DataControlPatch,
    pub(crate) idempotency_key: String,
    pub(crate) resource_key: String,
    pub(crate) body: Vec<u8>,
    pub(crate) status: OutboxStatus,
    pub(crate) attempts: i32,
    pub(crate) next_retry_at: Option<DateTime<Utc>>,
    pub(crate) last_error: Option<String>,
    pub(crate) created_at: DateTime<Utc>,
}

impl PendingDataControlWrite {
    pub(crate) fn new(
        project_code: String,
        request: DataControlPatch,
    ) -> Result<Self, serde_json::Error> {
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

    pub(crate) fn path(&self) -> String {
        path_for(&self.project_code)
    }

    pub(crate) fn to_entry(&self) -> OutboxEntry {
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

pub(crate) fn path_for(project_code: &str) -> String {
    format!(
        "/api/v1/projects/{}/data-control/rows",
        urlencoding::encode(project_code)
    )
}

pub(crate) fn cell_patch(
    row: &DataControlRowDto,
    key: &str,
    value: &str,
) -> Option<DataControlPatch> {
    let cleaned = value.trim();
    let current = row.values.get(key).map(String::as_str).unwrap_or("").trim();
    if cleaned == current {
        return None;
    }
    Some(DataControlPatch {
        drawing_no: row.drawing_no.clone(),
        joint_no: row.joint_no.clone(),
        version: row.version,
        report_versions: row.report_versions.clone(),
        values: BTreeMap::from([(
            key.to_string(),
            (!cleaned.is_empty()).then(|| cleaned.to_string()),
        )]),
    })
}

#[derive(Debug, Default, PartialEq)]
pub(crate) struct PastePlan {
    pub(crate) patches: Vec<DataControlPatch>,
    pub(crate) cells: usize,
    pub(crate) read_only: usize,
    pub(crate) clipped: usize,
}

/// Map a clipboard block onto the visible grid, starting at `anchor`. Only the
/// changed, editable cells become patches; read-only and out-of-page cells are
/// counted so the toast reports what was skipped.
pub(crate) fn plan_paste(
    editable: &dyn Fn(&str) -> bool,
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
            report_versions: rows[row_index].report_versions.clone(),
        })
        .collect();
    plan
}

/// Excel writes a quoted field when it contains a tab or newline; a plain split
/// would cut those cells in half. CRLF and the trailing newline are accepted.
pub(crate) fn parse_tsv(text: &str) -> Vec<Vec<String>> {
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
pub(crate) enum QueueOutcome {
    Sent,
    Waiting,
    Refused(String),
}

/// `drain_outbox` returns `Ok` even when the server refuses an entry: the
/// refusal stays parked in the queue. Reading the queue back ensures we report
/// "Saved" only when the row reached the server.
pub(crate) fn queue_outcome(pending: &[OutboxEntry], keys: &BTreeSet<String>) -> QueueOutcome {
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

/// The outbox endpoint and UI callbacks every grid write needs.
#[derive(Clone)]
pub(crate) struct GridWrite {
    pub(crate) client: Arc<WmsApi>,
    pub(crate) local: Arc<SqliteStore>,
    pub(crate) project_code: String,
    pub(crate) on_error: EventHandler<String>,
    pub(crate) on_notice: EventHandler<String>,
    pub(crate) reload: Signal<u32>,
}

impl GridWrite {
    pub(crate) fn new(
        client: Arc<WmsApi>,
        local: Arc<SqliteStore>,
        project_code: String,
        on_error: EventHandler<String>,
        on_notice: EventHandler<String>,
        reload: Signal<u32>,
    ) -> Self {
        Self {
            client,
            local,
            project_code,
            on_error,
            on_notice,
            reload,
        }
    }
}

pub(crate) fn queue_patches(write: GridWrite, patches: Vec<DataControlPatch>, success: String) {
    let GridWrite {
        client,
        local,
        project_code,
        on_error,
        on_notice,
        mut reload,
    } = write;
    if patches.is_empty() {
        return;
    }
    spawn(async move {
        let mut keys = BTreeSet::new();
        let mut entries = Vec::with_capacity(patches.len());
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
            entries.push(client.stamp_entry(write.to_entry()));
        }
        // One transaction and one queue-limit check for the whole paste.
        if let Err(error) = local.enqueue_batch(entries).await {
            on_error.call(format!(
                "This change could not be saved on this computer. {error}"
            ));
            reload += 1;
            return;
        }
        if let Err(error) = client.drain_outbox(local.as_ref()).await {
            on_error.call(error.to_string());
            reload += 1;
            return;
        }
        let key_list: Vec<String> = keys.iter().cloned().collect();
        let pending = match local.pending_by_keys(&key_list).await {
            Ok(pending) => pending,
            Err(error) => {
                on_error.call(format!("The edits were queued locally, but their server status could not be confirmed: {error}"));
                reload += 1;
                return;
            }
        };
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

pub(crate) fn commit_and_move(
    write: GridWrite,
    rows: &[DataControlRowDto],
    cell: &ActiveCell,
    next: Option<ActiveCell>,
    mut active: Signal<Option<ActiveCell>>,
) {
    let patch = cell
        .dirty()
        .then(|| {
            rows.iter()
                .find(|row| row_key(row) == cell.row)
                .and_then(|row| cell_patch(row, &cell.key, &cell.draft))
        })
        .flatten();
    // Move BEFORE the old input unmounts so its blur handler sees the new cell
    // and never queues the same edit twice.
    match next {
        Some(next) => active.set(Some(next)),
        None => {
            if let Some(current) = active.write().as_mut()
                && current.row == cell.row
                && current.key == cell.key
            {
                current.editing = false;
                current.draft = current.original.clone();
            }
        }
    }
    if let Some(patch) = patch {
        queue_patches(write, vec![patch], "Saved.".to_string());
    }
}

pub(crate) fn paste_from_clipboard(
    editable: &dyn Fn(&str) -> bool,
    read_only: bool,
    columns: Vec<ColumnSpec>,
    write: GridWrite,
    rows: Signal<Vec<DataControlRowDto>>,
    mut active: Signal<Option<ActiveCell>>,
    mut draft: Signal<String>,
) {
    let on_error = write.on_error;
    let on_notice = write.on_notice;
    if read_only {
        on_error.call("This grid is read-only.".into());
        return;
    }
    let Some(cell) = active() else {
        on_error.call("Click the cell where the paste should start, then paste again.".into());
        return;
    };
    if !editable(&cell.key) {
        on_error.call("Paste starts in a read-only column. Select an editable cell first.".into());
        return;
    }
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
        // A single value is a normal edit: keep it in `draft` + `active` so
        // Enter commits it and Escape abandons it.
        let value = block[0][0].clone();
        let original = rows[row_index]
            .values
            .get(&cell.key)
            .cloned()
            .unwrap_or_default();
        draft.set(value.clone());
        active.set(Some(ActiveCell {
            row: cell.row,
            key: cell.key,
            draft: value,
            original,
            editing: true,
        }));
        return;
    }
    let plan = plan_paste(editable, &rows, &columns, row_index, column_index, &block);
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
    active.set(Some(ActiveCell {
        editing: false,
        ..cell
    }));
    queue_patches(write, plan.patches, success);
}

/// Ctrl+C replaces the browser context menu's Copy. A copy always produces TSV
/// so a range pasted into Excel lands in the same cells it came from.
pub(crate) fn copy_selection<R: SheetRow, C: SheetColumn>(
    rows: &[R],
    columns: &[C],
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
        Ok(()) => {
            let notice = try_consume_context::<crate::window::ClipboardNotice>()
                .map_or(on_notice, |local| local.0);
            notice.call(format!("Copied {}.", crate::ui::counted(cells, "cell")));
        }
        Err(error) => on_error.call(error),
    }
}

pub(crate) fn fill_down(
    editable: &dyn Fn(&str) -> bool,
    write: GridWrite,
    rows: &[DataControlRowDto],
    columns: &[ColumnSpec],
    anchor: &CellRef,
    cell: &ActiveCell,
) {
    let on_notice = write.on_notice;
    let Some(bounds) = selection_bounds(anchor, cell, rows, columns) else {
        return;
    };
    let patches = fill_plan(editable, rows, columns, bounds);
    if patches.is_empty() {
        on_notice.call("Nothing to fill from the cell above.".into());
        return;
    }
    let written = patches.len();
    queue_patches(
        write,
        patches,
        format!("Filled {written} cell(s) from the cell above."),
    );
}
