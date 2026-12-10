//! Registers: materials, drawings, welders, and certificates.
//!
//! Every write goes through the outbox and carries optimistic-concurrency
//! versions. The lists render through the shared `crate::grid` split-pane
//! sheet engine (`SheetState`, `handle_readonly_keydown`, `render_split_sheet`).

mod forms;
mod io;
mod model;
#[cfg(test)]
mod tests;

use std::collections::BTreeSet;
use std::sync::Arc;

use dioxus::prelude::*;
use wms_api::WmsApi;
use wms_storage::SqliteStore;

use crate::grid::{
    self, SheetState, SplitSheetOptions, handle_readonly_keydown, render_column_picker,
    render_split_sheet,
};

pub use model::RegisterKind;

use forms::{AddDrafts, EditDrafts, render_add_card, render_edit_card};
use io::{RegisterLoadUi, export_path, import_path, load_register};
use model::{RegisterPage, RegisterRow, columns_for, is_frozen, page_count, project, rows_summary};

#[component]
pub fn Registers(
    project_code: String,
    #[props(!default)] open_on: RegisterKind,
    api: ReadSignal<Arc<WmsApi>>,
    store: ReadSignal<Arc<SqliteStore>>,
    #[props(!default)] on_error: EventHandler<String>,
    #[props(default)] on_notice: EventHandler<String>,
    #[props(default)] on_pop_out: Option<EventHandler<()>>,
) -> Element {
    let pages = use_signal(|| None::<RegisterPage>);
    let mut notice = use_signal(|| None::<String>);
    let loaded = use_signal(|| false);
    let load_error = use_signal(|| None::<String>);
    let mut reload = use_signal(|| 0u32);
    let mut page_no = use_signal(|| 1i32);
    let mut edit_drafts = EditDrafts::use_init();
    let mut transferring = use_signal(|| false);
    let export_folder = use_signal(crate::files::ExportFolder::default);
    let hidden = use_signal(BTreeSet::<String>::new);
    let mut picker_open = use_signal(|| false);
    let sheet = SheetState::use_init();
    let add_drafts = AddDrafts::use_init();

    let reload_api = api.read().clone();
    let reload_store = store.read().clone();
    let reload_code = project_code.clone();
    use_effect(move || {
        let _tick = reload();
        load_register(
            open_on,
            reload_code.clone(),
            page_no(),
            reload_api.clone(),
            reload_store.clone(),
            RegisterLoadUi {
                pages,
                notice,
                loaded,
                load_error,
                page_no,
            },
            on_error,
        );
    });

    let current = open_on;
    let sheet_rows = use_memo(move || match pages.read().as_ref() {
        Some(page) => project(page),
        None => Vec::new(),
    });

    sheet
        .use_sync_selection(move |id| sheet_rows.read().iter().any(|row| grid::row_key(row) == id));
    let row_window = sheet.use_row_window(move || sheet_rows.read().len());

    let rows_now = sheet_rows();
    let columns_now = grid::visible_columns(columns_for(current), &hidden());
    let active_cell = (sheet.active)();
    let window = sheet.window_for(row_window(), &rows_now, active_cell.as_ref());

    let keyboard = use_callback(move |event: KeyboardEvent| {
        let all = sheet_rows();
        let cols = grid::visible_columns(columns_for(current), &hidden());
        handle_readonly_keydown(event, sheet, &all, &cols, on_error, on_notice, |cell| {
            if let Some(row) = all.iter().find(|row| grid::row_key(row) == cell.row) {
                edit_drafts.start_row(row);
            }
        });
    });

    let on_row_double_click = use_callback(move |row: RegisterRow| {
        edit_drafts.start_row(&row);
    });

    rsx! {
        div { class: "dc-page",
            crate::ui::PageHead {
                title: current.label().to_string(),
                sub: Some(format!(
                    "{project_code} · {}",
                    match pages.read().as_ref() {
                        Some(page) => rows_summary(page),
                        None => "no rows loaded".to_string(),
                    }
                )),
                on_pop_out,
                button {
                    class: "btn",
                    "aria-label": "Import .xlsx",
                    disabled: transferring() || current == RegisterKind::Welders,
                    title: if current == RegisterKind::Welders {
                        "Welders are added one at a time; this roster has no workbook import"
                    } else {
                        "Import an .xlsx workbook (all-or-nothing)"
                    },
                    onclick: {
                        let code = project_code.clone();
                        move |_| {
                            if transferring() {
                                return;
                            }
                            let Some(picked) = rfd::FileDialog::new()
                                .add_filter("Excel workbook", &["xlsx"])
                                .set_title(format!("Import {}", current.label()))
                                .pick_file()
                            else {
                                return;
                            };
                            let Some(target) = import_path(current, &code) else {
                                on_error.call(
                                    "The welder roster has no workbook import; add welders one at a time.".into(),
                                );
                                return;
                            };
                            transferring.set(true);
                            let client = api.read().clone();
                            let local = store.read().clone();
                            spawn(async move {
                                match std::fs::read(&picked) {
                                    Ok(bytes) => {
                                        let name = crate::files::import_file_name(&picked);
                                        match client
                                            .import_file(local.as_ref(), &target, &name, bytes)
                                            .await
                                        {
                                            Ok(report) => notice.set(Some(format!(
                                                "Imported {} row(s): {} created, {} updated.{}",
                                                report.row_count,
                                                report.created,
                                                report.updated,
                                                if report.warnings.is_empty() {
                                                    String::new()
                                                } else {
                                                    format!(" {}", report.warnings.join(" "))
                                                }
                                            ))),
                                            Err(error) => on_error.call(error.to_string()),
                                        }
                                        reload += 1;
                                    }
                                    Err(error) => on_error.call(format!(
                                        "The workbook could not be read: {error}"
                                    )),
                                }
                                transferring.set(false);
                            });
                        }
                    },
                    crate::ui::Icon { name: "download".to_string() }
                }
                button {
                    class: "btn",
                    "aria-label": "Export .xlsx",
                    title: "Export the current register to .xlsx",
                    disabled: transferring(),
                    onclick: {
                        let code = project_code.clone();
                        move |_| {
                            if transferring() {
                                return;
                            }
                            transferring.set(true);
                            let target = export_path(current, &code);
                            crate::files::save_download(
                                api.read().clone(),
                                target,
                                export_folder,
                                transferring,
                                on_notice,
                                on_error,
                            );
                        }
                    },
                    crate::ui::Icon { name: "upload".to_string() }
                }
                button {
                    class: "btn",
                    "aria-label": "Refresh",
                    title: "Refresh",
                    onclick: move |_| reload += 1,
                    crate::ui::Icon { name: "refresh-cw".to_string() }
                }
                button {
                    class: "btn",
                    "aria-label": "Columns",
                    title: "Columns",
                    "aria-expanded": if picker_open() { "true" } else { "false" },
                    onclick: move |_| picker_open.set(!picker_open()),
                    crate::ui::Icon { name: "columns-3".to_string() }
                }
            }

            if picker_open() {
                {
                    render_column_picker(
                        columns_for(current),
                        |column, _| is_frozen(current, column.key),
                        hidden,
                        sheet.active,
                    )
                }
            }

            if let Some(message) = notice() {
                div { class: "banner", role: "status",
                    span { class: "dot", "aria-hidden": "true" }
                    span { "{message}" }
                }
            }

            { render_add_card(current, &project_code, api, store, add_drafts, on_error, reload) }

            if let Some(edit) = (edit_drafts.editing)() {
                {
                    render_edit_card(
                        edit,
                        &project_code,
                        api,
                        store,
                        edit_drafts,
                        on_error,
                        reload,
                    )
                }
            }

            if let Some(page) = pages.read().clone() {
                div { class: "card dc-grid-card",
                    {
                        render_split_sheet(SplitSheetOptions {
                            rows: &rows_now,
                            columns: &columns_now,
                            selectable_len: columns_now.len(),
                            state: sheet,
                            window,
                            is_frozen: &|column, _| is_frozen(current, column.key),
                            css_frozen_widths: false,
                            is_editable: &|_, _| false,
                            readonly_tooltip_suffix: None,
                            mark_readonly_td: false,
                            mark_ro_cell: true,
                            cell_tone: None,
                            render_head: None,
                            render_custom_cell: None,
                            on_keydown: keyboard,
                            on_row_double_click: Some(on_row_double_click),
                            on_blur_commit: None,
                        })
                    }
                    PagerBar {
                        page: page.page_no(),
                        total: page.total(),
                        page_size: page.page_size(),
                        on_go: move |wanted: i32| {
                            page_no.set(wanted);
                            sheet.clear_selection();
                        },
                    }
                }
            } else if let Some(message) = load_error() {
                div { class: "card",
                    crate::ui::EmptyState {
                        title: "This register could not be loaded".to_string(),
                        detail: Some(message),
                    }
                }
            } else if loaded() {
                div { class: "card",
                    crate::ui::EmptyState {
                        title: format!("No {} yet", current.label().to_lowercase()),
                        detail: Some(
                            "Add one above, or import a workbook — the file is all-or-nothing, and a refusal names every broken row.".to_string()
                        ),
                    }
                }
            } else {
                div { class: "card", crate::ui::SkeletonRows { rows: 6 } }
            }
        }
    }
}

#[component]
fn PagerBar(
    page: i32,
    total: i32,
    page_size: i32,
    #[props(!default)] on_go: EventHandler<i32>,
) -> Element {
    let pages = page_count(total, page_size);
    if pages <= 1 {
        return rsx! {};
    }
    rsx! {
        div { class: "filters", style: "padding:10px 14px;border-top:1px solid var(--border)",
            span { class: "page-sub",
                "Page {page} of {pages} · "
                {crate::ui::counted(total.max(0) as usize, "row")}
                " on the server"
            }
            span { class: "spacer", style: "flex:1" }
            button {
                class: "btn sm",
                disabled: page <= 1,
                onclick: move |_| on_go.call(page - 1),
                "Previous"
            }
            button {
                class: "btn sm",
                disabled: page >= pages,
                onclick: move |_| on_go.call(page + 1),
                "Next"
            }
        }
    }
}
