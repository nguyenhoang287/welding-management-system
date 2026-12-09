//! The Visual workbook, rendered by the shared QC grid engine.
//!
//! <para>The screen owns no grid logic of its own: the catalogue, frozen
//! columns, keyboard behaviour and outbox write path all live in `qc_grid`.
//! This keeps the four QC workbook grids visually and behaviourally
//! identical to Data Control.</para>

use std::sync::Arc;

use dioxus::prelude::*;
use wms_api::WmsApi;
use wms_storage::SqliteStore;

#[component]
pub fn VisualReport(
    project_code: String,
    api: ReadSignal<Arc<WmsApi>>,
    store: ReadSignal<Arc<SqliteStore>>,
    on_error: EventHandler<String>,
    on_notice: EventHandler<String>,
    #[props(default)] on_pop_out: Option<EventHandler<()>>,
) -> Element {
    rsx! {
        crate::qc_grid::QcGrid {
            kind: crate::qc_grid::QcGridKind::Visual,
            project_code,
            api,
            store,
            on_error,
            on_notice,
            on_pop_out,
        }
    }
}
