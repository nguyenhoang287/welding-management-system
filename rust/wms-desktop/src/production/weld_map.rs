//! Weld Map register screen with project-configurable dynamic columns, column
//! filters, and workbook import, rendered through `crate::grid::render_split_sheet`.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use dioxus::prelude::*;
use wms_api::WmsApi;
use wms_contract::PagedResult;
use wms_storage::SqliteStore;
use wms_sync::SyncStore;

use crate::grid::{
    self, GridColumn, SheetState, SplitSheetOptions, handle_readonly_keydown, render_split_sheet,
};
use crate::ui::{self, EmptyState, Forbidden, PageHead, SkeletonRows};
use crate::weld_map_filter::{
    ColumnFilter, ColumnFilters, DisplayColumn, active_filter_count, default_columns,
    effective_columns, filter_rows,
};

use super::helpers::{LoadFailure, PAGE_SIZE, import_weld_map, weld_map_path};
use super::weld_map_filter_ui::{WeldMapColumnFilter, WeldMapFilterDraft};

/// First two visible columns stay pinned on the left pane.
pub(super) const FROZEN_COLUMNS: usize = 2;

pub(super) fn is_frozen(index: usize) -> bool {
    index < FROZEN_COLUMNS
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct WeldMapColumn {
    pub(super) display: DisplayColumn,
    pub(super) width: f32,
}

impl WeldMapColumn {
    pub(super) fn key(&self) -> &str {
        &self.display.key
    }

    pub(super) fn label(&self) -> &str {
        &self.display.label
    }

    pub(super) fn numeric(&self) -> bool {
        self.display.is_number()
    }

    pub(super) fn raw<'a>(&self, row: &'a wms_contract::WeldMapRowDto) -> &'a str {
        self.display.raw(row)
    }
}

impl grid::SheetColumn for WeldMapColumn {
    fn key(&self) -> &str {
        &self.display.key
    }
}

impl GridColumn for WeldMapColumn {
    fn header(&self) -> &str {
        self.label()
    }

    fn width_style(&self, _css_frozen_widths: bool, _is_frozen: bool) -> String {
        width_style(self)
    }

    fn numeric(&self) -> bool {
        self.numeric()
    }
}

pub(super) fn to_sheet_columns(columns: &[DisplayColumn]) -> Vec<WeldMapColumn> {
    columns
        .iter()
        .map(|column| WeldMapColumn {
            width: column.label.chars().count() as f32 + 8.0,
            display: column.clone(),
        })
        .collect()
}

pub(super) fn visible_display_columns(
    columns: &[DisplayColumn],
    hidden: &BTreeSet<String>,
) -> Vec<DisplayColumn> {
    columns
        .iter()
        .filter(|column| !hidden.contains(&column.key))
        .cloned()
        .collect()
}

