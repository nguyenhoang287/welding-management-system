//! Workbook and report codecs for the Rust server.
//!
//! <para>This crate owns FILE format details only. The meaning of a cell — the
//! header names, source-row numbering, validation and row errors — stays in
//! `wms-core`, so the server cannot drift from the rules the desktop already
//! runs. A workbook becomes a neutral `Grid` and nothing more.</para>

mod excel;
mod report;

pub use wms_core::imports::{Cell, Grid, GridRow};

pub use excel::{
    CellKind, GridStyle, WorkbookError, read_sheet, read_sheet_or_default, write_grid,
    write_grid_styled, write_grids_styled,
};
pub use report::{
    DocumentFormat, RenderedReport, ReportCell, ReportCellStyle, ReportColumn, ReportCounter,
    ReportData, ReportError, ReportFilter, ReportNotes, ReportValue, render_data, render_report,
};
