//! Unified spreadsheet engine shared by every Excel-style desktop screen:
//! Data Control, QC workbooks, Production, Weld Map, Quality, Registers, and WPS.

mod master;
mod model;
mod outbox;
mod state;
#[cfg(test)]
mod tests;
mod view;

pub(crate) use master::{MasterGrid, MasterGridKind};
#[allow(unused_imports)]
pub(crate) use model::{
    ActiveCell, ActiveCellInput, CellRef, GridColumn, ROW_HEIGHT, ROW_OVERSCAN, SheetColumn,
    SheetRow, active_at, cell_class, fold_draft, move_selection, row_edge, row_key, row_window,
    selection_bounds, selection_tsv, tab_target, visible_columns, width_style, window_with_active,
};
#[allow(unused_imports)]
pub(crate) use outbox::{
    GridWrite, PastePlan, PendingDataControlWrite, QueueOutcome, cell_patch, commit_and_move,
    copy_selection, fill_down, fill_plan, parse_tsv, plan_paste, queue_outcome, queue_patches,
};
#[allow(unused_imports)]
pub(crate) use state::{
    SheetNav, SheetState, handle_readonly_keydown, sheet_nav, starts_selection,
};
#[allow(unused_imports)]
pub(crate) use view::{
    FlatSheetOptions, SheetPager, SplitSheetOptions, render_column_picker, render_flat_sheet,
    render_split_sheet,
};
