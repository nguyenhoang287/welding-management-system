//! Core spreadsheet data types, cell geometry, and the isolated typing input.
//!
//! Keeping `ActiveCellInput` as the sole subscriber to the `draft` signal while
//! typing ensures a keystroke re-renders one `<input>` instead of rebuilding
//! thousands of surrounding table cells.

use std::collections::BTreeSet;

use dioxus::prelude::*;
use wms_contract::columns::ColumnSpec;
use wms_contract::data_control::DataControlRowDto;

/// The sheet's row height is fixed by CSS (`.data-control-table td`), so the
/// visible window is arithmetic and every row costs the same.
pub(crate) const ROW_HEIGHT: f64 = 28.0;

/// Rows kept above and below the viewport so a fast scroll never shows a gap.
pub(crate) const ROW_OVERSCAN: usize = 8;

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
/// While a cell is being edited the in-progress text lives in its OWN signal, so
/// a keystroke re-renders one input instead of the whole sheet. Every point
/// that DECIDES something (a key, a blur, click-to-edit) calls this once first
/// so commit rules read the latest typed text off `ActiveCell.draft`.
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
/// It subscribes to the text being typed, which is what keeps a keystroke from
/// rebuilding the 200 x 104 cells around it: the sheet reads the active CELL
/// (it moves rarely) and this component reads the CELL'S TEXT (it changes on
/// every character).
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

/// The fixed corner of a Shift+click range. `ActiveCell` stays the moving end,
/// so arrow/Tab handlers keep working without knowing about a selection.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CellRef {
    pub(crate) row: String,
    pub(crate) key: String,
}

/// What the shared selection rules need from a column: a stable key.
///
/// Static catalogues (`ColumnSpec`) have `&'static str` keys while Weld Map
/// columns come from project settings with runtime `String` keys.
pub(crate) trait SheetColumn {
    fn key(&self) -> &str;
}

/// Rendering metadata for a sheet column so one generic table renderer serves
/// static catalogues, runtime Weld Map columns, and the flat WPS grid alike.
pub(crate) trait GridColumn: SheetColumn {
    fn header(&self) -> &str;

    fn td_class(&self) -> &'static str {
        ""
    }

    fn width_style(&self, css_frozen_widths: bool, is_frozen: bool) -> String;

    fn numeric(&self) -> bool {
        false
    }
}

impl SheetColumn for ColumnSpec {
    fn key(&self) -> &str {
        self.key
    }
}

impl GridColumn for ColumnSpec {
    fn header(&self) -> &str {
        self.header
    }

    fn td_class(&self) -> &'static str {
        cell_class(*self)
    }

    fn width_style(&self, css_frozen_widths: bool, is_frozen: bool) -> String {
        width_style(*self, css_frozen_widths && is_frozen)
    }
}

/// What the shared selection rules need from a row: a stable key and the text
/// one column shows.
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

pub(crate) fn width_style(column: ColumnSpec, frozen: bool) -> String {
    // Frozen columns with CSS width rules omit an inline catalogue width so
    // the seam between the frozen and scrolling panes cannot drift.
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

/// Tab skips columns the caller marks non-editable. Enter moves vertically.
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

/// Home/End: the first or last column of the current row, like Excel.
pub(crate) fn row_edge<R: SheetRow, C: SheetColumn>(
    rows: &[R],
    columns: &[C],
    cell: &ActiveCell,
    last: bool,
) -> Option<ActiveCell> {
    let row = rows.iter().position(|row| row_key(row) == cell.row)?;
    let column = if last {
        columns.len().saturating_sub(1)
    } else {
        0
    };
    active_at(rows, columns, row, column, false)
}

/// Keep the viewport plus at most one off-screen active row. A selected
/// cell can retain focus (and an editor stay mounted) without rendering the
/// intervening rows. Each index carries the number of skipped rows before it.
pub(crate) fn virtual_rows<R: SheetRow>(
    window: (usize, usize),
    rows: &[R],
    active: Option<&ActiveCell>,
) -> Vec<(usize, usize)> {
    let start = window.0.min(rows.len());
    let end = window.1.clamp(start, rows.len());
    let pinned = active
        .and_then(|cell| rows.iter().position(|row| row_key(row) == cell.row))
        .filter(|index| !(start..end).contains(index));
    let mut visible: Vec<_> = (start..end).collect();
    if let Some(index) = pinned {
        if index < start {
            visible.insert(0, index);
        } else {
            visible.push(index);
        }
    }
    let mut next = 0;
    visible
        .into_iter()
        .map(|index| {
            let skipped = index - next;
            next = index + 1;
            (index, skipped)
        })
        .collect()
}

/// The rows of a long table that must exist in the DOM: everything the viewport
/// can show, plus `overscan` rows on each side so a fast scroll never reveals
/// an empty band. Rows outside the window become spacer height.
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
