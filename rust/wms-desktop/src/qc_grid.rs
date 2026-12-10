//! The shared Excel-style grid for the three QC workbooks and Weld Summary.
//!
//! One engine (`crate::grid::MasterGrid`), four catalogues: Fit-up (21),
//! Visual (31), NDT Request (23), and Weld Summary (36). Every grid freezes
//! the four identity columns and keeps QC evidence read-only.

use std::sync::Arc;

use dioxus::prelude::*;
use wms_api::WmsApi;
use wms_contract::columns::{
    ColumnSpec, FIT_UP_REPORT_COLUMNS, NDT_REQUEST_COLUMNS, VISUAL_REPORT_COLUMNS,
    WELD_SUMMARY_COLUMNS,
};
use wms_contract::data_control::DataControlRowDto;
use wms_storage::SqliteStore;

use crate::grid::{MasterGrid, MasterGridKind};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QcGridKind {
    FitUp,
    Visual,
    Ndt,
    WeldSummary,
}

impl QcGridKind {
    pub fn route(self) -> &'static str {
        match self {
            Self::FitUp => "fit-up",
            Self::Visual => "visual",
            Self::Ndt => "ndt",
            Self::WeldSummary => "weld-summary",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::FitUp => "Fit-up Report",
            Self::Visual => "Visual Report",
            Self::Ndt => "NDT Report",
            Self::WeldSummary => "Weld Summary",
        }
    }

    pub(crate) fn columns(self) -> &'static [ColumnSpec] {
        match self {
            Self::FitUp => &FIT_UP_REPORT_COLUMNS,
            Self::Visual => &VISUAL_REPORT_COLUMNS,
            Self::Ndt => &NDT_REQUEST_COLUMNS,
            Self::WeldSummary => &WELD_SUMMARY_COLUMNS,
        }
    }

    /// The four identity columns stay visible while the sheet scrolls.
    pub(crate) fn is_frozen(self, key: &str) -> bool {
        matches!(key, "drawingNo" | "revNo" | "sheet" | "jointNo")
    }

    /// The workbook grids are a view of append-only QC evidence, not an entry
    /// surface, so no key on any of these four grids is writable.
    pub(crate) fn editable(self, _key: &str) -> bool {
        false
    }

    pub(crate) fn read_only(self) -> bool {
        true
    }
}

#[component]
pub fn QcGrid(
    kind: QcGridKind,
    project_code: String,
    api: ReadSignal<Arc<WmsApi>>,
    store: ReadSignal<Arc<SqliteStore>>,
    on_error: EventHandler<String>,
    on_notice: EventHandler<String>,
    /// Buttons the screen wants beside Refresh (NDT report uses it for requests).
    #[props(default)]
    header_actions: Option<Element>,
    /// Double-click / primary button action on a row (NDT opens the report dialog).
    #[props(default)]
    on_row_activate: EventHandler<DataControlRowDto>,
    /// Bumped by the parent after a dialog writes so the sheet reloads cleanly.
    #[props(default)]
    external_reload: Option<Signal<u32>>,
    #[props(default)] on_pop_out: Option<EventHandler<()>>,
) -> Element {
    rsx! {
        MasterGrid {
            kind: MasterGridKind::Qc(kind),
            project_code,
            api,
            store,
            on_error,
            on_notice,
            header_actions,
            on_row_activate: Some(on_row_activate),
            external_reload,
            on_pop_out,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grid::parse_tsv;

    #[test]
    fn every_grid_freezes_the_four_identity_columns() {
        for kind in [
            QcGridKind::FitUp,
            QcGridKind::Visual,
            QcGridKind::Ndt,
            QcGridKind::WeldSummary,
        ] {
            for key in ["drawingNo", "revNo", "sheet", "jointNo"] {
                assert!(kind.is_frozen(key), "{key} must stay frozen");
            }
            assert!(!kind.is_frozen("weldType"));
        }
    }

    #[test]
    fn every_workbook_grid_is_read_only() {
        for kind in [
            QcGridKind::FitUp,
            QcGridKind::Visual,
            QcGridKind::Ndt,
            QcGridKind::WeldSummary,
        ] {
            assert!(kind.read_only());
            assert!(!kind.editable("fitUpRequestNo"));
            assert!(!kind.editable("visualRequestNo"));
            assert!(!kind.editable("ndtRemark"));
            assert!(!kind.editable("status"));
        }
    }

    #[test]
    fn excel_blocks_keep_crlf_quotes_and_drop_the_trailing_newline() {
        let parsed = parse_tsv("a\t\"b\r\nc\"\td\r\n");
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0], vec!["a", "b\r\nc", "d"]);
    }
}
