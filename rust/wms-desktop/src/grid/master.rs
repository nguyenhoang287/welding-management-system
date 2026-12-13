//! Unified master spreadsheet screen powering Data Control (104 columns) and
//! the four QC workbooks (Fit-up, Visual, NDT Report, Weld Summary).
//!
//! All five screens share identical filtering, 250 ms search debounce,
//! latest-wins loading, offline SQLite cache fallback, Excel keyboard shortcuts,
//! column picker, split-pane virtualization, and pagination. Only the column
//! catalogue, frozen columns, editability predicate, and header actions differ.

use std::cell::Cell;
use std::collections::BTreeSet;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use chrono::Utc;
use dioxus::prelude::*;
use wms_api::WmsApi;
use wms_contract::PagedResult;
use wms_contract::columns::{ColumnSpec, DATA_CONTROL_COLUMNS};
use wms_contract::data_control::DataControlRowDto;
use wms_storage::SqliteStore;
use wms_sync::{CachedResponse, SyncStore};

use crate::qc_grid::QcGridKind;
use crate::ui::{EmptyState, Forbidden, PageHead, SkeletonRows};

use super::model::{
    ActiveCell, CellRef, fold_draft, move_selection, row_edge, row_key, tab_target, visible_columns,
};
use super::outbox::{
    GridWrite, cell_patch, commit_and_move, copy_selection, fill_down, paste_from_clipboard,
    queue_patches,
};
use super::state::SheetState;
use super::view::{SheetPager, SplitSheetOptions, render_column_picker, render_split_sheet};

/// Rows per page unless the user picks "All rows" (`0` = no server limit).
const DEFAULT_PAGE_SIZE: i32 = 100;

#[derive(Debug, Clone, PartialEq)]
enum Failure {
    Forbidden,
    Server(String),
}

/// Which master/workbook sheet `MasterGrid` is rendering.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MasterGridKind {
    DataControl,
    Qc(QcGridKind),
}

impl MasterGridKind {
    fn title(self) -> &'static str {
        match self {
            Self::DataControl => "Data Control",
            Self::Qc(kind) => kind.title(),
        }
    }

    fn subtitle(self, total: i32, column_count: usize) -> String {
        match self {
            Self::DataControl => {
                format!("{total} joints · {column_count} columns · Excel-style entry")
            }
            Self::Qc(QcGridKind::Ndt) => {
                format!("{total} joints · {column_count} columns · select a row, then Enter report")
            }
            Self::Qc(QcGridKind::WeldSummary) => {
                format!("{total} joints · {column_count} columns · read-only roll-up")
            }
            Self::Qc(_) => {
                format!("{total} joints · {column_count} columns · Excel-style entry")
            }
        }
    }

    fn columns(self) -> &'static [ColumnSpec] {
        match self {
            Self::DataControl => &DATA_CONTROL_COLUMNS,
            Self::Qc(kind) => kind.columns(),
        }
    }

    fn is_frozen(self, key: &str) -> bool {
        match self {
            Self::DataControl => crate::data_control::is_frozen(key),
            Self::Qc(kind) => kind.is_frozen(key),
        }
    }

    fn css_frozen_widths(self) -> bool {
        matches!(self, Self::DataControl)
    }

    fn editable(self, key: &str) -> bool {
        match self {
            Self::DataControl => crate::data_control::editable(key),
            Self::Qc(kind) => kind.editable(key),
        }
    }

    fn read_only(self) -> bool {
        match self {
            Self::DataControl => false,
            Self::Qc(kind) => kind.read_only(),
        }
    }

    fn cache_path(self, code: &str) -> String {
        let encoded = urlencoding::encode(code);
        match self {
            Self::DataControl => format!("/api/v1/projects/{encoded}/data-control"),
            Self::Qc(kind) => format!("/api/v1/projects/{encoded}/qc-grid/{}", kind.route()),
        }
    }
}

fn grid_query(term: &str, drawing: &str, status: &str) -> String {
    let mut query = String::new();
    for (name, value) in [
        ("q", term.trim()),
        ("drawingNo", drawing.trim()),
        ("status", if status == "All" { "" } else { status }),
    ] {
        if !value.is_empty() {
            query.push_str(&format!("&{name}={}", urlencoding::encode(value)));
        }
    }
    query
}

