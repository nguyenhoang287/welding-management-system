//! The read-only Weld Summary: one row per weld-map joint with the derived
//! pipeline picture and the QC evidence roll-up.
//!
//! <para>The screen is a grid, like every other QC workbook: the shell keeps
//! only one compact header, the grid owns the filters and columns, and the
//! export buttons sit beside Refresh. The board view was removed on
//! 03/12/2026 so the same data is always read the same way.</para>

use std::sync::Arc;

use dioxus::prelude::*;
use wms_api::WmsApi;
use wms_storage::SqliteStore;

use crate::files::{self, ExportFolder};
use crate::qc_grid::{QcGrid, QcGridKind};

#[component]
pub fn WeldSummary(
    project_code: String,
    api: ReadSignal<Arc<WmsApi>>,
    store: ReadSignal<Arc<SqliteStore>>,
    #[props(!default)] on_error: EventHandler<String>,
    #[props(!default)] on_notice: EventHandler<String>,
    #[props(default)] on_pop_out: Option<EventHandler<()>>,
) -> Element {
    let folder = use_signal(|| ExportFolder(None));
    let exporting = use_signal(|| false);
    let header_actions = rsx! {
        for format in ["xlsx", "pdf", "docx"] {
            button {
                key: "{format}",
                // This screen only reads: the workbook is what people actually
                // take away from it, so xlsx is the one filled button and the
                // other two formats stay beside it.
                class: if format == "xlsx" { "btn primary" } else { "btn" },
                onclick: {
                    let client = api.read().clone();
                    let code = project_code.clone();
                    let path = format!(
                        "/api/v1/projects/{}/weld-summary:report?format={format}",
                        urlencoding::encode(&code)
                    );
                    let on_error = on_error;
                    let on_notice = on_notice;
                    move |_| files::save_download(
                        client.clone(),
                        path.clone(),
                        folder,
                        exporting,
                        on_notice,
                        on_error,
                    )
                },
                "Export {format}"
            }
        }
    };

    rsx! {
        QcGrid {
            kind: QcGridKind::WeldSummary,
            project_code,
            api,
            store,
            on_error,
            on_notice,
            on_pop_out,
            header_actions: Some(header_actions),
        }
    }
}
