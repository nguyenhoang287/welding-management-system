//! Shared spreadsheet engine for Data Control and the QC workbooks.
//!
//! Both screens render the same joint rows and use the same Excel-style
//! selection, TSV, paste, fill and outbox rules. The only differences are the
//! visible columns and which cells are editable; callers pass those as a
//! predicate, so a copy/paste fix lands once instead of twice.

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

/// The one cell the keyboard is on. `draft` only differs from `original` while
/// the person is typing; the displayed value always comes from the row unless
/// `editing` is true, so a reload cannot leave a stale value on screen.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ActiveCell {
    pub(crate) row: String,
    pub(crate) key: String,
    pub(crate) draft: String,
    pub(crate) original: String,
    pub(crate) editing: bool,
}

impl ActiveCell {
    pub(crate) fn dirty(&self) -> bool {
        self.editing && self.draft.trim() != self.original.trim()
    }
}

/// The pure rule behind [`fold_draft`]: a cell being edited takes the text on
/// screen; a cell that is not editing keeps what it had. Returns whether it
/// changed anything, so the caller can skip a signal write.
pub(crate) fn fold_typed(cell: &mut ActiveCell, typed: &str) -> bool {
    if !cell.editing || cell.draft == typed {
        return false;
    }
    cell.draft = typed.to_string();
    true
}

/// Fold the text a person has typed into the active cell.
///
/// <para>While a cell is being edited the in-progress text lives in its OWN
/// signal, so a keystroke re-renders one input instead of the whole sheet. The
/// active cell still carries the text that a decision acts on, and every point
/// that DECIDES something (a key, a blur) calls this once first — so the rules
/// below keep reading `ActiveCell.draft` exactly as before.</para>
pub(crate) fn fold_draft(mut active: Signal<Option<ActiveCell>>, draft: Signal<String>) {
    let Some(current) = active() else {
        return;
    };
    if !current.editing {
        return;
    }
    let typed = draft();
    if typed == current.draft {
        return;
    }
    // The cell must not have moved between the two reads; if it did, the text
    // belongs to a cell that is no longer active and is dropped.
    if let Some(stored) = active.write().as_mut()
        && stored.row == current.row
        && stored.key == current.key
    {
        fold_typed(stored, &typed);
    }
}

/// The single input of the cell the keyboard is on.
///
/// <para>It subscribes to the text being typed, which is what keeps a keystroke
/// from rebuilding the 200 x 104 cells around it: the sheet reads the active
/// CELL (it moves rarely) and this component reads the CELL'S TEXT (it changes
/// on every character). Its markup and behaviour are byte-identical to the
/// inline input it replaced.</para>
#[component]
pub(crate) fn ActiveCellInput(
    /// Shown while the cell is selected but not yet being edited.
    value: String,
    can_edit: bool,
    editing: bool,
    title: String,
    draft: Signal<String>,
    on_input: EventHandler<String>,
    on_click: EventHandler<()>,
    on_blur: EventHandler<()>,
) -> Element {
    // Reading the draft only while editing is what keeps this component — and
    // not the sheet — the subscriber of the text being typed.
    let shown = if editing { draft() } else { value };
    rsx! {
        input {
            class: "dc-cell-input",
            value: "{shown}",
            readonly: !can_edit || !editing,
            tabindex: "0",
            title: "{title}",
            onmounted: move |event| async move {
                let _ = event.data().set_focus(true).await;
            },
            onclick: move |_| on_click.call(()),
            oninput: move |event| on_input.call(event.value()),
            onblur: move |_| on_blur.call(()),
        }
    }
}

/// The fixed corner of a Shift+click range. ActiveCell stays the moving end,
/// so every existing arrow/Tab handler keeps working without knowing about a
/// selection.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CellRef {
    pub(crate) row: String,
    pub(crate) key: String,
}

/// What the shared selection rules need from a column: a stable key.
///
/// <para>Data Control and the QC workbooks pass the static catalogue
/// (`ColumnSpec`, keys are `&'static str`). The Weld Map's columns are a project
/// setting, so its keys are runtime `String`s and it brings its own column type.
/// Without this trait the Excel rules would have to be copied per key type.</para>
pub(crate) trait SheetColumn {
    fn key(&self) -> &str;
}

