//! QC Data Control — the 104-column master grid.
//!
//! <para>This screen is catalogue-driven: `DATA_CONTROL_COLUMNS` decides the
//! headers, group bands and widths, so the grid and the XLSX writer cannot
//! drift. It is an Excel-style entry sheet, not a register of buttons: one cell
//! is selected at a time, typing replaces its value, Enter/Tab move through the
//! editable cells and Ctrl+V pastes a whole block copied from Excel.</para>
//!
//! <para>Cells that the server refuses (results, defects, derived columns) are
//! drawn read-only. Everything else edits through the outbox with a PATCH —
//! never a direct call — so a dropped network leaves the change queued on this
//! computer.</para>

use std::collections::BTreeSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use chrono::Utc;
use dioxus::prelude::*;
use wms_api::WmsApi;
use wms_contract::PagedResult;
use wms_contract::columns::{ColumnSpec, DATA_CONTROL_COLUMNS};
#[cfg(test)]
use wms_contract::data_control::DataControlPatch;
use wms_contract::data_control::DataControlRowDto;
use wms_storage::SqliteStore;
use wms_sync::{CachedResponse, SyncStore, cache_keys};

use crate::ui::{EmptyState, Forbidden, PageHead, SkeletonRows};

/// Rows per page unless the person asks for everything (0 = no limit).
const DEFAULT_PAGE_SIZE: i32 = 100;
/// The sheet's row height is fixed by CSS (`.data-control-table td`), so the
/// visible window is arithmetic and every row costs the same.
const ROW_HEIGHT: f64 = 28.0;
/// Rows kept above and below the viewport so a fast scroll never shows a gap.
const ROW_OVERSCAN: usize = 8;

#[derive(Debug, Clone, PartialEq)]
enum Failure {
    Forbidden,
    Server(String),
}

use crate::grid;
use crate::grid::{
    ActiveCell, ActiveCellInput, CellRef, GridWrite, active_at, cell_class, cell_patch,
    commit_and_move, copy_selection, fold_draft, move_selection, queue_patches, row_key,
    selection_bounds,
};

fn editable(key: &str) -> bool {
    matches!(
        key,
        "isSubcontractor"
            | "facility"
            | "weldType"
            | "weldCategory"
            | "revNo"
            | "sheet"
            | "location"
            | "drawingLocation"
            | "weldPosition"
            | "wpsNo"
            | "lamRate"
            | "utPercent"
            | "pautPercent"
            | "rtPercent"
            | "mtPercent"
            | "ptPercent"
            | "pwhtPercent"
            | "size"
            | "length"
            | "lengthNdt"
            | "thick"
            | "lamThicknessMm"
            | "consumableLotNo"
            | "pieceNo1"
            | "pieceDescription1"
            | "pieceNo2"
            | "pieceDescription2"
            | "traceabilityReportNo"
            | "summaryReportNo"
            | "summaryReportDate"
            | "summaryRemark"
            | "irnReportNo"
            | "irnReportDate"
            | "hardnessReportNo"
            | "laminationReportNo"
            | "laminationReportDate"
            | "deck"
            | "subDeck"
    )
}

fn is_frozen(key: &str) -> bool {
    matches!(
        key,
        "isSubcontractor" | "facility" | "drawingNo" | "jointNo"
    )
}

fn width_style(column: ColumnSpec) -> String {
    grid::width_style(column, is_frozen(column.key))
}

fn visible_columns(hidden: &BTreeSet<String>) -> Vec<ColumnSpec> {
    grid::visible_columns(&DATA_CONTROL_COLUMNS, hidden)
}

#[cfg(test)]
fn fill_plan(
    rows: &[DataControlRowDto],
    columns: &[ColumnSpec],
    bounds: (usize, usize, usize, usize),
) -> Vec<DataControlPatch> {
    grid::fill_plan(&editable, rows, columns, bounds)
}

fn tab_target(
    rows: &[DataControlRowDto],
    columns: &[ColumnSpec],
    cell: &ActiveCell,
    forward: bool,
) -> Option<ActiveCell> {
    grid::tab_target(&editable, rows, columns, cell, forward)
}

