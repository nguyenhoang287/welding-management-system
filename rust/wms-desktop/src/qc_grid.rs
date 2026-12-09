//! The shared Excel-style grid for the three QC workbooks and Weld Summary.
//!
//! <para>One engine, four catalogues: Fit-up (21), Visual (31), NDT Request (23)
//! and Weld Summary (36). Every grid freezes the four identity columns, pins
//! the header, and uses the same Ctrl+C / Ctrl+D / Shift+click / Ctrl+V
//! behaviour as Data Control. Only workbook metadata is editable; QC evidence
//! stays append-only. Weld Summary is entirely read-only.</para>
//!
//! <para>The server serves each grid from its own catalogue through
//! `GET /qc-grid/{kind}`; the desktop falls back to a projection of the cached
//! Data Control rows when offline. Writes still go through the outbox as a
//! PATCH to `/data-control/rows`.</para>

use std::collections::BTreeSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use chrono::Utc;
use dioxus::prelude::*;
use wms_api::WmsApi;
use wms_contract::PagedResult;
use wms_contract::columns::{
    ColumnSpec, FIT_UP_REPORT_COLUMNS, NDT_REQUEST_COLUMNS, VISUAL_REPORT_COLUMNS,
    WELD_SUMMARY_COLUMNS,
};
use wms_contract::data_control::DataControlRowDto;
use wms_storage::SqliteStore;
use wms_sync::{CachedResponse, SyncStore, cache_keys};

use crate::ui::{EmptyState, Forbidden, PageHead, SkeletonRows};

/// Rows per page unless the person asks for everything (0 = no limit).
const DEFAULT_PAGE_SIZE: i32 = 100;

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

    fn columns(self) -> &'static [ColumnSpec] {
        match self {
            Self::FitUp => &FIT_UP_REPORT_COLUMNS,
            Self::Visual => &VISUAL_REPORT_COLUMNS,
            Self::Ndt => &NDT_REQUEST_COLUMNS,
            Self::WeldSummary => &WELD_SUMMARY_COLUMNS,
        }
    }

    /// The four identity columns stay visible while the sheet scrolls. `Joint
    /// No.` is always one of them, even when the workbook puts it after a
    /// couple of descriptive columns.
    fn is_frozen(self, key: &str) -> bool {
        matches!(key, "drawingNo" | "revNo" | "sheet" | "jointNo")
    }

    /// The workbook grids are a view of append-only QC evidence, not an entry
    /// surface. Request headers are frozen and an NDT request header is shared
    /// by the whole batch, so no key on any of these four grids is writable.
    fn editable(self, _key: &str) -> bool {
        false
    }

    fn read_only(self) -> bool {
        true
    }
}

fn editable(kind: QcGridKind, key: &str) -> bool {
    kind.editable(key)
}

fn is_frozen(kind: QcGridKind, key: &str) -> bool {
    kind.is_frozen(key)
}

#[derive(Debug, Clone, PartialEq)]
enum Failure {
    Forbidden,
    Server(String),
}

use crate::grid;
use crate::grid::{
    ActiveCell, ActiveCellInput, CellRef, GridWrite, ROW_HEIGHT, ROW_OVERSCAN, active_at,
    cell_class, cell_patch, commit_and_move, copy_selection, fold_draft, move_selection,
    queue_patches, row_key, selection_bounds,
};

fn width_style(column: ColumnSpec) -> String {
    grid::width_style(column, false)
}

fn visible_columns(kind: QcGridKind, hidden: &BTreeSet<String>) -> Vec<ColumnSpec> {
    grid::visible_columns(kind.columns(), hidden)
}

fn tab_target(
    kind: QcGridKind,
    rows: &[DataControlRowDto],
    columns: &[ColumnSpec],
    cell: &ActiveCell,
    forward: bool,
) -> Option<ActiveCell> {
    grid::tab_target(&|key| editable(kind, key), rows, columns, cell, forward)
}

fn paste_from_clipboard(
    kind: QcGridKind,
    write: GridWrite,
    rows: Signal<Vec<DataControlRowDto>>,
    hidden: Signal<BTreeSet<String>>,
    active: Signal<Option<ActiveCell>>,
) {
    let columns = visible_columns(kind, &hidden());
    grid::paste_from_clipboard(
        &|key| editable(kind, key),
        kind.read_only(),
        columns,
        write,
        rows,
        active,
    );
}

fn fill_down(
    kind: QcGridKind,
    write: GridWrite,
    rows: &[DataControlRowDto],
    columns: &[ColumnSpec],
    anchor: &CellRef,
    cell: &ActiveCell,
) {
    grid::fill_down(
        &|key| editable(kind, key),
        write,
        rows,
        columns,
        anchor,
        cell,
    );
}