impl SheetColumn for ColumnSpec {
    fn key(&self) -> &str {
        self.key
    }
}

/// Inclusive rectangle of a selection in visible-grid indices. Both corners
/// must still be on this page; a stale corner simply means no range.
pub(crate) fn selection_bounds<R: SheetRow, C: SheetColumn>(
    anchor: &CellRef,
    focus: &ActiveCell,
    rows: &[R],
    columns: &[C],
) -> Option<(usize, usize, usize, usize)> {
    let anchor_row = rows.iter().position(|row| row_key(row) == anchor.row)?;
    let focus_row = rows.iter().position(|row| row_key(row) == focus.row)?;
    let anchor_column = columns
        .iter()
        .position(|column| column.key() == anchor.key)?;
    let focus_column = columns
        .iter()
        .position(|column| column.key() == focus.key)?;
    Some((
        anchor_row.min(focus_row),
        anchor_row.max(focus_row),
        anchor_column.min(focus_column),
        anchor_column.max(focus_column),
    ))
}

/// A range as Excel writes it: tabs between columns, newlines between rows and
/// quoted fields when a value contains a tab, a newline or a quote.
pub(crate) fn selection_tsv<R: SheetRow, C: SheetColumn>(
    rows: &[R],
    columns: &[C],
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
            let value = row.text(column.key());
            if value.chars().any(|c| matches!(c, '\t' | '\n' | '\r' | '"')) {
                out.push('"');
                out.push_str(&value.replace('"', "\"\""));
                out.push('"');
            } else {
                out.push_str(&value);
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
            })
        })
        .collect()
}

/// One pending PATCH. The outbox stores the method and body, so this screen
/// reuses the same drain as every other write; no new outbox command exists.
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

pub(crate) fn width_style(column: ColumnSpec, frozen: bool) -> String {
    // Frozen columns take their width from CSS; an inline catalogue width
    // would silently move the seam between the two panes.
    if frozen {
        return String::new();
    }
    let px = (column.width * 7.0).clamp(60.0, 320.0);
    format!("min-width:{px:.0}px;max-width:{px:.0}px;")
}

pub(crate) fn cell_class(column: ColumnSpec) -> &'static str {
    match column.key {
        "isSubcontractor" => "dc-sub",
        "facility" => "dc-facility",
        "drawingNo" => "dc-drawing",
        "jointNo" => "dc-joint",
        _ => "",
    }
}

pub(crate) fn visible_columns(
    columns: &[ColumnSpec],
    hidden: &BTreeSet<String>,
) -> Vec<ColumnSpec> {
    columns
        .iter()
        .copied()
        .filter(|column| !hidden.contains(column.key))
        .collect()
}

/// What the shared selection rules need from a row: a stable key and the text
/// one column shows. Data Control's row is the original implementation; a
/// read-only sheet (Production) brings its own row type without copying the
/// Excel rules.
pub(crate) trait SheetRow {
    fn key(&self) -> String;
    fn text(&self, column: &str) -> String;
}

impl SheetRow for DataControlRowDto {
    fn key(&self) -> String {
        format!("{}/{}", self.drawing_no, self.joint_no)
    }

    fn text(&self, column: &str) -> String {
        self.values.get(column).cloned().unwrap_or_default()
    }
}

impl<T: SheetRow> SheetRow for &T {
    fn key(&self) -> String {
        (*self).key()
    }

    fn text(&self, column: &str) -> String {
        (*self).text(column)
    }
}

pub(crate) fn row_key<R: SheetRow>(row: &R) -> String {
    row.key()
}

pub(crate) fn active_at<R: SheetRow, C: SheetColumn>(
    rows: &[R],
    columns: &[C],
    row: usize,
    column: usize,
    editing: bool,
) -> Option<ActiveCell> {
    let row = rows.get(row)?;
    let column = columns.get(column)?;
    let value = row.text(column.key());
    Some(ActiveCell {
        row: row.key(),
        key: column.key().to_string(),
        draft: value.clone(),
        original: value,
        editing,
    })
}