fn width_style(column: &WeldMapColumn) -> String {
    let px = (column.width * 7.0).clamp(60.0, 320.0);
    format!("min-width:{px:.0}px;max-width:{px:.0}px;")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct WeldMapSheetRow {
    row_key: String,
    values: BTreeMap<String, String>,
}

impl grid::SheetRow for WeldMapSheetRow {
    fn key(&self) -> String {
        self.row_key.clone()
    }

    fn text(&self, column: &str) -> String {
        self.values.get(column).cloned().unwrap_or_default()
    }
}

pub(super) fn project_rows(
    rows: &[&wms_contract::WeldMapRowDto],
    columns: &[WeldMapColumn],
) -> Vec<WeldMapSheetRow> {
    rows.iter()
        .map(|row| WeldMapSheetRow {
            row_key: row.id.to_string(),
            values: columns
                .iter()
                .map(|column| (column.key().to_string(), column.raw(row).to_string()))
                .collect(),
        })
        .collect()
}

/// Custom `<th>` with the column filter trigger button (shared across both panes).
fn head_cell(
    column: &WeldMapColumn,
    active_key: Option<&str>,
    filters: Signal<ColumnFilters>,
    mut filter_draft: Signal<Option<WeldMapFilterDraft>>,
) -> Element {
    let key = column.key().to_string();
    let active = filters().get(&key).is_some_and(ColumnFilter::is_active);
    let filter_label = format!("Filter {}", column.label());
    let filter_id = format!("weld-map-filter-trigger-{key}");
    let mut head_class = String::new();
    if column.numeric() {
        head_class.push_str("r ");
    }
    if active_key == Some(column.key()) {
        head_class.push_str("dc-active-col ");
    }
    let open_column = column.display.clone();
    let trigger_id = filter_id.clone();
    rsx! {
        th {
            key: "{key}",
            scope: "col",
            class: "{head_class}",
            style: width_style(column),
            title: "{column.label()}",
            div { class: "weld-map-head-label",
                span { "{column.label()}" }
                button {
                    class: if active { "column-filter active" } else { "column-filter" },
                    id: "{filter_id}",
                    r#type: "button",
                    "aria-label": "{filter_label}",
                    "aria-haspopup": "dialog",
                    title: "{filter_label}",
                    onclick: move |_| {
                        let applied = filters().get(&open_column.key).cloned();
                        let mut next = WeldMapFilterDraft::new(open_column.clone(), applied.as_ref());
                        next.trigger_id = trigger_id.clone();
                        filter_draft.set(Some(next));
                    },
                    ui::Icon { name: "filter".to_string() }
                    if active {
                        span { class: "filter-active-dot", "aria-hidden": "true" }
                    }
                }
            }
        }
    }
}

#[component]
pub fn WeldMap(
    project_code: String,
    api: ReadSignal<Arc<WmsApi>>,
    store: ReadSignal<Arc<SqliteStore>>,
    #[props(!default)] on_error: EventHandler<String>,
    #[props(default)] on_notice: EventHandler<String>,
    #[props(default)] on_pop_out: Option<EventHandler<()>>,
) -> Element {
    let mut rows = use_signal(Vec::<wms_contract::WeldMapRowDto>::new);
    let mut server_total = use_signal(|| 0i32);
    let mut loading = use_signal(|| true);
    let mut search = use_signal(String::new);
    let mut filters = use_signal(ColumnFilters::new);
    let mut filter_draft = use_signal(|| None::<WeldMapFilterDraft>);
    let mut columns = use_signal(default_columns);
    let mut reload = use_signal(|| 0u32);
    let mut load_failure = use_signal(|| None::<LoadFailure>);
    let importing = use_signal(|| false);
    let mut hidden = use_signal(BTreeSet::<String>::new);
    let mut picker_open = use_signal(|| false);
    let sheet = SheetState::use_init();

    let api_value = api.read().clone();
    let store_value = store.read().clone();
    let loader_code = project_code.clone();
    let code = project_code.clone();

    use_effect(move || {
        let _tick = reload();
        let client = api_value.clone();
        let local = store_value.clone();
        let code = loader_code.clone();
        columns.set(default_columns());
        let settings_client = client.clone();
        let settings_code = code.clone();
        spawn(async move {
            match settings_client.weld_map_settings(&settings_code).await {
                Ok(envelope) => {
                    columns.set(effective_columns(envelope.settings.as_ref()));
                }
                Err(error) if error.is_offline() => {}
                Err(error) => {
                    on_notice.call(format!(
                        "Project column settings could not be loaded ({error}); showing the standard weld-map columns."
                    ));
                }
            }
        });
        loading.set(true);
        spawn(async move {
            let fresh = client.weld_map(&code, 1, PAGE_SIZE).await;
            let key = wms_sync::cache_keys::key_for(
                &weld_map_path(&code),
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
                    load_failure.set(None);
                    Some(page)
                }
                Err(error) if error.is_offline() => {
                    load_failure.set(None);
                    match local.cache_get(&key).await {
                        Ok(Some(cached)) => serde_json::from_slice::<
                            PagedResult<wms_contract::WeldMapRowDto>,
                        >(&cached.body)
                        .ok(),
                        _ => None,
                    }
                }
                Err(error) => {
                    load_failure.set(Some(LoadFailure::classify(&error)));
                    on_error.call(error.to_string());
                    rows.set(Vec::new());
                    server_total.set(0);
                    None
                }
            };
            if let Some(page) = page {
                server_total.set(page.total);
                rows.set(page.items);
            }
            loading.set(false);
        });
    });

    let sheet_columns =
        use_memo(move || to_sheet_columns(&visible_display_columns(&columns(), &hidden())));
    let sheet_rows = use_memo(move || {
        let all = rows();
        let filtered = filter_rows(&all, &columns(), &search(), &filters());
        project_rows(&filtered, &sheet_columns())
    });

    sheet
        .use_sync_selection(move |id| sheet_rows.read().iter().any(|row| grid::row_key(row) == id));
    let row_window = sheet.use_row_window(move || sheet_rows.read().len());

    let column_list = columns();
    let query = search();
    let filter_count = active_filter_count(&filters());
    let loaded = rows.read().len();
    let total = server_total().max(loaded as i32);
    let truncated = (total as usize) > loaded;
    let failure = load_failure();
    let columns_now = sheet_columns();
    let rows_now = sheet_rows();
    let showing = rows_now.len();
    let visible_count = column_list
        .iter()
        .filter(|column| !hidden().contains(&column.key))
        .count();
    let active_cell = (sheet.active)();
    let window = sheet.window_for(row_window(), &rows_now, active_cell.as_ref());

    let keyboard = use_callback(move |event: KeyboardEvent| {
        let all = sheet_rows();
        let cols = sheet_columns();
        handle_readonly_keydown(event, sheet, &all, &cols, on_error, on_notice, |cell| {
            // Read-only sheet: Enter opens the column filter of the active column.
            if let Some(column) = cols.iter().find(|column| column.key() == cell.key) {
                let applied = filters().get(column.key()).cloned();
                let mut next = WeldMapFilterDraft::new(column.display.clone(), applied.as_ref());
                next.trigger_id = format!("weld-map-filter-trigger-{}", column.key());
                filter_draft.set(Some(next));
            }
        });
    });

    rsx! {
        PageHead {
            title: "Weld map".to_string(),
            sub: Some(format!(
                "{total} joints · {} columns · Excel-style register",
                column_list.len()
            )),
            compact: true,
            on_pop_out,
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
            button {
                class: "btn primary",
                "aria-label": "Import .xlsx",
                title: "Import a weld map workbook (.xlsx)",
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
                crate::ui::Icon { name: "download".to_string() }
            }
        }

        if picker_open() {
            div { class: "dc-picker-panel",
                div { class: "dc-picker-head",
                    strong { "Columns" }
                    button {
                        class: "btn ghost sm",
                        onclick: move |_| hidden.set(BTreeSet::new()),
                        "Show all"
                    }
                }
                div { class: "dc-picker-grid",
                    for column in column_list.iter() {
                        {
                            let key = column.key.clone();
                            let label_key = key.clone();
                            let shown = !hidden().contains(&key);
                            let locked = shown && visible_count <= FROZEN_COLUMNS;
                            let is_active_column = (sheet.active)()
                                .as_ref()
                                .is_some_and(|cell| cell.key == key);
                            rsx! {
                                label { key: "{label_key}", class: "dc-pick",
                                    input {
                                        r#type: "checkbox",
                                        checked: shown,
                                        disabled: locked,
                                        onchange: move |_| {
                                            if locked {
                                                return;
                                            }
                                            let mut set = hidden.write();
                                            if !set.remove(&key) {
                                                set.insert(key.clone());
                                                if is_active_column {
                                                    sheet.clear_active();
                                                }
                                            }
                                        }
                                    }
                                    span { "{column.label}" }
                                }
                            }
                        }
                    }
                }
            }
        }

        if truncated {
            div { class: "banner", role: "status",
                span { class: "dot", "aria-hidden": "true" }
                span {
                    "This project has {total} joints; this screen loads the first {loaded}. "
                    "Search and column filters only see those {loaded}."
                }
            }
        }

        if failure.is_none() {
            section { class: "card",
                div { class: "card-body", style: "padding-bottom: 12px",
                    div { class: "filters",
                        div { class: "search-wrap",
                            ui::Icon { name: "search".to_string() }
                            input {
                                class: "inp",
                                "aria-label": "Search weld map",
                                placeholder: "Search any weld-map column",
                                value: "{search}",
                                oninput: move |event| {
                                    sheet.clear_selection();
                                    search.set(event.value());
                                },
                            }
                        }
                        if filter_count > 0 {
                            button {
                                class: "btn",
                                r#type: "button",
                                onclick: move |_| {
                                    filters.write().clear();
                                    filter_draft.set(None);
                                },
                                "Clear {filter_count} filter(s)"
                            }
                        }
                        span { class: "result-note num",
                            "Showing {showing} of {loaded} loaded"
                            if filter_count > 0 {
                                " · {filter_count} filter(s)"
                            }
                        }
                    }
                }
            }
        }

        if loading() {
            div { class: "card", SkeletonRows { rows: 6 } }
        } else if let Some(failed) = failure {
            if failed == LoadFailure::Forbidden {
                Forbidden {
                    title: "The weld map is for project members with weld-map access.".to_string(),
                    detail: Some(
                        "Ask an administrator if you need to read or import this project's map.".to_string()
                    ),
                }
            } else {
                div { class: "card",
                    EmptyState {
                        title: "The weld map could not be loaded".to_string(),
                        detail: Some(
                            "The server answered with an error, so this is not an empty map. Try again, and if it keeps failing tell an administrator.".to_string()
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
                    title: "No weld map on this project yet".to_string(),
                    detail: Some(
                        "Import the client's workbook here: it is all-or-nothing, so a refusal names every broken row and nothing is written.".to_string()
                    ),
                    action: rsx! {
                        button {
                            class: "btn primary",
                            style: "margin-top: 8px",
                            "aria-label": "Import .xlsx",
                            title: "Import a weld map workbook (.xlsx)",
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
                            crate::ui::Icon { name: "download".to_string() }
                        }
                    },
                }
            }
        } else if showing == 0 && (total > 0 || filter_count > 0 || !query.trim().is_empty()) {
            div { class: "card",
                EmptyState {
                    title: "No weld-map rows match".to_string(),
                    detail: Some(
                        "The search and column filters are combined. Clear them to see every loaded row.".to_string()
                    ),
                    action: rsx! {
                        button {
                            class: "btn primary",
                            style: "margin-top: 8px",
                            onclick: move |_| {
                                search.set(String::new());
                                filters.write().clear();
                                filter_draft.set(None);
                            },
                            "Clear search and filters"
                        }
                    },
                }
            }
        } else {
            div { class: "card dc-grid-card",
                {
                    render_split_sheet(SplitSheetOptions {
                        rows: &rows_now,
                        columns: &columns_now,
                        selectable_len: columns_now.len(),
                        state: sheet,
                        window,
                        is_frozen: &|_, idx| is_frozen(idx),
                        css_frozen_widths: false,
                        is_editable: &|_, _| false,
                        readonly_tooltip_suffix: None,
                        mark_readonly_td: false,
                        mark_ro_cell: true,
                        cell_tone: None,
                        render_head: Some(&|col: &WeldMapColumn, _frozen, active_key| {
                            head_cell(col, active_key, filters, filter_draft)
                        }),
                        render_custom_cell: None,
                        on_keydown: keyboard,
                        on_row_double_click: None,
                        on_blur_commit: None,
                    })
                }
            }
        }

        WeldMapColumnFilter {
            draft: filter_draft,
            rows,
            columns: column_list,
            filters,
        }
    }
}
