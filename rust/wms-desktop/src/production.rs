//! Production: the 7-step welding pipeline per joint, recording the next step
//! through the outbox, and the companion Weld Map register.

mod helpers;
mod record_dialog;
#[cfg(test)]
mod tests;
mod weld_map;
mod weld_map_filter_ui;

use std::collections::BTreeSet;
use std::sync::Arc;

use dioxus::prelude::*;
use wms_api::WmsApi;
use wms_contract::{JointProductionDto, PagedResult, RecordStageRequest};
use wms_storage::SqliteStore;
use wms_sync::SyncStore;

use crate::grid::{
    self, SheetState, SplitSheetOptions, handle_readonly_keydown, render_column_picker,
    render_split_sheet,
};
use crate::pending::apply_optimistically;
use crate::production_sheet::{self, ProductionRow};
use crate::ui::{self, EmptyState, Forbidden, PageHead, SkeletonRows};

pub use weld_map::WeldMap;

use helpers::{
    ClientHandle, Filter, LoadFailure, PAGE_SIZE, StoreHandle, import_weld_map,
    merge_pending_stage_writes, production_path,
};
use record_dialog::RecordDialog;

#[component]
pub fn Production(
    project_code: String,
    api: ReadSignal<Arc<WmsApi>>,
    store: ReadSignal<Arc<SqliteStore>>,
    #[props(!default)] on_pending: EventHandler<usize>,
    #[props(!default)] on_blocked: EventHandler<usize>,
    #[props(!default)] on_error: EventHandler<String>,
    #[props(default)] on_notice: EventHandler<String>,
    #[props(default)] on_open_evidence: EventHandler<()>,
    #[props(default)] on_open_ndt: EventHandler<()>,
    #[props(default)] on_pop_out: Option<EventHandler<()>>,
) -> Element {
    let mut rows = use_signal(Vec::<JointProductionDto>::new);
    let mut server_total = use_signal(|| 0i32);
    let mut loading = use_signal(|| true);
    let mut offline = use_signal(|| false);
    let mut search = use_signal(String::new);
    let mut filter = use_signal(|| Filter::All);
    let mut reload = use_signal(|| 0u32);
    let mut recording = use_signal(|| None::<JointProductionDto>);
    let mut load_failure = use_signal(|| None::<LoadFailure>);
    let importing = use_signal(|| false);
    let hidden = use_signal(BTreeSet::<String>::new);
    let mut picker_open = use_signal(|| false);
    let sheet = SheetState::use_init();

    let api_value = api.read().clone();
    let store_value = store.read().clone();
    let code = project_code.clone();
    let loader_code = code.clone();

    use_effect(move || {
        let _tick = reload();
        let client = api_value.clone();
        let local = store_value.clone();
        let code = loader_code.clone();
        loading.set(true);
        spawn(async move {
            let fresh = client.production(&code, 1, PAGE_SIZE).await;
            let key = wms_sync::cache_keys::key_for(
                &production_path(&code),
                Some(&format!("page=1&pageSize={PAGE_SIZE}")),
            );
            let page = match fresh {
                Ok(page) => {
                    if let Ok(bytes) = serde_json::to_vec(&page) {
                        let _ = local
                            .cache_put(wms_sync::CachedResponse {
                                resource_key: key.clone(),
                                body: bytes,
                                fetched_at: chrono::Utc::now(),
                            })
                            .await;
                    }
                    offline.set(false);
                    load_failure.set(None);
                    Some(page)
                }
                Err(error) if error.is_offline() => {
                    offline.set(true);
                    load_failure.set(None);
                    match local.cache_get(&key).await {
                        Ok(Some(cached)) => {
                            serde_json::from_slice::<PagedResult<JointProductionDto>>(&cached.body)
                                .ok()
                        }
                        _ => None,
                    }
                }
                Err(error) => {
                    offline.set(false);
                    load_failure.set(Some(LoadFailure::classify(&error)));
                    on_error.call(error.to_string());
                    rows.set(Vec::new());
                    server_total.set(0);
                    None
                }
            };

            if let Some(page) = page {
                let mut items = page.items;
                merge_pending_stage_writes(local.as_ref(), &code, &mut items).await;
                server_total.set(page.total);
                rows.set(items);
            }
            loading.set(false);
        });
    });

    sheet.use_sync_selection(move |id| {
        rows.read()
            .iter()
            .any(|row| production_sheet::joint_key(row) == id)
    });

    let sheet_rows = use_memo(move || {
        let today = crate::today::local_today();
        let query = search().trim().to_lowercase();
        let chosen = filter();
        let visible: Vec<JointProductionDto> = rows()
            .into_iter()
            .filter(|row| chosen.matches(row, today))
            .filter(|row| {
                query.is_empty()
                    || row.weld_map_drawing_no.to_lowercase().contains(&query)
                    || row.joint_no.to_lowercase().contains(&query)
                    || row
                        .wps_no
                        .as_deref()
                        .map(|wps| wps.to_lowercase().contains(&query))
                        .unwrap_or(false)
            })
            .collect();
        production_sheet::project(&visible, today)
    });
    let row_window = sheet.use_row_window(move || sheet_rows.read().len());

    let today = crate::today::local_today();
    let count = |wanted: Filter| {
        rows.read()
            .iter()
            .filter(|row| wanted.matches(row, today))
            .count()
    };
    let loaded = rows.read().len();
    let total = server_total().max(loaded as i32);
    let truncated = (total as usize) > loaded;
    let failure = load_failure();

    let columns = grid::visible_columns(&production_sheet::COLUMNS, &hidden());
    let rows_now = sheet_rows();
    let showing = rows_now.len();
    let active_cell = (sheet.active)();
    let window = sheet.window_for(row_window(), &rows_now, active_cell.as_ref());

    let keyboard = use_callback(move |event: KeyboardEvent| {
        let all = sheet_rows();
        let cols = grid::visible_columns(&production_sheet::COLUMNS, &hidden());
        handle_readonly_keydown(event, sheet, &all, &cols, on_error, on_notice, |cell| {
            if let Some(row) = all.iter().find(|row| grid::row_key(row) == cell.row) {
                recording.set(Some(row.dto.clone()));
            }
        });
    });

    let on_row_double_click = use_callback(move |row: ProductionRow| {
        recording.set(Some(row.dto));
    });

    rsx! {
        div { class: "dc-page",
            PageHead {
                title: "Weld Production Control".to_string(),
                sub: Some(format!(
                    "{total} joints · {} columns · Excel-style register",
                    production_sheet::COLUMNS.len()
                )),
                compact: true,
                on_pop_out,
                button {
                    class: "btn primary",
                    disabled: active_cell.is_none(),
                    onclick: move |_| {
                        let Some(cell) = (sheet.active)() else { return };
                        if let Some(row) = sheet_rows().into_iter().find(|row| grid::row_key(row) == cell.row) {
                            recording.set(Some(row.dto));
                        }
                    },
                    "Record step"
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
                    onclick: move |_| on_open_evidence.call(()),
                    "QC evidence"
                }
                button {
                    class: "btn",
                    onclick: move |_| on_open_ndt.call(()),
                    "NDT requests"
                }
                button {
                    class: "btn",
                    "aria-label": "Columns",
                    title: "Columns",
                    "aria-expanded": if picker_open() { "true" } else { "false" },
                    onclick: move |_| picker_open.set(!picker_open()),
                    crate::ui::Icon { name: "columns-3".to_string() }
                }
                button {
                    class: "btn",
                    disabled: importing(),
                    onclick: {
                        let code = code.clone();
                        move |_| import_weld_map(
                            api.read().clone(),
                            store.read().clone(),
                            code.clone(),
                            on_notice,
                            on_error,
                            reload,
                            importing,
                        )
                    },
                    if importing() { "Importing…" } else { "Import weld map" }
                }
            }

            if picker_open() {
                {
                    render_column_picker(
                        &production_sheet::COLUMNS,
                        |column, _| production_sheet::is_frozen(column.key),
                        hidden,
                        sheet.active,
                    )
                }
            }

            div { class: "toolbar",
                div { class: "search-wrap",
                    ui::Icon { name: "search".to_string() }
                    input {
                        class: "inp",
                        placeholder: "Drawing, joint, WPS",
                        value: "{search}",
                        oninput: move |event| {
                            sheet.clear_selection();
                            search.set(event.value());
                        },
                    }
                }
                for chip in [Filter::All, Filter::NeedsAction, Filter::Failed, Filter::Stalled] {
                    button {
                        key: "{chip.label()}",
                        class: "chip",
                        "aria-pressed": if filter() == chip { "true" } else { "false" },
                        onclick: move |_| {
                            sheet.clear_selection();
                            filter.set(chip);
                        },
                        "{chip.label()} {count(chip)}"
                    }
                }
                span { class: "result-note num", "Showing {showing} of {total}" }
            }

            if offline() {
                div { class: "banner", role: "status",
                    span { class: "dot", "aria-hidden": "true" }
                    span { "No server connection: this is the last page read on this computer." }
                    span { class: "spacer" }
                    button { class: "btn ghost sm", onclick: move |_| reload += 1, "Try again" }
                }
            }

            if truncated {
                div { class: "banner", role: "status",
                    span { class: "dot", "aria-hidden": "true" }
                    span {
                        "This project has {total} joints; this screen loads the first {loaded}. "
                        "Search and the filter chips only see those {loaded}."
                    }
                }
            }

            if loading() {
                div { class: "card", SkeletonRows { rows: 8 } }
            } else if let Some(failed) = failure {
                if failed == LoadFailure::Forbidden {
                    Forbidden {
                        title: "Production is for project members with production access.".to_string(),
                        detail: Some(
                            "Ask an administrator if you need to see or record this project's steps.".to_string()
                        ),
                    }
                } else {
                    div { class: "card",
                        EmptyState {
                            title: "The pipeline could not be loaded".to_string(),
                            detail: Some(
                                "The server answered with an error, so this is not an empty project. Try again, and if it keeps failing tell an administrator.".to_string()
                            ),
                            action: rsx! {
                                button {
                                    class: "btn primary",
                                    style: "margin-top: 8px",
                                    onclick: move |_| reload += 1,
                                    "Try again"
                                }
                            },
                        }
                    }
                }
            } else if total == 0 {
                div { class: "card",
                    EmptyState {
                        title: "No joint on this project's weld map yet".to_string(),
                        detail: Some(
                            "Production is counted per joint, so the register starts once the weld map is imported. The workbook goes straight to the server — it cannot wait in the queue.".to_string()
                        ),
                        action: rsx! {
                            button {
                                class: "btn primary",
                                style: "margin-top: 8px",
                                disabled: importing(),
                                onclick: {
                                    let code = code.clone();
                                    move |_| import_weld_map(
                                        api.read().clone(),
                                        store.read().clone(),
                                        code.clone(),
                                        on_notice,
                                        on_error,
                                        reload,
                                        importing,
                                    )
                                },
                                if importing() { "Importing…" } else { "Import weld map" }
                            }
                        },
                    }
                }
            } else if showing == 0 {
                div { class: "card",
                    EmptyState {
                        title: format!("No joint matches \"{}\"", search().trim()),
                        detail: Some(format!(
                            "Clear the search to see all {total} joints, or choose another filter."
                        )),
                        action: rsx! {
                            button {
                                class: "btn",
                                style: "margin-top: 8px",
                                onclick: move |_| {
                                    search.set(String::new());
                                    filter.set(Filter::All);
                                },
                                "Clear search"
                            }
                        },
                    }
                }
            } else {
                div { class: "card dc-grid-card",
                    {
                        render_split_sheet(SplitSheetOptions {
                            rows: &rows_now,
                            columns: &columns,
                            selectable_len: columns.len(),
                            state: sheet,
                            window,
                            is_frozen: &|column, _| production_sheet::is_frozen(column.key),
                            css_frozen_widths: false,
                            is_editable: &|_, _| false,
                            readonly_tooltip_suffix: None,
                            mark_readonly_td: false,
                            mark_ro_cell: false,
                            cell_tone: Some(&|row: &ProductionRow, col| row.tone(col.key)),
                            render_head: None,
                            render_custom_cell: None,
                            on_keydown: keyboard,
                            on_row_double_click: Some(on_row_double_click),
                            on_blur_commit: None,
                        })
                    }
                }
            }
        }

        if let Some(row) = recording() {
            RecordDialog {
                row,
                project_code: code.clone(),
                api: ClientHandle(api.read().clone()),
                store: StoreHandle(store.read().clone()),
                on_close: move |_| recording.set(None),
                on_optimistic: move |request: RecordStageRequest| {
                    let mut current = rows.write();
                    apply_optimistically(&mut current, &request);
                },
                on_done: move |settled: bool| {
                    recording.set(None);
                    if settled {
                        reload += 1;
                    }
                },
                on_pending,
                on_blocked,
                on_error,
            }
        }
    }
}