/// One step of arrow navigation. The target is clamped, not wrapped: an arrow
/// at the edge of the sheet stays put exactly like Excel.
pub(crate) fn move_selection<R: SheetRow, C: SheetColumn>(
    rows: &[R],
    columns: &[C],
    cell: &ActiveCell,
    delta_row: i32,
    delta_column: i32,
) -> Option<ActiveCell> {
    let row = rows.iter().position(|row| row_key(row) == cell.row)?;
    let column = columns.iter().position(|column| column.key() == cell.key)?;
    let next_row = (row as i32 + delta_row).clamp(0, rows.len() as i32 - 1) as usize;
    let next_column = (column as i32 + delta_column).clamp(0, columns.len() as i32 - 1) as usize;
    active_at(rows, columns, next_row, next_column, false)
}

/// Tab skips columns the server refuses. Enter still moves one row down the
/// same column, because every row has the same editable columns.
pub(crate) fn tab_target<R: SheetRow, C: SheetColumn>(
    editable: &dyn Fn(&str) -> bool,
    rows: &[R],
    columns: &[C],
    cell: &ActiveCell,
    forward: bool,
) -> Option<ActiveCell> {
    let row = rows.iter().position(|row| row_key(row) == cell.row)?;
    let column = columns.iter().position(|column| column.key() == cell.key)?;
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
        if editable(columns[column].key()) {
            return active_at(rows, columns, row, column, false);
        }
    }
    None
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
/// counted so the toast can say what was skipped instead of silently losing it.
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
        })
        .collect();
    plan
}

/// Excel writes a quoted field when it contains a tab or newline; a plain
/// split would cut those cells in half. CRLF and the trailing newline Excel
/// adds are both accepted.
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
/// refusal is parked in the queue. Reading the queue back is what lets this
/// screen say "Saved" only when the row actually reached the server. A conflict
/// is named here too, because the Waiting screen is no longer in the sidebar.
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

/// The outbox endpoint and the two UI callbacks every grid write needs.
/// Grouping them keeps paste/fill at a readable arity; `Clone` lets each
/// closure take its own copy.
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
        // One transaction and one queue-limit check for the whole paste: a
        // 200-row paste used to be 200 commits.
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
        // Only this paste's rows: the queue can hold every unsent change of the
        // app, and reading it all (bodies included) just to classify these keys
        // was the slow part.
        let key_list: Vec<String> = keys.iter().cloned().collect();
        let pending = local.pending_by_keys(&key_list).await.unwrap_or_default();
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
    let GridWrite {
        client,
        local,
        project_code,
        on_error,
        on_notice,
        reload,
    } = write;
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
        queue_patches(
            GridWrite {
                client,
                local,
                project_code,
                on_error,
                on_notice,
                reload,
            },
            vec![patch],
            "Saved.".to_string(),
        );
    }
}

pub(crate) fn paste_from_clipboard(
    editable: &dyn Fn(&str) -> bool,
    read_only: bool,
    columns: Vec<ColumnSpec>,
    write: GridWrite,
    rows: Signal<Vec<DataControlRowDto>>,
    mut active: Signal<Option<ActiveCell>>,
) {
    let GridWrite {
        client,
        local,
        project_code,
        on_error,
        on_notice,
        reload,
    } = write;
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
    // Keep the anchor selected; the reload paints the values the server stored.
    active.set(Some(ActiveCell {
        editing: false,
        ..cell
    }));
    queue_patches(
        GridWrite {
            client,
            local,
            project_code,
            on_error,
            on_notice,
            reload,
        },
        plan.patches,
        success,
    );
}

/// Ctrl+C replaces the browser context menu's Copy. A copy always produces
/// TSV, so a range pasted into Excel lands in the same cells it came from.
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
        Ok(()) => on_notice.call(format!("Copied {cells} cell(s).")),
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
    let GridWrite {
        client,
        local,
        project_code,
        on_error,
        on_notice,
        reload,
    } = write;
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
        GridWrite {
            client,
            local,
            project_code,
            on_error,
            on_notice,
            reload,
        },
        patches,
        format!("Filled {written} cell(s) from the cell above."),
    );
}