#[component]
pub fn QcGrid(
    kind: QcGridKind,
    project_code: String,
    api: ReadSignal<Arc<WmsApi>>,
    store: ReadSignal<Arc<SqliteStore>>,
    on_error: EventHandler<String>,
    on_notice: EventHandler<String>,
    /// Buttons the screen wants beside Refresh. The NDT report uses it for
    /// the request drawer, so the sheet stays the page's identity.
    #[props(default)]
    header_actions: Option<Element>,
    /// Double-click on a row. Weld Summary and the report grids leave it
    /// empty; NDT opens the report dialog for that joint.
    #[props(default)]
    on_row_activate: EventHandler<DataControlRowDto>,
    /// Bumped by the parent after a dialog writes, so the sheet reloads
    /// without reaching into the grid's own reload signal.
    #[props(default)]
    external_reload: Option<Signal<u32>>,
    #[props(default)] on_pop_out: Option<EventHandler<()>>,
) -> Element {
    let mut rows = use_signal(Vec::<DataControlRowDto>::new);
    let mut total = use_signal(|| 0i32);
    let mut loading = use_signal(|| true);
    let mut failure = use_signal(|| None::<Failure>);
    let mut search = use_signal(String::new);
    // The field shows `search`; the loader reads `search_applied`, which the
    // 250 ms debounce updates, so typing does not fire one request per key.
    let search_applied = use_signal(String::new);
    // Latest-wins token: a slower response for an older filter must not
    // overwrite the rows of a newer one.
    let load_generation = use_hook(|| Arc::new(AtomicU64::new(0)));
    let mut drawing = use_signal(String::new);
    let mut status = use_signal(|| "All".to_string());
    let mut page = use_signal(|| 1i32);
    // 0 asks the server for every row. The choice lives in the toolbar, not in
    // the pager, because the pager is hidden when there is only one page.
    let mut page_size = use_signal(|| DEFAULT_PAGE_SIZE);
    let mut hidden = use_signal(BTreeSet::<String>::new);
    let mut picker_open = use_signal(|| false);
    let mut active = use_signal(|| None::<ActiveCell>);
    // The text being typed, kept apart from `active` so a keystroke re-renders
    // one input instead of the whole sheet. `fold_draft` copies it into the
    // active cell before anything decides what to do with it.
    let mut draft = use_signal(String::new);
    let mut anchor = use_signal(|| None::<CellRef>);
    let mut reload = use_signal(|| 0u32);
    // Only the rows the viewport can show are rendered (grid::row_window): the
    // full sheet is tens of thousands of cells and half a second per page
    // change, and two dozen rows fit on screen. These two decide the window.
    let mut scroll_top = use_signal(|| 0f64);
    let mut viewport_h = use_signal(|| 1000f64);

    let loader_code = project_code.clone();
    use_effect(move || {
        let _tick = reload();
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
            loading.set(true);
            let mut query = String::new();
            if !term.trim().is_empty() {
                query.push_str("&q=");
                query.push_str(&urlencoding::encode(term.trim()));
            }
            if !drawing_no.trim().is_empty() {
                query.push_str("&drawingNo=");
                query.push_str(&urlencoding::encode(drawing_no.trim()));
            }
            if chosen_status != "All" {
                query.push_str("&status=");
                query.push_str(&urlencoding::encode(&chosen_status));
            }
            let path = format!(
                "/api/v1/projects/{}/qc-grid/{}",
                urlencoding::encode(&code),
                kind.route()
            );
            let key = cache_keys::key_for(
                &path,
                Some(&format!(
                    "page={current_page}&pageSize={current_page_size}{query}"
                )),
            );
            let result = client
                .qc_grid(&code, kind.route(), current_page, current_page_size, &query)
                .await;
            // A newer filter/page already started: this answer is stale and
            // must not touch rows, cache or the loading flag.
            if load_generation.load(Ordering::SeqCst) != generation {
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
                    failure.set(None);
                    total.set(result.total);
                    rows.set(result.items);
                }
                Err(error) if error.is_offline() => {
                    failure.set(None);
                    if let Ok(Some(cached)) = local.cache_get(&key).await
                        && let Ok(result) =
                            serde_json::from_slice::<PagedResult<DataControlRowDto>>(&cached.body)
                    {
                        total.set(result.total);
                        rows.set(result.items);
                    }
                }
                Err(error) => {
                    failure.set(Some(if error.status() == Some(403) {
                        Failure::Forbidden
                    } else {
                        Failure::Server(error.to_string())
                    }));
                    on_error.call(error.to_string());
                    rows.set(Vec::new());
                    total.set(0);
                }
            }
            loading.set(false);
        });
    });

    // A page change, a filter or a delete can remove the selected row. Keeping
    // the active cell pointed at a row that is no longer loaded would make the
    // next paste fail with "that row is gone".
    use_effect(move || {
        let present = active()
            .as_ref()
            .is_some_and(|cell| rows().iter().any(|row| row_key(row) == cell.row));
        if active().is_some() && !present {
            active.set(None);
        }
    });

    // A filter or page change can drop the fixed corner of a Shift+click range.
    // Dropping the range is kinder than silently copying a different rectangle.
    use_effect(move || {
        let present = anchor()
            .as_ref()
            .is_some_and(|cell| rows().iter().any(|row| row_key(row) == cell.row));
        if anchor().is_some() && !present {
            anchor.set(None);
        }
    });

    let user_hidden = hidden();
    let columns = visible_columns(kind, &user_hidden);
    let current_page = page();
    let page_count = crate::ui::page_count_for(total(), page_size());
    let status_options = vec![
        ("All".to_string(), "All".to_string()),
        ("Completed".to_string(), "Completed".to_string()),
        ("Not Complete".to_string(), "Not complete".to_string()),
    ];
    let failure_now = failure();
    let rows_now = rows();
    // A memo, not a plain expression: a scroll event changes `scroll_top` many
    // times per second, and the page must repaint only when the window itself
    // moves to another row.
    let row_window = use_memo(move || {
        crate::grid::row_window(
            scroll_top(),
            viewport_h(),
            rows().len(),
            ROW_HEIGHT,
            ROW_OVERSCAN,
        )
    });
    let client = api.read().clone();
    let local = store.read().clone();
    let code = project_code.clone();
    let active_cell = active();
    let active_key = active_cell.as_ref().map(|cell| cell.key.as_str());
    let anchor_cell = anchor();
    let selection = match (&anchor_cell, &active_cell) {
        (Some(anchor), Some(focus)) => selection_bounds(anchor, focus, &rows_now, &columns),
        _ => None,
    };
    let (window_start, window_end) = {
        let (start, end) = row_window();
        // The cell being edited must exist even when the viewport has scrolled
        // away from it, or its input disappears mid-keystroke.
        match active_cell
            .as_ref()
            .and_then(|cell| rows_now.iter().position(|row| row_key(row) == cell.row))
        {
            Some(index) => (start.min(index), end.max(index + 1)),
            None => (start, end),
        }
    };
    let rows_len = rows_now.len();
    let trailing = ((rows_len.saturating_sub(window_end)) as f64 * ROW_HEIGHT) as i64;
    let frozen_count = columns
        .iter()
        .filter(|column| is_frozen(kind, column.key))
        .count();
    let scrolling_count = columns.len() - frozen_count;

    // One keyboard owner for the whole sheet. The selected input keeps focus;
    // its keydown bubbles here, so moving a cell does not rebuild 104 handlers.
    let keyboard = {
        let client = client.clone();
        let local = local.clone();
        let code = code.clone();
        let mut active = active;
        let mut draft = draft;
        let anchor = anchor;
        let rows = rows;
        let hidden = hidden;
        let reload = reload;
        move |event: KeyboardEvent| {
            // Whatever was typed is now what the active cell means: fold it in
            // once, before any branch below reads `cell.draft`.
            fold_draft(active, draft);
            let Some(cell) = active() else {
                return;
            };
            if event.modifiers().ctrl() {
                match event.key() {
                    Key::Character(text) if text.eq_ignore_ascii_case("v") => {
                        event.prevent_default();
                        paste_from_clipboard(
                            kind,
                            GridWrite::new(
                                client.clone(),
                                local.clone(),
                                code.clone(),
                                on_error,
                                on_notice,
                                reload,
                            ),
                            rows,
                            hidden,
                            active,
                        );
                    }
                    // A single cell has no range; use the cell itself as both
                    // corners so copy still works without a Shift+click.
                    Key::Character(text) if text.eq_ignore_ascii_case("c") && !cell.editing => {
                        event.prevent_default();
                        let corner = anchor().unwrap_or(CellRef {
                            row: cell.row.clone(),
                            key: cell.key.clone(),
                        });
                        copy_selection(
                            &rows(),
                            &visible_columns(kind, &hidden()),
                            &corner,
                            &cell,
                            on_error,
                            on_notice,
                        );
                    }
                    Key::Character(text) if text.eq_ignore_ascii_case("d") && !cell.editing => {
                        event.prevent_default();
                        let corner = anchor().unwrap_or(CellRef {
                            row: cell.row.clone(),
                            key: cell.key.clone(),
                        });
                        fill_down(
                            kind,
                            GridWrite::new(
                                client.clone(),
                                local.clone(),
                                code.clone(),
                                on_error,
                                on_notice,
                                reload,
                            ),
                            &rows(),
                            &visible_columns(kind, &hidden()),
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
            let columns = visible_columns(kind, &hidden());
            let editing = cell.editing;
            match event.key() {
                Key::Escape => {
                    event.prevent_default();
                    if editing {
                        if let Some(current) = active.write().as_mut()
                            && current.row == cell.row
                            && current.key == cell.key
                        {
                            current.draft = current.original.clone();
                            current.editing = false;
                            draft.set(current.draft.clone());
                        }
                    } else {
                        active.set(None);
                    }
                }
                Key::Enter => {
                    event.prevent_default();
                    let next = if event.modifiers().shift() {
                        move_selection(&all, &columns, &cell, -1, 0)
                    } else {
                        move_selection(&all, &columns, &cell, 1, 0)
                    };
                    commit_and_move(
                        GridWrite::new(
                            client.clone(),
                            local.clone(),
                            code.clone(),
                            on_error,
                            on_notice,
                            reload,
                        ),
                        &all,
                        &cell,
                        next,
                        active,
                    );
                }
                Key::Tab => {
                    event.prevent_default();
                    let next = tab_target(kind, &all, &columns, &cell, !event.modifiers().shift());
                    commit_and_move(
                        GridWrite::new(
                            client.clone(),
                            local.clone(),
                            code.clone(),
                            on_error,
                            on_notice,
                            reload,
                        ),
                        &all,
                        &cell,
                        next,
                        active,
                    );
                }
                Key::ArrowDown => {
                    event.prevent_default();
                    let next = move_selection(&all, &columns, &cell, 1, 0);
                    commit_and_move(
                        GridWrite::new(
                            client.clone(),
                            local.clone(),
                            code.clone(),
                            on_error,
                            on_notice,
                            reload,
                        ),
                        &all,
                        &cell,
                        next,
                        active,
                    );
                }
                Key::ArrowUp => {
                    event.prevent_default();
                    let next = move_selection(&all, &columns, &cell, -1, 0);
                    commit_and_move(
                        GridWrite::new(
                            client.clone(),
                            local.clone(),
                            code.clone(),
                            on_error,
                            on_notice,
                            reload,
                        ),
                        &all,
                        &cell,
                        next,
                        active,
                    );
                }
                Key::ArrowLeft if !editing => {
                    event.prevent_default();
                    if let Some(next) = move_selection(&all, &columns, &cell, 0, -1) {
                        active.set(Some(next));
                    }
                }
                Key::ArrowRight if !editing => {
                    event.prevent_default();
                    if let Some(next) = move_selection(&all, &columns, &cell, 0, 1) {
                        active.set(Some(next));
                    }
                }
                Key::Home if !editing => {
                    event.prevent_default();
                    if let Some(row) = all.iter().position(|row| row_key(row) == cell.row)
                        && let Some(next) = active_at(&all, &columns, row, 0, false)
                    {
                        active.set(Some(next));
                    }
                }
                Key::End if !editing => {
                    event.prevent_default();
                    if let Some(row) = all.iter().position(|row| row_key(row) == cell.row)
                        && let Some(next) =
                            active_at(&all, &columns, row, columns.len().saturating_sub(1), false)
                    {
                        active.set(Some(next));
                    }
                }
                Key::F2 if !editing && editable(kind, &cell.key) => {
                    event.prevent_default();
                    if let Some(row) = all.iter().find(|row| row_key(row) == cell.row) {
                        let value = row.values.get(&cell.key).cloned().unwrap_or_default();
                        draft.set(value.clone());
                        active.set(Some(ActiveCell {
                            draft: value.clone(),
                            original: value,
                            editing: true,
                            ..cell
                        }));
                    }
                }
                Key::Backspace if !editing && editable(kind, &cell.key) => {
                    event.prevent_default();
                    if let Some(row) = all.iter().find(|row| row_key(row) == cell.row) {
                        let original = row.values.get(&cell.key).cloned().unwrap_or_default();
                        draft.set(String::new());
                        active.set(Some(ActiveCell {
                            draft: String::new(),
                            original,
                            editing: true,
                            ..cell
                        }));
                    }
                }
                Key::Delete if !editing && editable(kind, &cell.key) => {
                    event.prevent_default();
                    if let Some(row) = all.iter().find(|row| row_key(row) == cell.row)
                        && let Some(patch) = cell_patch(row, &cell.key, "")
                    {
                        queue_patches(
                            GridWrite::new(
                                client.clone(),
                                local.clone(),
                                code.clone(),
                                on_error,
                                on_notice,
                                reload,
                            ),
                            vec![patch],
                            "Cleared.".to_string(),
                        );
                    }
                }
                Key::Character(text)
                    if !editing
                        && editable(kind, &cell.key)
                        && !text.is_empty()
                        && !text.chars().any(char::is_control) =>
                {
                    event.prevent_default();
                    if let Some(row) = all.iter().find(|row| row_key(row) == cell.row) {
                        let original = row.values.get(&cell.key).cloned().unwrap_or_default();
                        draft.set(text.clone());
                        active.set(Some(ActiveCell {
                            draft: text,
                            original,
                            editing: true,
                            ..cell
                        }));
                    }
                }
                _ => {}
            }
        }
    };

    rsx! {
        div { class: "dc-page",
        PageHead {
            title: kind.title().to_string(),
            sub: Some(match kind {
                QcGridKind::Ndt => format!(
                    "{} joints · {} columns · select a row, then Enter report",
                    total(),
                    columns.len()
                ),
                QcGridKind::WeldSummary => format!(
                    "{} joints · {} columns · read-only roll-up",
                    total(),
                    columns.len()
                ),
                _ => format!(
                    "{} joints · {} columns · Excel-style entry",
                    total(),
                    columns.len()
                ),
            }),
            compact: true,
            on_pop_out,
            if let Some(actions) = header_actions {
                {actions}
            }
            if kind == QcGridKind::Ndt {
                button {
                    class: "btn primary",
                    disabled: active().is_none(),
                    onclick: {
                        let row = active()
                            .and_then(|cell| rows().into_iter().find(|row| row_key(row) == cell.row));
                        move |_| {
                            if let Some(row) = row.clone() {
                                on_row_activate.call(row);
                            }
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
                    class: "btn",
                    onclick: {
                        let client = client.clone();
                        let local = local.clone();
                        let code = code.clone();
                        move |_| {
                            paste_from_clipboard(
                                kind,
                                GridWrite::new(
                                    client.clone(),
                                    local.clone(),
                                    code.clone(),
                                    on_error,
                                    on_notice,
                                    reload,
                                ),
                                rows,
                                hidden,
                                active,
                            );
                        }
                    },
                    "Paste from Excel"
                }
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
                    for column in kind.columns().iter() {
                        {
                            let fixed = is_frozen(kind, column.key);
                            let checked = fixed || !hidden().contains(column.key);
                            rsx! {
                                label { key: "{column.key}", class: "dc-pick",
                                    input {
                                        r#type: "checkbox",
                                        checked,
                                        disabled: fixed,
                                        onchange: move |_| {
                                            if fixed { return; }
                                            let mut set = hidden.write();
                                            if !set.remove(column.key) {
                                                set.insert(column.key.to_string());
                                                if active().as_ref().is_some_and(|cell| cell.key == column.key) {
                                                    active.set(None);
                                                }
                                            }
                                        }
                                    }
                                    span { "{column.header}" }
                                }
                            }
                        }
                    }
                }
            }
        }

        div { class: "toolbar",
            input {
                class: "inp",
                r#type: "search",
                placeholder: "Search drawing, joint, WPS",
                value: "{search}",
                oninput: move |event| {
                    active.set(None);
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
                    active.set(None);
                    drawing.set(event.value());
                    page.set(1);
                }
            }
            crate::ui::Select {
                value: status(),
                options: status_options,
                on_change: move |next: String| {
                    active.set(None);
                    status.set(next);
                    page.set(1);
                }
            }
            // How many rows one page holds. "All rows" sends pageSize=0, which
            // the server reads as no limit.
            crate::ui::Select {
                value: page_size().to_string(),
                options: vec![
                    (DEFAULT_PAGE_SIZE.to_string(), "100 / page".to_string()),
                    ("0".to_string(), "All rows".to_string()),
                ],
                on_change: move |next: String| {
                    active.set(None);
                    page_size.set(next.parse().unwrap_or(DEFAULT_PAGE_SIZE));
                    page.set(1);
                }
            }
            // No page note here: the pager at the bottom of the grid already
            // states the page, and two copies of it read like two facts.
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
                div {
                    class: "dc-scroll",
                    tabindex: "0",
                    onkeydown: keyboard,
                    // The window follows the scrollbar; the height is re-read
                    // here as well as on mount so a resized window still fills.
                    onmounted: move |event| {
                        let mounted = event.data();
                        spawn(async move {
                            if let Ok(rect) = mounted.get_client_rect().await {
                                viewport_h.set(rect.height());
                            }
                        });
                    },
                    onscroll: move |event| {
                        let data = event.data();
                        scroll_top.set(data.scroll_top());
                        let height = f64::from(data.client_height());
                        if (viewport_h() - height).abs() > 0.5 {
                            viewport_h.set(height);
                        }
                    },
                    // The rows below the window are this padding: the container is
                    // the scroll content, so the scrollbar keeps the height of the
                    // full sheet while the tables only hold the window.
                    div { class: "dc-grid-inner", style: "padding-bottom:{trailing}px",
                        // Frozen pane. Sticky is on this DIV, not on table cells:
                        // a 104-column table with separate borders cannot keep
                        // header cells and body cells pinned in step.
                        // No width here: the pane is sized by the pinned table
                        // itself (.dc-left { width: max-content }). A width
                        // computed from column hints came out 20px short, and the
                        // table then ran on under the pane and covered the first
                        // header of the scrolling side.
                        div { class: "dc-left",
                            table { class: "tbl data-control-table dc-left-table",
                                thead {
                                    tr {
                                        for column in columns.iter().filter(|column| is_frozen(kind, column.key)) {
                                            {
                                                let mut head_class = cell_class(*column).to_string();
                                                if active_key == Some(column.key) {
                                                    head_class.push_str(" dc-active-col");
                                                }
                                                rsx! {
                                                    th {
                                                        key: "{column.key}",
                                                        scope: "col",
                                                        class: "{head_class}",
                                                        title: "{column.header}",
                                                        "{column.header}"
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                                tbody {
                                    // The rows above the window are one empty cell whose
                                    // height is exactly what those rows would take.
                                    if window_start > 0 {
                                        tr { td { class: "dc-spacer", colspan: "{frozen_count}", style: "height:{window_start as f64 * ROW_HEIGHT}px" } }
                                    }
                                    for (row_index, row) in rows_now.iter().enumerate().skip(window_start).take(window_end - window_start) {
                                        {
                                            let row_id = row_key(row);
                                            let row_active = active_cell
                                                .as_ref()
                                                .is_some_and(|cell| cell.row == row_id);
                                            rsx! {
                                                tr {
                                                    key: "{row_id}",
                                                    class: if row_active { "dc-active-row" } else { "" },
                                                    ondoubleclick: {
                                                        let row_for_open = row.clone();
                                                        move |_| on_row_activate.call(row_for_open.clone())
                                                    },
                                                    for (column_index, column) in columns.iter().enumerate().filter(|(_, column)| is_frozen(kind, column.key)) {
                                                        {
                                                            let key = column.key.to_string();
                                                            let value = row.values.get(column.key).cloned().unwrap_or_default();
                                                            let can_edit = editable(kind, column.key);
                                                            let is_active = active_cell
                                                                .as_ref()
                                                                .is_some_and(|cell| cell.row == row_id && cell.key == key);
                                                            let is_editing = is_active
                                                                && active_cell.as_ref().is_some_and(|cell| cell.editing);
                                                            let input_value = if is_editing {
                                                                active_cell.as_ref().map(|cell| cell.draft.clone()).unwrap_or_default()
                                                            } else {
                                                                value.clone()
                                                            };
                                                            let mut cell_class_name = cell_class(*column).to_string();
                                                            let in_range = selection.is_some_and(|(first_row, last_row, first_column, last_column)| {
                                                                row_index >= first_row
                                                                    && row_index <= last_row
                                                                    && column_index >= first_column
                                                                    && column_index <= last_column
                                                            });
                                                            if in_range {
                                                                cell_class_name.push_str(" dc-selected");
                                                            }
                                                            if !can_edit {
                                                                cell_class_name.push_str(" dc-readonly-cell");
                                                            }
                                                            let row_id = row_id.clone();
                                                            let value_for_click = value.clone();
                                                            let value_for_title = value.clone();
                                                            let mut active_for_cell = active;
                                                            let row_for_click = row_id.clone();
                                                            let key_for_click = key.clone();
                                                            let row_for_input = row_id.clone();
                                                            let key_for_input = key.clone();
                                                            rsx! {
                                                                td {
                                                                    key: "{key}",
                                                                    class: "{cell_class_name}",
                                                                    style: "{width_style(*column)}",
                                                                    if is_active {
                                                                        ActiveCellInput {
                                                                            value: input_value,
                                                                            can_edit,
                                                                            editing: is_editing,
                                                                            title: if can_edit { value_for_title } else { format!("{value_for_title} — append-only QC evidence") },
                                                                            draft,
                                                                            on_click: {
                                                                                // Entering edit mode shows the cell's own text, so
                                                                                // the draft signal starts from it.
                                                                                let mut draft_for_click = draft;
                                                                                move |_| {
                                                                                    if can_edit && !is_editing
                                                                                        && let Some(current) = active_for_cell.write().as_mut()
                                                                                            && current.row == row_for_click && current.key == key_for_click {
                                                                                                current.editing = true;
                                                                                                draft_for_click.set(current.draft.clone());
                                                                                            }
                                                                                }
                                                                            },
                                                                            on_input: move |typed: String| {
                                                                                if !can_edit {
                                                                                    return;
                                                                                }
                                                                                // Only the draft signal moves here, so typing
                                                                                // does not rebuild the sheet; `fold_draft` copies
                                                                                // it into the active cell when a key or a blur
                                                                                // decides what to do with it.
                                                                                if active_for_cell().as_ref().is_some_and(|current| {
                                                                                    current.row == row_for_input && current.key == key_for_input
                                                                                }) {
                                                                                    draft.set(typed);
                                                                                    if let Some(current) = active_for_cell.write().as_mut() {
                                                                                        current.editing = true;
                                                                                    }
                                                                                }
                                                                            },
                                                                            on_blur: {
                                                                                let client = client.clone();
                                                                                let local = local.clone();
                                                                                let code = code.clone();
                                                                                move |_| {
                                                                                    fold_draft(active, draft);
                                                                                    let Some(cell) = active() else { return };
                                                                                    if !cell.dirty() {
                                                                                        return;
                                                                                    }
                                                                                    let all = rows();
                                                                                    let Some(row) = all
                                                                                        .iter()
                                                                                        .find(|row| row_key(row) == cell.row)
                                                                                        .cloned()
                                                                                    else {
                                                                                        return;
                                                                                    };
                                                                                    if let Some(current) = active.write().as_mut()
                                                                                        && current.row == cell.row && current.key == cell.key {
                                                                                            current.editing = false;
                                                                                        }
                                                                                    if let Some(patch) = cell_patch(&row, &cell.key, &cell.draft) {
                                                                                        queue_patches(
                                                                                            GridWrite::new(
                                                                                                client.clone(),
                                                                                                local.clone(),
                                                                                                code.clone(),
                                                                                                on_error,
                                                                                                on_notice,
                                                                                                reload,
                                                                                            ),
                                                                                            vec![patch],
                                                                                            "Saved.".to_string(),
                                                                                        );
                                                                                    }
                                                                                }
                                                                            },
                                                                        }
                                                                    } else {
                                                                        div {
                                                                            class: if can_edit { "dc-cell editable" } else { "dc-cell ro" },
                                                                            role: "gridcell",
                                                                            tabindex: "-1",
                                                                            title: if can_edit { value_for_title } else { format!("{value_for_title} — append-only QC evidence") },
                                                                            onclick: {
                                                                                let value = value_for_click;
                                                                                let mut anchor_for_click = anchor;
                                                                                let row_for_anchor = row_id.clone();
                                                                                let key_for_anchor = key.clone();
                                                                                move |event| {
                                                                                    // Shift+click extends the range; a plain click starts a new one.
                                                                                    if !event.modifiers().shift() || anchor_for_click().is_none() {
                                                                                        anchor_for_click.set(Some(CellRef {
                                                                                            row: row_for_anchor.clone(),
                                                                                            key: key_for_anchor.clone(),
                                                                                        }));
                                                                                    }
                                                                                    active_for_cell.set(Some(ActiveCell {
                                                                                        row: row_id.clone(),
                                                                                        key: key.clone(),
                                                                                        draft: value.clone(),
                                                                                        original: value.clone(),
                                                                                        editing: false,
                                                                                    }));
                                                                                }
                                                                            },
                                                                            "{value}"
                                                                        }
                                                                    }
                                                                }
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        div { class: "dc-right",
                            table { class: "tbl data-control-table dc-right-table",
                                thead {
                                    tr {
                                        for column in columns.iter().filter(|column| !is_frozen(kind, column.key)) {
                                            {
                                                let mut head_class = cell_class(*column).to_string();
                                                if active_key == Some(column.key) {
                                                    head_class.push_str(" dc-active-col");
                                                }
                                                rsx! {
                                                    th {
                                                        key: "{column.key}",
                                                        scope: "col",
                                                        class: "{head_class}",
                                                        style: "{width_style(*column)}",
                                                        title: "{column.header}",
                                                        "{column.header}"
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                        tbody {
                            // Same window as the frozen pane, or the two tables
                            // would not share a row line.
                            if window_start > 0 {
                                tr { td { class: "dc-spacer", colspan: "{scrolling_count}", style: "height:{window_start as f64 * ROW_HEIGHT}px" } }
                            }
                            for (row_index, row) in rows_now.iter().enumerate().skip(window_start).take(window_end - window_start) {
                                {
                                    let row_id = row_key(row);
                                    let row_active = active_cell
                                        .as_ref()
                                        .is_some_and(|cell| cell.row == row_id);
                                    rsx! {
                                        tr {
                                            key: "{row_id}",
                                            class: if row_active { "dc-active-row" } else { "" },
                                            ondoubleclick: {
                                                let row_for_open = row.clone();
                                                move |_| on_row_activate.call(row_for_open.clone())
                                            },
                                            for (column_index, column) in columns.iter().enumerate().filter(|(_, column)| !is_frozen(kind, column.key)) {
                                                {
                                                    let key = column.key.to_string();
                                                    let value = row.values.get(column.key).cloned().unwrap_or_default();
                                                    let can_edit = editable(kind, column.key);
                                                    let is_active = active_cell
                                                        .as_ref()
                                                        .is_some_and(|cell| cell.row == row_id && cell.key == key);
                                                    let is_editing = is_active
                                                        && active_cell.as_ref().is_some_and(|cell| cell.editing);
                                                    let input_value = if is_editing {
                                                        active_cell.as_ref().map(|cell| cell.draft.clone()).unwrap_or_default()
                                                    } else {
                                                        value.clone()
                                                    };
                                                    let mut cell_class_name = cell_class(*column).to_string();
                                                    let in_range = selection.is_some_and(|(first_row, last_row, first_column, last_column)| {
                                                        row_index >= first_row
                                                            && row_index <= last_row
                                                            && column_index >= first_column
                                                            && column_index <= last_column
                                                    });
                                                    if in_range {
                                                        cell_class_name.push_str(" dc-selected");
                                                    }
                                                    if !can_edit {
                                                        cell_class_name.push_str(" dc-readonly-cell");
                                                    }
                                                    let row_id = row_id.clone();
                                                    let value_for_click = value.clone();
                                                    let value_for_title = value.clone();
                                                    let mut active_for_cell = active;
                                                    let row_for_click = row_id.clone();
                                                    let key_for_click = key.clone();
                                                    let row_for_input = row_id.clone();
                                                    let key_for_input = key.clone();
                                                    rsx! {
                                                        td {
                                                            key: "{key}",
                                                            class: "{cell_class_name}",
                                                            style: "{width_style(*column)}",
                                                            if is_active {
                                                                ActiveCellInput {
                                                                    value: input_value,
                                                                    can_edit,
                                                                    editing: is_editing,
                                                                    title: if can_edit { value_for_title } else { format!("{value_for_title} — append-only QC evidence") },
                                                                    draft,
                                                                    on_click: {
                                                                        // Entering edit mode shows the cell's own text, so
                                                                        // the draft signal starts from it.
                                                                        let mut draft_for_click = draft;
                                                                        move |_| {
                                                                            if can_edit && !is_editing
                                                                                && let Some(current) = active_for_cell.write().as_mut()
                                                                                    && current.row == row_for_click && current.key == key_for_click {
                                                                                        current.editing = true;
                                                                                        draft_for_click.set(current.draft.clone());
                                                                                    }
                                                                        }
                                                                    },
                                                                    on_input: move |typed: String| {
                                                                        if !can_edit {
                                                                            return;
                                                                        }
                                                                        if active_for_cell().as_ref().is_some_and(|current| {
                                                                            current.row == row_for_input && current.key == key_for_input
                                                                        }) {
                                                                            draft.set(typed);
                                                                            if let Some(current) = active_for_cell.write().as_mut() {
                                                                                current.editing = true;
                                                                            }
                                                                        }
                                                                    },
                                                                    on_blur: {
                                                                        let client = client.clone();
                                                                        let local = local.clone();
                                                                        let code = code.clone();
                                                                        move |_| {
                                                                            fold_draft(active, draft);
                                                                            let Some(cell) = active() else { return };
                                                                            if !cell.dirty() {
                                                                                return;
                                                                            }
                                                                            let all = rows();
                                                                            let Some(row) = all
                                                                                .iter()
                                                                                .find(|row| row_key(row) == cell.row)
                                                                                .cloned()
                                                                            else {
                                                                                return;
                                                                            };
                                                                            if let Some(current) = active.write().as_mut()
                                                                                && current.row == cell.row && current.key == cell.key {
                                                                                    current.editing = false;
                                                                                }
                                                                            if let Some(patch) = cell_patch(&row, &cell.key, &cell.draft) {
                                                                                queue_patches(
                                                                                    GridWrite::new(
                                                                                        client.clone(),
                                                                                        local.clone(),
                                                                                        code.clone(),
                                                                                        on_error,
                                                                                        on_notice,
                                                                                        reload,
                                                                                    ),
                                                                                    vec![patch],
                                                                                    "Saved.".to_string(),
                                                                                );
                                                                            }
                                                                        }
                                                                    },
                                                                }
                                                            } else {
                                                                div {
                                                                    class: if can_edit { "dc-cell editable" } else { "dc-cell ro" },
                                                                    role: "gridcell",
                                                                    tabindex: "-1",
                                                                    title: if can_edit { value_for_title } else { format!("{value_for_title} — append-only QC evidence") },
                                                                    onclick: {
                                                                        let value = value_for_click;
                                                                        let mut anchor_for_click = anchor;
                                                                        let row_for_anchor = row_id.clone();
                                                                        let key_for_anchor = key.clone();
                                                                        move |event| {
                                                                            // Shift+click extends the range; a plain click starts a new one.
                                                                            if !event.modifiers().shift() || anchor_for_click().is_none() {
                                                                                anchor_for_click.set(Some(CellRef {
                                                                                    row: row_for_anchor.clone(),
                                                                                    key: key_for_anchor.clone(),
                                                                                }));
                                                                            }
                                                                            active_for_cell.set(Some(ActiveCell {
                                                                                row: row_id.clone(),
                                                                                key: key.clone(),
                                                                                draft: value.clone(),
                                                                                original: value.clone(),
                                                                                editing: false,
                                                                            }));
                                                                        }
                                                                    },
                                                                    "{value}"
                                                                }
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            }
            }

            // See the same bar in data_control.rs: it is the small size, and it
            // is not drawn at all when there is only one page.
            if page_count > 1 {
                div { class: "dc-pager",
                    button {
                        class: "btn sm",
                        disabled: current_page <= 1,
                        onclick: move |_| {
                            active.set(None);
                            page -= 1;
                        },
                        "Previous"
                    }
                    span { class: "muted num", "Page {current_page} of {page_count} · {total()} joints" }
                    button {
                        class: "btn sm",
                        disabled: current_page >= page_count,
                        onclick: move |_| {
                            active.set(None);
                            page += 1;
                        },
                        "Next"
                    }
                }
            }
        }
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
                assert!(is_frozen(kind, key), "{key} must stay frozen");
            }
            assert!(!is_frozen(kind, "weldType"));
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
            assert!(!editable(kind, "fitUpRequestNo"));
            assert!(!editable(kind, "visualRequestNo"));
            assert!(!editable(kind, "ndtRemark"));
            assert!(!editable(kind, "status"));
        }
    }

    #[test]
    fn excel_blocks_keep_crlf_quotes_and_drop_the_trailing_newline() {
        let parsed = parse_tsv("a\t\"b\r\nc\"\td\r\n");
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0], vec!["a", "b\r\nc", "d"]);
    }
}