#[cfg(test)]
fn plan_paste(
    rows: &[DataControlRowDto],
    columns: &[ColumnSpec],
    anchor_row: usize,
    anchor_column: usize,
    block: &[Vec<String>],
) -> crate::grid::PastePlan {
    grid::plan_paste(&editable, rows, columns, anchor_row, anchor_column, block)
}

fn paste_from_clipboard(
    write: GridWrite,
    rows: Signal<Vec<DataControlRowDto>>,
    hidden: Signal<BTreeSet<String>>,
    active: Signal<Option<ActiveCell>>,
) {
    let columns = visible_columns(&hidden());
    grid::paste_from_clipboard(&editable, false, columns, write, rows, active);
}

fn fill_down(
    write: GridWrite,
    rows: &[DataControlRowDto],
    columns: &[ColumnSpec],
    anchor: &CellRef,
    cell: &ActiveCell,
) {
    grid::fill_down(&editable, write, rows, columns, anchor, cell);
}

#[component]
pub fn DataControl(
    project_code: String,
    api: ReadSignal<Arc<WmsApi>>,
    store: ReadSignal<Arc<SqliteStore>>,
    on_error: EventHandler<String>,
    on_notice: EventHandler<String>,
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
    // Only the rows the viewport can show are rendered (grid::row_window): 232
    // rows of 104 columns is ~50k cells and half a second per page change, and
    // two dozen rows fit on screen. These two signals decide the window.
    let mut scroll_top = use_signal(|| 0f64);
    let mut viewport_h = use_signal(|| 1000f64);

    let loader_code = project_code.clone();
    use_effect(move || {
        let _tick = reload();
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
                "/api/v1/projects/{}/data-control",
                urlencoding::encode(&code)
            );
            let key = cache_keys::key_for(
                &path,
                Some(&format!(
                    "page={current_page}&pageSize={current_page_size}{query}"
                )),
            );
            let result = client
                .data_control(&code, current_page, current_page_size, &query)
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
    let columns = visible_columns(&user_hidden);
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
    let rows_len = rows_now.len();
    let frozen_count = columns
        .iter()
        .filter(|column| is_frozen(column.key))
        .count();
    let scrolling_count = columns.len() - frozen_count;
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
    let trailing = ((rows_len.saturating_sub(window_end)) as f64 * ROW_HEIGHT) as i64;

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
                            &visible_columns(&hidden()),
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
                            GridWrite::new(
                                client.clone(),
                                local.clone(),
                                code.clone(),
                                on_error,
                                on_notice,
                                reload,
                            ),
                            &rows(),
                            &visible_columns(&hidden()),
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
            let columns = visible_columns(&hidden());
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
                    let next = tab_target(&all, &columns, &cell, !event.modifiers().shift());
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
                Key::F2 if !editing && editable(&cell.key) => {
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
                Key::Backspace if !editing && editable(&cell.key) => {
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
                Key::Delete if !editing && editable(&cell.key) => {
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
                        && editable(&cell.key)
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
            title: "Data Control".to_string(),
            sub: Some(format!(
                "{} joints · {} columns · Excel-style entry",
                total(),
                columns.len()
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
                // The one action on this screen that changes data: Refresh and
                // Columns are tools around the grid.
                class: "btn primary",
                onclick: {
                    let client = client.clone();
                    let local = local.clone();
                    let code = code.clone();
                    move |_| {
                        paste_from_clipboard(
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
                    for column in DATA_CONTROL_COLUMNS.iter() {
                        {
                            let fixed = is_frozen(column.key);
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
                        div { class: "dc-left",
                            table { class: "tbl data-control-table dc-left-table",
                                thead {
                                    tr {
                                        for column in columns.iter().filter(|column| is_frozen(column.key)) {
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
                                    // The rows outside the window are one empty cell
                                    // on each side: their height is exactly what those
                                    // rows would take, so the scrollbar does not move.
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
                                                    for (column_index, column) in columns.iter().enumerate().filter(|(_, column)| is_frozen(column.key)) {
                                                        {
                                                            let key = column.key.to_string();
                                                            let value = row.values.get(column.key).cloned().unwrap_or_default();
                                                            let can_edit = editable(column.key);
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
                                        for column in columns.iter().filter(|column| !is_frozen(column.key)) {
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
                                            for (column_index, column) in columns.iter().enumerate().filter(|(_, column)| !is_frozen(column.key)) {
                                                {
                                                    let key = column.key.to_string();
                                                    let value = row.values.get(column.key).cloned().unwrap_or_default();
                                                    let can_edit = editable(column.key);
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

            // One page has nothing to page through, and the count is already in
            // the line under the title: the bar only appears when it can do
            // something. Its buttons are the small size, like every other control
            // that sits beside the grid rows.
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
    use std::collections::BTreeMap;
    use wms_sync::{OutboxEntry, OutboxStatus};

    use crate::grid::{
        PendingDataControlWrite, QueueOutcome, parse_tsv, queue_outcome, selection_tsv,
    };

    fn row(drawing: &str, joint: &str, version: i32, values: &[(&str, &str)]) -> DataControlRowDto {
        DataControlRowDto {
            weld_map_id: 1,
            drawing_no: drawing.into(),
            joint_no: joint.into(),
            version,
            values: values
                .iter()
                .map(|(key, value)| (key.to_string(), value.to_string()))
                .collect(),
        }
    }

    fn column(key: &'static str, header: &'static str) -> ColumnSpec {
        ColumnSpec {
            key,
            header,
            group: "Test",
            width: 12.0,
        }
    }

    fn entry(resource_key: &str, status: OutboxStatus, retry: bool) -> OutboxEntry {
        OutboxEntry {
            id: resource_key.into(),
            origin: None,
            resource_key: resource_key.into(),
            method: "PATCH".into(),
            path: "/api/v1/projects/P/data-control/rows".into(),
            project_code: Some("P".into()),
            headers: Default::default(),
            body: Vec::new(),
            status,
            attempts: 0,
            next_retry_at: retry.then(Utc::now),
            last_error: Some("refused".into()),
            conflict_json: None,
            created_at: Utc::now(),
        }
    }

    #[test]
    fn only_source_metadata_is_editable() {
        assert!(editable("weldPosition"));
        assert!(editable("summaryReportNo"));
        assert!(!editable("fitUpRequestNo"));
        assert!(!editable("visualRequestDate"));
        assert!(!editable("ndtRequestNo"));
        assert!(!editable("utResult"));
        assert!(!editable("status"));
        assert!(!editable("defectType"));
    }

    #[test]
    fn excel_blocks_keep_crlf_quotes_and_drop_the_trailing_newline() {
        assert_eq!(
            parse_tsv("A\tB\r\nC\tD\r\n"),
            vec![
                vec!["A".to_string(), "B".to_string()],
                vec!["C".to_string(), "D".to_string()]
            ]
        );
        assert_eq!(
            parse_tsv("\"a\tb\"\t\"say \"\"hi\"\"\"\n"),
            vec![vec!["a\tb".to_string(), "say \"hi\"".to_string()]]
        );
        assert!(parse_tsv("\r\n").is_empty());
    }

    #[test]
    fn a_paste_plan_skips_read_only_cells_and_groups_rows() {
        let rows = vec![
            row(
                "D-1",
                "J-1",
                3,
                &[("wpsNo", "WPS-OLD"), ("weldPosition", "3G")],
            ),
            row(
                "D-1",
                "J-2",
                7,
                &[("wpsNo", "WPS-OLD"), ("weldPosition", "3G")],
            ),
        ];
        let columns = vec![
            column("wpsNo", "WPS"),
            column("utResult", "UT Result"),
            column("weldPosition", "Position"),
        ];
        let block = vec![
            vec!["WPS-9".to_string(), "ACC".to_string(), "5G".to_string()],
            vec!["WPS-10".to_string(), "REJ".to_string(), "6G".to_string()],
            vec!["WPS-11".to_string(), "ACC".to_string(), "6G".to_string()],
        ];
        let plan = plan_paste(&rows, &columns, 0, 0, &block);
        assert_eq!(plan.cells, 4);
        // The third block row is outside the two-row page, so its three cells
        // are clipped before their read-only middle column can be counted.
        assert_eq!(plan.read_only, 2);
        assert_eq!(plan.clipped, 3);
        assert_eq!(plan.patches.len(), 2);
        assert_eq!(plan.patches[0].version, 3);
        assert_eq!(plan.patches[0].values["wpsNo"].as_deref(), Some("WPS-9"));
        assert_eq!(
            plan.patches[0].values["weldPosition"].as_deref(),
            Some("5G")
        );
        assert!(!plan.patches[0].values.contains_key("utResult"));
        assert_eq!(plan.patches[1].version, 7);
    }

    #[test]
    fn a_copied_range_quotes_tabs_and_newlines() {
        let rows = vec![
            row(
                "D-1",
                "J-1",
                1,
                &[("wpsNo", "a\tb"), ("weldPosition", "3G")],
            ),
            row(
                "D-1",
                "J-2",
                2,
                &[("wpsNo", "say \"hi\""), ("weldPosition", "5G")],
            ),
        ];
        let columns = vec![column("wpsNo", "WPS"), column("weldPosition", "Position")];
        assert_eq!(
            selection_tsv(&rows, &columns, (0, 1, 0, 1)),
            "\"a\tb\"\t3G\n\"say \"\"hi\"\"\"\t5G\n"
        );
    }

    #[test]
    fn fill_down_copies_the_top_row_and_skips_read_only_cells() {
        let rows = vec![
            row(
                "D-1",
                "J-1",
                1,
                &[
                    ("wpsNo", "WPS-1"),
                    ("utResult", "ACC"),
                    ("weldPosition", "3G"),
                ],
            ),
            row(
                "D-1",
                "J-2",
                2,
                &[("wpsNo", ""), ("utResult", ""), ("weldPosition", "")],
            ),
            row(
                "D-1",
                "J-3",
                3,
                &[("wpsNo", ""), ("utResult", ""), ("weldPosition", "")],
            ),
        ];
        let columns = vec![
            column("wpsNo", "WPS"),
            column("utResult", "UT Result"),
            column("weldPosition", "Position"),
        ];
        let patches = fill_plan(&rows, &columns, (0, 2, 0, 2));
        assert_eq!(patches.len(), 2);
        assert_eq!(patches[0].version, 2);
        assert_eq!(patches[0].values["wpsNo"].as_deref(), Some("WPS-1"));
        assert_eq!(patches[0].values["weldPosition"].as_deref(), Some("3G"));
        assert!(!patches[0].values.contains_key("utResult"));
        assert_eq!(patches[1].version, 3);
        // One selected cell has no range: the cell above is the source.
        let single = fill_plan(&rows, &columns, (1, 1, 0, 0));
        assert_eq!(single.len(), 1);
        assert_eq!(single[0].values["wpsNo"].as_deref(), Some("WPS-1"));
    }

    #[test]
    fn queue_outcome_never_calls_a_refusal_saved() {
        let mut keys = BTreeSet::new();
        keys.insert("row".to_string());
        assert_eq!(queue_outcome(&[], &keys), QueueOutcome::Sent);
        assert_eq!(
            queue_outcome(&[entry("row", OutboxStatus::Pending, false)], &keys),
            QueueOutcome::Waiting
        );
        assert_eq!(
            queue_outcome(&[entry("row", OutboxStatus::Failed, true)], &keys),
            QueueOutcome::Waiting
        );
        assert_eq!(
            queue_outcome(&[entry("row", OutboxStatus::Failed, false)], &keys),
            QueueOutcome::Refused("refused".into())
        );
        assert!(matches!(
            queue_outcome(&[entry("row", OutboxStatus::Conflict, false)], &keys),
            QueueOutcome::Refused(_)
        ));
        // Another resource's failure is not this edit's answer.
        assert_eq!(
            queue_outcome(&[entry("other", OutboxStatus::Failed, false)], &keys),
            QueueOutcome::Sent
        );
    }

    #[test]
    fn a_cell_patch_is_a_patch_with_its_own_idempotency_key() {
        let patch = DataControlPatch {
            drawing_no: "D/1".into(),
            joint_no: "J-1".into(),
            version: 2,
            values: BTreeMap::from([("weldPosition".to_string(), Some("5G".to_string()))]),
        };
        let write = PendingDataControlWrite::new("P-1".into(), patch).expect("serialise");
        let entry = write.to_entry();
        assert_eq!(entry.method, "PATCH");
        assert!(entry.path.ends_with("/projects/P-1/data-control/rows"));
        assert!(entry.headers.contains_key("Idempotency-Key"));
        assert!(!write.idempotency_key.is_empty());
        assert!(entry.resource_key.starts_with("PATCH:"));
    }
}