/// The sheet's row height is fixed by CSS (`.data-control-table td`), so the
/// visible window is arithmetic and every row costs the same.
pub(crate) const ROW_HEIGHT: f64 = 28.0;
/// Rows kept above and below the viewport so a fast scroll never shows a gap.
pub(crate) const ROW_OVERSCAN: usize = 8;

/// The rows of a long table that have to exist in the DOM: everything the
/// viewport can show, plus `overscan` rows on each side so a fast scroll never
/// reveals an empty band.
///
/// A 232-row sheet of 104 columns is ~50k cells; building them all costs half a
/// second per page change, and only ~25 rows are ever visible. The rows outside
/// the window are replaced by two spacer rows that keep the scroll height
/// exactly what it was.
pub fn row_window(
    scroll_top: f64,
    viewport_height: f64,
    row_count: usize,
    row_height: f64,
    overscan: usize,
) -> (usize, usize) {
    if row_count == 0 || row_height <= 0.0 {
        return (0, row_count);
    }
    let first = (scroll_top.max(0.0) / row_height).floor() as usize;
    // `+ 1` covers a viewport that ends mid-row.
    let visible = (viewport_height.max(0.0) / row_height).ceil() as usize + 1;
    let start = first.saturating_sub(overscan).min(row_count);
    let end = first
        .saturating_add(visible)
        .saturating_add(overscan)
        .min(row_count);
    (start, end)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_row_window_covers_the_viewport_and_clamps_to_the_sheet() {
        // Top of a 232-row sheet, 560px of viewport, 28px rows, 6 rows of margin.
        assert_eq!(row_window(0.0, 560.0, 232, 28.0, 6), (0, 27));
        // Scrolled into the middle: the window follows, never empty.
        assert_eq!(row_window(2_800.0, 560.0, 232, 28.0, 6), (94, 127));
        // Near the bottom it stops at the last row instead of running past it.
        assert_eq!(row_window(6_400.0, 560.0, 232, 28.0, 6), (222, 232));
        // Nothing to show, and a degenerate height, keep the whole list.
        assert_eq!(row_window(0.0, 560.0, 0, 28.0, 6), (0, 0));
        assert_eq!(row_window(100.0, 560.0, 40, 0.0, 6), (0, 40));
    }

    fn editing_cell(draft: &str) -> ActiveCell {
        ActiveCell {
            row: "WM-1|J-1".into(),
            key: "notes".into(),
            draft: draft.into(),
            original: "old".into(),
            editing: true,
        }
    }

    #[test]
    fn folding_gives_the_typed_text_to_the_cell_that_is_being_edited() {
        let mut cell = editing_cell("old");
        assert!(fold_typed(&mut cell, "old value typed"));
        assert_eq!(cell.draft, "old value typed");
        // The commit rules read `dirty()` off exactly this field.
        assert!(cell.dirty());
    }

    #[test]
    fn folding_leaves_a_cell_that_is_not_being_edited_alone() {
        let mut cell = ActiveCell {
            editing: false,
            ..editing_cell("old")
        };
        assert!(!fold_typed(&mut cell, "typed elsewhere"));
        assert_eq!(cell.draft, "old");
        assert!(!cell.dirty());
    }

    #[test]
    fn folding_the_same_text_is_not_a_change() {
        let mut cell = ActiveCell {
            draft: "old".into(),
            ..editing_cell("old")
        };
        assert!(!fold_typed(&mut cell, "old"));
        assert_eq!(cell.draft, "old");
        assert!(!cell.dirty(), "an untouched cell must not look edited");

        // Whitespace-only edits are still not a change for the commit rule,
        // which is why `dirty()` trims: folding must preserve that.
        let mut spaced = editing_cell("old");
        assert!(fold_typed(&mut spaced, " old "));
        assert!(!spaced.dirty());
    }
}