fn grid_key(
    client: &WmsApi,
    kind: MasterGridKind,
    code: &str,
    page: i32,
    size: i32,
    query: &str,
) -> String {
    let path = format!(
        "{}?page={page}&pageSize={size}{query}",
        kind.cache_path(code)
    );
    client.cache_key(&path)
}

fn can_reconcile_remote(active: Option<&ActiveCell>) -> bool {
    active.is_none_or(|cell| !cell.editing)
}

#[component]
pub(crate) fn MasterGrid(
    kind: MasterGridKind,
    project_code: String,
    api: ReadSignal<Arc<WmsApi>>,
    store: ReadSignal<Arc<SqliteStore>>,
    on_error: EventHandler<String>,
    on_notice: EventHandler<String>,
    #[props(default)] header_actions: Option<Element>,
    #[props(default)] on_row_activate: Option<EventHandler<DataControlRowDto>>,
    #[props(default)] external_reload: Option<Signal<u32>>,
    #[props(default)] on_pop_out: Option<EventHandler<()>>,
) -> Element {
    let mut rows = use_signal(Vec::<DataControlRowDto>::new);
    let mut loaded_key = use_signal(|| None::<String>);
    let mut total = use_signal(|| 0i32);
    let mut loading = use_signal(|| true);
    let mut failure = use_signal(|| None::<Failure>);
    let mut search = use_signal(String::new);
    // `search` drives the input; `search_applied` updates after the 250 ms
    // debounce so typing does not fire one HTTP request per keystroke.
    let search_applied = use_signal(String::new);
    // Latest-wins token so a slow response from an older filter never
    // overwrites rows loaded by a newer filter/page.
    let load_generation = use_hook(|| Arc::new(AtomicU64::new(0)));
    let mut drawing = use_signal(String::new);
    let mut status = use_signal(|| "All".to_string());
    let mut page = use_signal(|| 1i32);
    let mut page_size = use_signal(|| DEFAULT_PAGE_SIZE);
    let hidden = use_signal(BTreeSet::<String>::new);
    let mut picker_open = use_signal(|| false);
    let mut reload = use_signal(|| 0u32);
    let mut sheet = SheetState::use_init();
    // Do not auto-refresh the workbook behind an NDT form. The window's
    // explicit reload prompt handles that route.
    let remote_revision = try_use_context::<crate::window::RemoteRevision>()
        .filter(|_| kind != MasterGridKind::Qc(QcGridKind::Ndt));
    let mut seen_remote = use_signal(|| remote_revision.map_or(0, |ctx| (ctx.0)()));
    let mut remote_request = use_signal(|| 0u32);
    let mut deferred = use_signal(|| false);
    let started_remote = use_hook(|| Rc::new(Cell::new(0u32)));
    use_effect(move || {
        if let Some(remote) = remote_revision {
            let revision = (remote.0)();
            let pending = deferred() || revision != seen_remote();
            if pending && can_reconcile_remote(sheet.active.read().as_ref()) {
                seen_remote.set(revision);
                deferred.set(false);
                remote_request += 1;
            }
        }
    });

    let loader_code = project_code.clone();
    use_effect(move || {
        let _tick = reload();
        let ordinal = remote_request();
        let from_remote = started_remote.replace(ordinal) != ordinal;
        let _parent_refresh = external_reload.map(|signal| signal());
        let current_page = page();
        let current_page_size = page_size();
        let term = search_applied();
        let drawing_no = drawing();
        let chosen_status = status();
        let code = loader_code.clone();
        let client = api.read().clone();
        let local = store.read().clone();
        let generation = load_generation.fetch_add(1, Ordering::SeqCst) + 1;
        let load_generation = load_generation.clone();
        spawn(async move {
            if from_remote && !can_reconcile_remote(sheet.active.peek().as_ref()) {
                deferred.set(true);
                loading.set(false);
                return;
            }
            loading.set(true);
            failure.set(None);
            let query = grid_query(&term, &drawing_no, &chosen_status);
            let key = grid_key(
                &client,
                kind,
                &code,
                current_page,
                current_page_size,
                &query,
            );
            let result = match kind {
                MasterGridKind::DataControl => {
                    client
                        .data_control(&code, current_page, current_page_size, &query)
                        .await
                }
                MasterGridKind::Qc(qc_kind) => {
                    client
                        .qc_grid(
                            &code,
                            qc_kind.route(),
                            current_page,
                            current_page_size,
                            &query,
                        )
                        .await
                }
            };
            if load_generation.load(Ordering::SeqCst) != generation {
                return;
            }
            if from_remote && !can_reconcile_remote(sheet.active.peek().as_ref()) {
                deferred.set(true);
                loading.set(false);
                return;
            }
            match result {
                Ok(result) => {
                    if let Ok(bytes) = serde_json::to_vec(&result) {
                        let _ = local
                            .cache_put(CachedResponse {
                                resource_key: key.clone(),
                                body: bytes,
                                fetched_at: Utc::now(),
                            })
                            .await;
                    }
                    if load_generation.load(Ordering::SeqCst) != generation {
                        return;
                    }
                    // The cache write yielded. An editor may have opened
                    // meanwhile; do not replace the row beneath its draft.
                    if from_remote && !can_reconcile_remote(sheet.active.peek().as_ref()) {
                        deferred.set(true);
                        loading.set(false);
                        return;
                    }
                    total.set(result.total);
                    rows.set(result.items);
                    loaded_key.set(Some(key));
                }
                Err(error) if error.is_offline() => {
                    if from_remote && loaded_key.peek().as_ref() == Some(&key) {
                        // The connection fell again after the poll. Keep the
                        // screen; recovery sends another revision.
                        loading.set(false);
                        return;
                    }
                    let cached = local.cache_get(&key).await;
                    if load_generation.load(Ordering::SeqCst) != generation {
                        return;
                    }
                    let cached = match cached {
                        Ok(Some(value)) => {
                            serde_json::from_slice::<PagedResult<DataControlRowDto>>(&value.body)
                                .map_err(|_| "The saved copy could not be read.".to_string())
                        }
                        Ok(None) => Err(
                            "The server is offline and there is no saved copy for these filters."
                                .into(),
                        ),
                        Err(error) => Err(format!("Could not read the saved copy: {error}")),
                    };
                    match cached {
                        Ok(result) => {
                            total.set(result.total);
                            rows.set(result.items);
                            loaded_key.set(Some(key));
                        }
                        Err(message) => {
                            loaded_key.set(None);
                            rows.set(Vec::new());
                            total.set(0);
                            failure.set(Some(Failure::Server(message)));
                        }
                    }
                }
                Err(error) => {
                    failure.set(Some(if error.status() == Some(403) {
                        Failure::Forbidden
                    } else {
                        Failure::Server(error.to_string())
                    }));
                    on_error.call(error.to_string());
                    loaded_key.set(None);
                    rows.set(Vec::new());
                    total.set(0);
                }
            }
            loading.set(false);
        });
    });

    sheet.use_sync_selection(move |id| rows.read().iter().any(|row| row_key(row) == id));
    let row_window = sheet.use_row_window(move || rows.read().len());

    let user_hidden = hidden();
    let columns = visible_columns(kind.columns(), &user_hidden);
    let current_page = page();
    let page_count = crate::ui::page_count_for(total(), page_size());
    let status_options = vec![
        ("All".to_string(), "All".to_string()),
        ("Completed".to_string(), "Completed".to_string()),
        ("Not Complete".to_string(), "Not complete".to_string()),
    ];
    let failure_now = failure();
    let visible_query = grid_query(&search_applied(), &drawing(), &status());
    let visible_key = grid_key(
        &api.read(),
        kind,
        &project_code,
        page(),
        page_size(),
        &visible_query,
    );
    let rows_now = if loaded_key.read().as_deref() == Some(visible_key.as_str()) {
        rows()
    } else {
        Vec::new()
    };
    let active_cell = (sheet.active)();
    let window = row_window();

    let code_for_kbd = project_code.clone();
    let keyboard = use_callback(move |event: KeyboardEvent| {
        // Fold in-progress typing into `ActiveCell.draft` before any branch
        // inspects `cell.draft` or `cell.dirty()`.
        fold_draft(sheet.active, sheet.draft);
        let Some(cell) = (sheet.active)() else {
            return;
        };
        let make_write = || {
            GridWrite::new(
                api.read().clone(),
                store.read().clone(),
                code_for_kbd.clone(),
                on_error,
                on_notice,
                reload,
            )
        };
        if event.modifiers().ctrl() {
            match event.key() {
                Key::Character(text) if text.eq_ignore_ascii_case("v") => {
                    event.prevent_default();
                    let cols = visible_columns(kind.columns(), &hidden());
                    paste_from_clipboard(
                        &|key| kind.editable(key),
                        kind.read_only(),
                        cols,
                        make_write(),
                        rows,
                        sheet.active,
                        sheet.draft,
                    );
                }
                Key::Character(text) if text.eq_ignore_ascii_case("c") && !cell.editing => {
                    event.prevent_default();
                    let corner = (sheet.anchor)().unwrap_or(CellRef {
                        row: cell.row.clone(),
                        key: cell.key.clone(),
                    });
                    copy_selection(
                        &rows(),
                        &visible_columns(kind.columns(), &hidden()),
                        &corner,
                        &cell,
                        on_error,
                        on_notice,
                    );
                }
                Key::Character(text) if text.eq_ignore_ascii_case("d") && !cell.editing => {
                    event.prevent_default();
                    let corner = (sheet.anchor)().unwrap_or(CellRef {
                        row: cell.row.clone(),
                        key: cell.key.clone(),
                    });
                    fill_down(
                        &|key| kind.editable(key),
                        make_write(),
                        &rows(),
                        &visible_columns(kind.columns(), &hidden()),
                        &corner,
                        &cell,
                    );
                }
                _ => {}
            }
            return;
        }
        if event.modifiers().alt() || event.modifiers().meta() {
            return;
        }
        let all = rows();
        let cols = visible_columns(kind.columns(), &hidden());
        let editing = cell.editing;
        match event.key() {
            Key::Escape => {
                event.prevent_default();
                if editing {
                    if let Some(current) = sheet.active.write().as_mut()
                        && current.row == cell.row
                        && current.key == cell.key
                    {
                        current.draft = current.original.clone();
                        current.editing = false;
                        sheet.draft.set(current.draft.clone());
                    }
                } else {
                    sheet.clear_active();
                }
            }
            Key::Enter => {
                event.prevent_default();
                let delta = if event.modifiers().shift() { -1 } else { 1 };
                let next = move_selection(&all, &cols, &cell, delta, 0);
                commit_and_move(make_write(), &all, &cell, next, sheet.active);
            }
            Key::Tab => {
                event.prevent_default();
                let next = tab_target(
                    &|key| kind.editable(key),
                    &all,
                    &cols,
                    &cell,
                    !event.modifiers().shift(),
                );
                commit_and_move(make_write(), &all, &cell, next, sheet.active);
            }
            Key::ArrowDown => {
                event.prevent_default();
                let next = move_selection(&all, &cols, &cell, 1, 0);
                commit_and_move(make_write(), &all, &cell, next, sheet.active);
            }
            Key::ArrowUp => {
                event.prevent_default();
                let next = move_selection(&all, &cols, &cell, -1, 0);
                commit_and_move(make_write(), &all, &cell, next, sheet.active);
            }
            Key::ArrowLeft if !editing => {
                event.prevent_default();
                if let Some(next) = move_selection(&all, &cols, &cell, 0, -1) {
                    sheet.active.set(Some(next));
                }
            }
            Key::ArrowRight if !editing => {
                event.prevent_default();
                if let Some(next) = move_selection(&all, &cols, &cell, 0, 1) {
                    sheet.active.set(Some(next));
                }
            }
            Key::Home if !editing => {
                event.prevent_default();
                if let Some(next) = row_edge(&all, &cols, &cell, false) {
                    sheet.active.set(Some(next));
                }
            }
            Key::End if !editing => {
                event.prevent_default();
                if let Some(next) = row_edge(&all, &cols, &cell, true) {
                    sheet.active.set(Some(next));
                }
            }
            Key::F2 if !editing && kind.editable(&cell.key) => {
                event.prevent_default();
                if let Some(row) = all.iter().find(|row| row_key(row) == cell.row) {
                    let value = row.values.get(&cell.key).cloned().unwrap_or_default();
                    sheet.draft.set(value.clone());
                    sheet.active.set(Some(ActiveCell {
                        draft: value.clone(),
                        original: value,
                        editing: true,
                        ..cell
                    }));
                }
            }
            Key::Backspace if !editing && kind.editable(&cell.key) => {
                event.prevent_default();
                if let Some(row) = all.iter().find(|row| row_key(row) == cell.row) {
                    let original = row.values.get(&cell.key).cloned().unwrap_or_default();
                    sheet.draft.set(String::new());
                    sheet.active.set(Some(ActiveCell {
                        draft: String::new(),
                        original,
                        editing: true,
                        ..cell
                    }));
                }
            }
            Key::Delete if !editing && kind.editable(&cell.key) => {
                event.prevent_default();
                if let Some(row) = all.iter().find(|row| row_key(row) == cell.row)
                    && let Some(patch) = cell_patch(row, &cell.key, "")
                {
                    queue_patches(make_write(), vec![patch], "Cleared.".to_string());
                }
            }
            Key::Character(text)
                if !editing
                    && kind.editable(&cell.key)
                    && !text.is_empty()
                    && !text.chars().any(char::is_control) =>
            {
                event.prevent_default();
                if let Some(row) = all.iter().find(|row| row_key(row) == cell.row) {
                    let original = row.values.get(&cell.key).cloned().unwrap_or_default();
                    sheet.draft.set(text.clone());
                    sheet.active.set(Some(ActiveCell {
                        draft: text,
                        original,
                        editing: true,
                        ..cell
                    }));
                }
            }
            _ => {}
        }
    });

    let code_for_blur = project_code.clone();
    let on_blur_commit = use_callback(move |(blur_row, blur_key): (String, String)| {
        fold_draft(sheet.active, sheet.draft);
        let Some(cell) = (sheet.active)() else {
            return;
        };
        if cell.row != blur_row || cell.key != blur_key || !cell.editing {
            return;
        }
        if !cell.dirty() {
            if let Some(current) = sheet.active.write().as_mut() {
                current.editing = false;
            }
            return;
        }
        let all = rows();
        let Some(row) = all.iter().find(|row| row_key(row) == cell.row).cloned() else {
            return;
        };
        if let Some(current) = sheet.active.write().as_mut()
            && current.row == cell.row
            && current.key == cell.key
        {
            current.editing = false;
        }
        if let Some(patch) = cell_patch(&row, &cell.key, &cell.draft) {
            queue_patches(
                GridWrite::new(
                    api.read().clone(),
                    store.read().clone(),
                    code_for_blur.clone(),
                    on_error,
                    on_notice,
                    reload,
                ),
                vec![patch],
                "Saved.".to_string(),
            );
        }
    });

    let code_for_paste = project_code.clone();
    let ndt_selected_row = (kind == MasterGridKind::Qc(QcGridKind::Ndt))
        .then(|| {
            active_cell.as_ref().and_then(|cell| {
                rows_now
                    .iter()
                    .find(|row| row_key(row) == cell.row)
                    .cloned()
            })
        })
        .flatten();

    rsx! {
        div { class: "dc-page",
            if remote_revision.is_some_and(|context| (context.0)() != seen_remote()) || deferred() {
                div { class: "banner", role: "status",
                    span { "New data will load when you finish editing." }
                }
            }
            PageHead {
                title: kind.title().to_string(),
                sub: Some(kind.subtitle(total(), columns.len())),
                compact: true,
                on_pop_out,
                if let Some(actions) = header_actions {
                    {actions}
                }
                if kind == MasterGridKind::Qc(QcGridKind::Ndt) {
                    button {
                        class: "btn primary",
                        disabled: active_cell.is_none(),
                        onclick: move |_| {
                            if let (Some(handler), Some(row)) =
                                (on_row_activate, ndt_selected_row.clone())
                            {
                                handler.call(row);
                            }
                        },
                        "Enter report"
                    }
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
                if !kind.read_only() {
                    button {
                        class: if kind == MasterGridKind::DataControl { "btn primary" } else { "btn" },
                        onclick: move |_| {
                            let cols = visible_columns(kind.columns(), &hidden());
                            paste_from_clipboard(
                                &|key| kind.editable(key),
                                kind.read_only(),
                                cols,
                                GridWrite::new(
                                    api.read().clone(),
                                    store.read().clone(),
                                    code_for_paste.clone(),
                                    on_error,
                                    on_notice,
                                    reload,
                                ),
                                rows,
                                sheet.active,
                                sheet.draft,
                            );
                        },
                        "Paste from Excel"
                    }
                }
            }

            if picker_open() {
                {
                    render_column_picker(
                        kind.columns(),
                        |column, _| kind.is_frozen(column.key),
                        hidden,
                        sheet.active,
                    )
                }
            }

            div { class: "toolbar",
                input {
                    class: "inp",
                    r#type: "search",
                    placeholder: "Search drawing, joint, WPS",
                    value: "{search}",
                    oninput: move |event| {
                        sheet.clear_active();
                        let value = event.value();
                        search.set(value.clone());
                        page.set(1);
                        crate::ui::debounce_search(value, search, search_applied);
                    }
                }
                input {
                    class: "inp",
                    placeholder: "Drawing no",
                    value: "{drawing}",
                    oninput: move |event| {
                        sheet.clear_active();
                        drawing.set(event.value());
                        page.set(1);
                    }
                }
                crate::ui::Select {
                    value: status(),
                    options: status_options,
                    on_change: move |next: String| {
                        sheet.clear_active();
                        status.set(next);
                        page.set(1);
                    }
                }
                crate::ui::Select {
                    value: page_size().to_string(),
                    options: vec![
                        (DEFAULT_PAGE_SIZE.to_string(), "100 / page".to_string()),
                        ("0".to_string(), "All rows".to_string()),
                    ],
                    on_change: move |next: String| {
                        sheet.clear_active();
                        page_size.set(next.parse().unwrap_or(DEFAULT_PAGE_SIZE));
                        page.set(1);
                    }
                }
            }

            if let Some(Failure::Forbidden) = failure_now {
                Forbidden {
                    title: "Data Control is for project members with QC access.".to_string(),
                    detail: Some("Ask an administrator if you need to read or edit this project's QC data.".to_string()),
                }
            } else if let Some(Failure::Server(message)) = failure_now {
                div { class: "banner blocked", role: "alert",
                    span { class: "dot", "aria-hidden": "true" }
                    span { "{message}" }
                }
            } else if loading() && rows_now.is_empty() {
                SkeletonRows { rows: 8 }
            } else if rows_now.is_empty() {
                EmptyState {
                    title: "No joints in Data Control".to_string(),
                    detail: Some("Import a Weld Map or clear the filters.".to_string()),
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
                            is_frozen: &|column, _| kind.is_frozen(column.key),
                            css_frozen_widths: kind.css_frozen_widths(),
                            is_editable: &|_, column| kind.editable(column.key),
                            readonly_tooltip_suffix: Some(" — append-only QC evidence"),
                            mark_readonly_td: true,
                            mark_ro_cell: true,
                            cell_tone: None,
                            render_head: None,
                            render_custom_cell: None,
                            on_keydown: keyboard,
                            on_row_double_click: on_row_activate,
                            on_blur_commit: (!kind.read_only()).then_some(on_blur_commit),
                        })
                    }
                }

                SheetPager {
                    current_page,
                    page_count,
                    total: total(),
                    noun: "joints".to_string(),
                    on_prev: move |_| {
                        sheet.clear_active();
                        page -= 1;
                    },
                    on_next: move |_| {
                        sheet.clear_active();
                        page += 1;
                    },
                }
            }
        }
    }
}

#[cfg(test)]
mod remote_tests {
    use super::*;

    #[test]
    fn remote_rows_wait_for_the_editor_even_before_the_first_keystroke() {
        let mut cell = ActiveCell {
            row: "W1/J1".into(),
            key: "location".into(),
            draft: "old".into(),
            original: "old".into(),
            editing: true,
        };
        assert!(!can_reconcile_remote(Some(&cell)));
        cell.draft = "keep my draft".into();
        assert!(!can_reconcile_remote(Some(&cell)));
        assert_eq!(cell.draft, "keep my draft");
        cell.editing = false;
        assert!(can_reconcile_remote(Some(&cell)));
        assert!(can_reconcile_remote(None));
    }
}
