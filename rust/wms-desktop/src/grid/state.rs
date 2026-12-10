//! Reactive sheet state and shared read-only keyboard navigation.
//!
//! Every Excel-style screen in the desktop client owns the same five signals
//! (active cell, Shift+click anchor, isolated typing draft, scroll offset, and
//! viewport height) plus stale-selection cleanup and virtualized row windowing.

use dioxus::prelude::*;

use super::model::{
    ActiveCell, CellRef, ROW_HEIGHT, ROW_OVERSCAN, SheetColumn, SheetRow, active_at,
    move_selection, row_edge, row_window, tab_target, window_with_active,
};
use super::outbox::copy_selection;

/// Reactive state bundle shared by every spreadsheet screen.
#[derive(Clone, Copy)]
pub(crate) struct SheetState {
    pub(crate) active: Signal<Option<ActiveCell>>,
    pub(crate) anchor: Signal<Option<CellRef>>,
    /// Kept separate from `active` so a keystroke re-renders `ActiveCellInput`
    /// instead of the whole sheet. Always call `fold_draft` before inspecting
    /// `ActiveCell.draft` on editable sheets.
    pub(crate) draft: Signal<String>,
    pub(crate) scroll_top: Signal<f64>,
    pub(crate) viewport_h: Signal<f64>,
}

impl SheetState {
    pub(crate) fn use_init() -> Self {
        Self {
            active: use_signal(|| None::<ActiveCell>),
            anchor: use_signal(|| None::<CellRef>),
            draft: use_signal(String::new),
            scroll_top: use_signal(|| 0f64),
            viewport_h: use_signal(|| 1000f64),
        }
    }

    /// Clear `active` and `anchor` whenever the rows underneath change and the
    /// referenced row disappears (page turn, filter change, deletion).
    pub(crate) fn use_sync_selection<F>(mut self, has_row: F)
    where
        F: Fn(&str) -> bool + Copy + 'static,
    {
        use_effect(move || {
            let stale = self
                .active
                .read()
                .as_ref()
                .is_some_and(|cell| !has_row(&cell.row));
            if stale {
                self.active.set(None);
            }
        });
        use_effect(move || {
            let stale = self
                .anchor
                .read()
                .as_ref()
                .is_some_and(|cell| !has_row(&cell.row));
            if stale {
                self.anchor.set(None);
            }
        });
    }

    /// Memoized visible row window so scrolling only triggers a table repaint
    /// when the window crosses a row boundary.
    pub(crate) fn use_row_window<F>(self, row_count: F) -> Memo<(usize, usize)>
    where
        F: Fn() -> usize + 'static,
    {
        use_memo(move || {
            row_window(
                (self.scroll_top)(),
                (self.viewport_h)(),
                row_count(),
                ROW_HEIGHT,
                ROW_OVERSCAN,
            )
        })
    }

    pub(crate) fn clear_active(mut self) {
        self.active.set(None);
    }

    #[allow(dead_code)]
    pub(crate) fn clear_selection(mut self) {
        self.active.set(None);
        self.anchor.set(None);
    }

    pub(crate) fn window_for<R: SheetRow>(
        self,
        window: (usize, usize),
        rows: &[R],
        active: Option<&ActiveCell>,
    ) -> (usize, usize) {
        window_with_active(window, rows, active)
    }
}

/// Pure navigation intent for one keypress on a read-only Excel-style sheet.
#[allow(dead_code)]
#[derive(Debug, PartialEq)]
pub(crate) enum SheetNav {
    Move(Option<ActiveCell>),
    Copy,
    Clear,
    Activate,
    Ignore,
}

/// Keys that start a selection at cell (0, 0) when nothing is selected yet.
#[allow(dead_code)]
pub(crate) fn starts_selection(key: &Key) -> bool {
    matches!(
        key,
        Key::ArrowDown | Key::ArrowUp | Key::ArrowLeft | Key::ArrowRight | Key::Tab
    )
}

/// Pure cursor movement rule shared by Production, Weld Map, Quality, and
/// Registers. What `Activate` (Enter) does is decided by each screen.
#[allow(dead_code)]
pub(crate) fn sheet_nav<R: SheetRow, C: SheetColumn>(
    rows: &[R],
    columns: &[C],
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
        Key::Tab => SheetNav::Move(tab_target(&|_| true, rows, columns, cell, !shift)),
        Key::ArrowDown => SheetNav::Move(move_selection(rows, columns, cell, 1, 0)),
        Key::ArrowUp => SheetNav::Move(move_selection(rows, columns, cell, -1, 0)),
        Key::ArrowLeft => SheetNav::Move(move_selection(rows, columns, cell, 0, -1)),
        Key::ArrowRight => SheetNav::Move(move_selection(rows, columns, cell, 0, 1)),
        Key::Home => SheetNav::Move(row_edge(rows, columns, cell, false)),
        Key::End => SheetNav::Move(row_edge(rows, columns, cell, true)),
        _ => SheetNav::Ignore,
    }
}

/// Standard keyboard handler for read-only Excel-style sheets.
#[allow(dead_code)]
pub(crate) fn handle_readonly_keydown<R: SheetRow, C: SheetColumn>(
    event: KeyboardEvent,
    mut state: SheetState,
    rows: &[R],
    columns: &[C],
    on_error: EventHandler<String>,
    on_notice: EventHandler<String>,
    on_activate: impl FnOnce(&ActiveCell),
) {
    let key = event.key();
    let Some(cell) = (state.active)() else {
        if starts_selection(&key) {
            event.prevent_default();
            if let Some(first) = active_at(rows, columns, 0, 0, false) {
                state.active.set(Some(first));
            }
        }
        return;
    };
    let modifiers = event.modifiers();
    if !modifiers.ctrl() && (modifiers.alt() || modifiers.meta()) {
        return;
    }
    match sheet_nav(
        rows,
        columns,
        &cell,
        &key,
        modifiers.ctrl(),
        modifiers.shift(),
    ) {
        SheetNav::Copy => {
            event.prevent_default();
            let corner = (state.anchor)().unwrap_or(CellRef {
                row: cell.row.clone(),
                key: cell.key.clone(),
            });
            copy_selection(rows, columns, &corner, &cell, on_error, on_notice);
        }
        SheetNav::Clear => {
            event.prevent_default();
            state.clear_selection();
        }
        SheetNav::Activate => {
            event.prevent_default();
            on_activate(&cell);
        }
        SheetNav::Move(next) => {
            event.prevent_default();
            if let Some(next) = next {
                state.active.set(Some(next));
            }
        }
        SheetNav::Ignore => {}
    }
}
