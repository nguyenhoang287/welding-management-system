//! Production: the pipeline per joint, and recording the next step.
//!
//! <para>This is the screen people sit on all day, so the register is the
//! register: dense rows, a search box first, and the current step readable while
//! scrolling. A joint's state is DERIVED by the domain rule (the first step not
//! passed) and never stored, so the client never decides what a joint's status is
//! — it only says what the server computed.</para>
//!
//! <para>The register is an Excel-style sheet (`production_sheet`): one joint per
//! line, one column per step, the same keyboard/selection rules as Data Control.
//! Writing a step still goes through the dialog (and the outbox, never straight
//! to the API): a pass typed while the network drops must reach the server later,
//! exactly once. The row on screen is updated optimistically with the SAME domain
//! rule the server uses, so the screen and the server cannot disagree about what
//! comes next.</para>
//!
//! <para>The dialog offers every step the joint has already REACHED, not just the
//! one it sits on: a weld that passed visual is found cracked at NDT, and the
//! repair loop records that failure on the step where it was found. A step ahead
//! of the pipeline stays unoffered — nothing that has not been reached can have a
//! verdict.</para>

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use dioxus::prelude::*;
use wms_api::{ApiFailure, WmsApi};
use wms_contract::{
    JointProductionDto, JointStage, JointStageStatus, PagedResult, RecordStageRequest,
    registers::WeldMapImportReport,
};
use wms_storage::SqliteStore;
use wms_sync::{OutboxStatus, SyncStore};

use crate::grid::{
    self, ActiveCell, ActiveCellInput, CellRef, ROW_HEIGHT, ROW_OVERSCAN, SheetRow, active_at,
    copy_selection, move_selection, tab_target,
};
use crate::pending::{PendingStageWrite, apply_optimistically};
use crate::production_sheet::{self, ProductionRow};
use crate::ui::{self, EmptyState, Forbidden, PageHead, SkeletonRows};
use crate::weld_map_filter::{
    ColumnFilter, ColumnFilters, DisplayColumn, FilterValue, active_filter_count, default_columns,
    distinct_values, effective_columns, filter_rows, parse_number_bound,
};

/// One request, one page. The server caps `pageSize` at 1000, so asking for the
/// cap is the largest register this screen can hold without paging — and the
/// screen says so, loudly, when the project is bigger than that.
const PAGE_SIZE: i32 = 1000;

/// Which slice of the register a filter chip asks for. "Needs action" is not a
/// status the server stores — it is "not finished, not failed", which is exactly
/// what somebody standing at the bench wants to see.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Filter {
    All,
    NeedsAction,
    Failed,
    Stalled,
}

impl Filter {
    fn label(self) -> &'static str {
        match self {
            Filter::All => "All",
            Filter::NeedsAction => "Needs action",
            Filter::Failed => "Failed",
            Filter::Stalled => "Stalled",
        }
    }

    fn matches(self, row: &JointProductionDto, today: chrono::NaiveDate) -> bool {
        match self {
            Filter::All => true,
            Filter::NeedsAction => !row.all_passed && !row.any_failed,
            Filter::Failed => row.any_failed,
            Filter::Stalled => production_sheet::is_stalled(row, today),
        }
    }
}

/// The GET address both the loader and the write share, so the cache key a read
/// is stored under and the prefix a write invalidates CANNOT drift apart.
fn production_path(project_code: &str) -> String {
    format!(
        "/api/v1/projects/{}/joint-production",
        urlencoding::encode(project_code)
    )
}

fn weld_map_path(project_code: &str) -> String {
    format!(
        "/api/v1/projects/{}/weld-map-rows",
        urlencoding::encode(project_code)
    )
}

/// The import address: the register's own path plus `:import`, exactly the shape
/// `wms_sync::cache_keys` recognises (`"weld-map-rows:import"` pushes the
/// weld-map and qac-batches prefixes).
///
/// <para>Test-only: the live request is built by `WmsApi::import_weld_map`, which
/// owns the route. This pins the SHAPE the cache invalidation depends on — the
/// collection is the fourth path segment, so a route that grew a segment (or lost
/// its verb) would invalidate nothing and leave the pre-import map on screen.</para>
#[cfg(test)]
fn weld_map_import_path(project_code: &str) -> String {
    format!("{}:import", weld_map_path(project_code))
}

/// What a failed load means for the screen, in the terms the render needs.
///
/// <para>A 403 is the server saying "you may not read this", and the screen has
/// to say THAT — falling through to an empty register would read as "the project
/// has no weld map", which is a different (and false) statement. A 5xx or any
/// other answer from the server is likewise not "no data". Only a transport
/// failure has no answer at all, and that is the one case where the cached page
/// (and the offline banner) is honest.</para>
#[derive(Debug, Clone, Copy, PartialEq)]
enum LoadFailure {
    /// The server refused this user: show the refusal panel, not an empty table.
    Forbidden,
    /// The server answered with an error, or the reply could not be read.
    Refused,
}

impl LoadFailure {
    fn classify(failure: &ApiFailure) -> Self {
        if failure.status() == Some(403) {
            Self::Forbidden
        } else {
            Self::Refused
        }
    }
}

/// The message shown after a successful weld-map import.
///
/// <para>Kept pure so the wording is testable, and so it says only what the server
/// actually answered: `WeldMapImportResult` is `{batchId, sourceName, rowCount,
/// sheetName, headerRow, warnings}` — there is no created/updated, because a weld
/// map arrives as one append-only batch rather than an upserted register.</para>
fn import_notice(report: &WeldMapImportReport) -> String {
    let mut message = if report.row_count == 0 {
        // The .NET screen says the same thing: an empty workbook is accepted by
        // the parser but imports nothing, and "Imported 0 rows" alone looks like
        // a silent failure.
        format!(
            "The workbook carried no rows: nothing was imported from '{}'.",
            report.source_name
        )
    } else {
        format!(
            "Imported {} row(s) from '{}' (sheet '{}') as batch #{}.",
            report.row_count, report.source_name, report.sheet_name, report.batch_id
        )
    };
    if !report.warnings.is_empty() {
        message.push(' ');
        message.push_str(&report.warnings.join(" "));
    }
    message
}

/// A refusal envelope carries every broken row's reason for an all-or-nothing
/// import; naming them in the banner is what lets the person fix the file instead
/// of guessing. Sorted by spreadsheet row so the message reads top-down.
fn import_failure_message(failure: &ApiFailure) -> String {
    let Some(error) = failure.error() else {
        return failure.to_string();
    };
    if error.row_errors.is_empty() {
        return error.message.clone();
    }
    let mut rows: Vec<(&String, &String)> = error.row_errors.iter().collect();
    rows.sort_by_key(|(row, _)| row.parse::<i32>().unwrap_or(i32::MAX));
    let detail = rows
        .iter()
        .map(|(row, reason)| format!("row {row}: {reason}"))
        .collect::<Vec<_>>()
        .join("; ");
    format!("{} {detail}", error.message)
}

/// Opens the native picker and, when a workbook is chosen, posts it.
///
/// <para>The dialog is opened BEFORE any async work: `rfd` runs its own message
/// loop on the calling thread, and leaving it inside the spawned task would block
/// a worker for as long as the dialog is up. Reading the file and uploading are in
/// the task, because both are slow and neither may freeze the window.</para>
///
/// <para>ONLINE-ONLY, deliberately: the bytes never enter the outbox. A queued
/// workbook would have to be re-uploaded after a restart from a file the user may
/// have moved, and a half-queued import is worse than an honest "connect to the
/// server to import". The server is all-or-nothing, so a refusal writes no row.</para>
fn import_weld_map(
    api: Arc<WmsApi>,
    store: Arc<SqliteStore>,
    project_code: String,
    on_notice: EventHandler<String>,
    on_error: EventHandler<String>,
    mut reload: Signal<u32>,
    mut importing: Signal<bool>,
) {
    let Some(picked) = rfd::FileDialog::new()
        .add_filter("Excel workbook", &["xlsx", "xlsm"])
        .set_title("Import a weld map workbook")
        .pick_file()
    else {
        // Cancelling is not a failure and deserves no message.
        return;
    };

    importing.set(true);
    spawn(async move {
        let bytes = match std::fs::read(&picked) {
            Ok(bytes) => bytes,
            Err(error) => {
                importing.set(false);
                on_error.call(format!("The workbook could not be read: {error}"));
                return;
            }
        };
        let file_name = picked
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "weld-map.xlsx".into());
        let outcome = api
            .import_weld_map(store.as_ref(), &project_code, &file_name, bytes)
            .await;
        importing.set(false);
        match outcome {
            Ok(report) => {
                // Success goes to the NOTICE channel: an import summary is not a
                // refusal, and a banner that cries wolf stops being read.
                on_notice.call(import_notice(&report));
                // The import dropped the cached reads itself (`import_file`'s twin),
                // so this re-read hits the server and shows the new batch.
                reload += 1;
            }
            // 422 `import_failed` names every broken row; a transport failure has
            // no answer and says so. Nothing was written either way, so no reload:
            // the register on screen is still the server's truth.
            Err(failure) => on_error.call(format!(
                "Weld map not imported: {}",
                import_failure_message(&failure)
            )),
        }
    });
}

/// Whether a queued stage record is still going to reach the server.
///
/// <para>`Pending`/`Sending` obviously are. A `Failed` entry that carries a retry
/// time is a transport blip the drain parked for later — the write is still
/// coming, so the register has to keep showing it. A `Failed` entry with no retry
/// time, and a `Conflict`, are the server's own answer: painting those onto the
/// pipeline would show a step the server does not have.</para>
fn will_reach_server(
    status: OutboxStatus,
    next_retry_at: Option<chrono::DateTime<chrono::Utc>>,
) -> bool {
    match status {
        OutboxStatus::Pending | OutboxStatus::Sending => true,
        OutboxStatus::Failed => next_retry_at.is_some(),
        OutboxStatus::Conflict => false,
    }
}

/// Replays this machine's un-sent stage writes onto a freshly loaded page.
///
/// <para>A page read from the cache was fetched BEFORE the queued writes, and a
/// page read from the server may also predate a write still waiting to be drained.
/// Without this the row snaps back to its old step, which reads as "the pass was
/// lost" and invites the person to type it again — and the queue would then carry
/// the same verdict twice.</para>
async fn merge_pending_stage_writes(
    store: &dyn SyncStore,
    project_code: &str,
    joints: &mut [JointProductionDto],
) {
    let Ok(entries) = store.pending().await else {
        return;
    };
    let record_path = format!("{}:record", production_path(project_code));
    // `pending()` is ordered by creation time, so replaying in order keeps two
    // passes on the same joint in the order they were typed.
    for entry in entries
        .iter()
        .filter(|entry| will_reach_server(entry.status, entry.next_retry_at))
        .filter(|entry| entry.path == record_path)
    {
        let Ok(request) = serde_json::from_slice::<RecordStageRequest>(&entry.body) else {
            continue;
        };
        apply_optimistically(joints, &request);
    }
}

#[component]
pub fn Production(
    project_code: String,
    api: ReadSignal<Arc<WmsApi>>,
    store: ReadSignal<Arc<SqliteStore>>,
    #[props(!default)] on_pending: EventHandler<usize>,
    #[props(!default)] on_blocked: EventHandler<usize>,
    #[props(!default)] on_error: EventHandler<String>,
    #[props(default)] on_notice: EventHandler<String>,
    /// The QC detail screen is reachable from the board but is no longer a
    /// nav item of its own.
    #[props(default)]
    on_open_evidence: EventHandler<()>,
    #[props(default)] on_open_ndt: EventHandler<()>,
    #[props(default)] on_pop_out: Option<EventHandler<()>>,
) -> Element {
    let mut rows = use_signal(Vec::<JointProductionDto>::new);
    // The server's own count for the project. It is what the page head states,
    // because `rows.len()` is only how many this machine loaded — and the two
    // differ the moment a project outgrows one page.
    let mut server_total = use_signal(|| 0i32);
    let mut loading = use_signal(|| true);
    let mut offline = use_signal(|| false);
    let mut search = use_signal(String::new);
    let mut filter = use_signal(|| Filter::All);
    let mut reload = use_signal(|| 0u32);
    let mut recording = use_signal(|| None::<JointProductionDto>);
    // A refusal or a server error is NOT an empty register. Without this the render
    // saw `total == 0` and drew "No joint on this project's weld map yet" — telling
    // the person their project is empty when the truth was 403 or 500.
    let mut load_failure = use_signal(|| None::<LoadFailure>);
    // Import is a write, so it needs a second of "in flight" state: without it a
    // 4 000-row workbook looks exactly like a click that did nothing.
    let importing = use_signal(|| false);
    // Which columns the person hid. The two identity columns are not in the list:
    // a step cell without its drawing and joint is just a word.
    let mut hidden = use_signal(BTreeSet::<String>::new);
    let mut picker_open = use_signal(|| false);
    // Excel-style selection: one active cell, plus the fixed corner of a
    // Shift+click range that Ctrl+C copies.
    let mut active = use_signal(|| None::<ActiveCell>);
    let mut anchor = use_signal(|| None::<CellRef>);
    // The active cell is the one input on the sheet. Nothing here is editable,
    // so this draft never changes; the component still needs one to exist.
    let draft = use_signal(String::new);
    // Only the rows the viewport can show are rendered (grid::row_window).
    let mut scroll_top = use_signal(|| 0f64);
    let mut viewport_h = use_signal(|| 1000f64);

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
            // The key is the GET address itself, so a write's invalidation prefix
            // (`/api/v1/projects/{code}/joint-production`, the same path the outbox
            // entry names) actually reaches this entry. A hand-made key like
            // `production:{code}` sat outside every prefix the drain computes and
            // was never dropped — the screen served pre-write rows forever.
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
                // A transport failure may show the last page read on this machine.
                // Any other answer is the server speaking, and covering it with
                // yesterday's rows would hide a withdrawn permission.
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
                    // The server answered: any earlier transport trouble is
                    // over, and a stale "no connection" banner would contradict
                    // the refusal being shown right now. The rows are cleared and
                    // the failure recorded, because an empty `rows` with no flag is
                    // drawn as "this project has no joints" — the one thing that
                    // is certainly not true when the server just said 403 or 500.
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
                // The queue holds writes this machine made that the server has not
                // confirmed. A cached page was read BEFORE those writes, so without
                // replaying them the row jumps back to its old state and invites the
                // person to type the same pass twice.
                merge_pending_stage_writes(local.as_ref(), &code, &mut items).await;
                server_total.set(page.total);
                rows.set(items);
            }
            loading.set(false);
        });
    });

    // A reload can drop the row the active cell points at. Keeping a key that is
    // no longer loaded would make every later arrow key silently do nothing.
    use_effect(move || {
        let present = active().as_ref().is_some_and(|cell| {
            rows()
                .iter()
                .any(|row| production_sheet::joint_key(row) == cell.row)
        });
        if active().is_some() && !present {
            active.set(None);
        }
    });
    // Same for the fixed corner of a Shift+click range: dropping the range is
    // kinder than silently copying a different rectangle.
    use_effect(move || {
        let present = anchor().as_ref().is_some_and(|corner| {
            rows()
                .iter()
                .any(|row| production_sheet::joint_key(row) == corner.row)
        });
        if anchor().is_some() && !present {
            anchor.set(None);
        }
    });

    // The visible sheet: filter chips and the search box first, then one line per
    // joint. A memo so a scroll that stays inside the same rows does not rebuild
    // it, and so the projection is done once per filter change.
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
    let row_window = use_memo(move || {
        crate::grid::row_window(
            scroll_top(),
            viewport_h(),
            sheet_rows.read().len(),
            ROW_HEIGHT,
            ROW_OVERSCAN,
        )
    });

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
    // Read once, outside the closures: a failed LOAD must never be rendered as an
    // empty project, whatever `total` happens to be.
    let failure = load_failure();

    let columns = grid::visible_columns(&production_sheet::COLUMNS, &hidden());
    let active_cell = active();
    let active_key = active_cell.as_ref().map(|cell| cell.key.as_str());
    let anchor_cell = anchor();
    let rows_now = sheet_rows();
    let selection = match (&anchor_cell, &active_cell) {
        (Some(corner), Some(focus)) => grid::selection_bounds(corner, focus, &rows_now, &columns),
        _ => None,
    };
    let (window_start, window_end) = {
        let (start, end) = row_window();
        // The cell being selected must exist even when the viewport has scrolled
        // away from it, or its input disappears mid-keystroke.
        match active_cell.as_ref().and_then(|cell| {
            rows_now
                .iter()
                .position(|row| grid::row_key(row) == cell.row)
        }) {
            Some(index) => (start.min(index), end.max(index + 1)),
            None => (start, end),
        }
    };
    let rows_len = rows_now.len();
    let showing = rows_len;
    let trailing = ((rows_len.saturating_sub(window_end)) as f64 * ROW_HEIGHT) as i64;
    let frozen_count = columns
        .iter()
        .filter(|column| production_sheet::is_frozen(column.key))
        .count();
    let scrolling_count = columns.len() - frozen_count;
    let cells = CellContext {
        active_cell: active_cell.clone(),
        selection,
        active,
        anchor,
        draft,
    };

    // One keyboard owner for the whole sheet, the same rules as the QC
    // workbooks: arrows move, Tab walks, Home/End jump within the row, Ctrl+C
    // copies the range and Enter opens the step dialog for the active row.
    let keyboard = {
        let mut active = active;
        move |event: KeyboardEvent| {
            let all = sheet_rows();
            let columns = grid::visible_columns(&production_sheet::COLUMNS, &hidden());
            // With nothing selected yet the first arrow picks the first cell,
            // like a freshly opened Excel sheet.
            let Some(cell) = active() else {
                if matches!(
                    event.key(),
                    Key::ArrowDown | Key::ArrowUp | Key::ArrowRight | Key::ArrowLeft | Key::Tab
                ) {
                    event.prevent_default();
                    if let Some(first) = active_at(&all, &columns, 0, 0, false) {
                        active.set(Some(first));
                    }
                }
                return;
            };
            if event.modifiers().ctrl() {
                match event.key() {
                    Key::Character(text) if text.eq_ignore_ascii_case("c") => {
                        event.prevent_default();
                        // A single cell has no range; use the cell itself as
                        // both corners so copy works without a Shift+click.
                        let corner = anchor().unwrap_or(CellRef {
                            row: cell.row.clone(),
                            key: cell.key.clone(),
                        });
                        copy_selection(&all, &columns, &corner, &cell, on_error, on_notice);
                    }
                    _ => {}
                }
                return;
            }
            if event.modifiers().alt() || event.modifiers().meta() {
                return;
            }
            match event.key() {
                Key::Escape => {
                    event.prevent_default();
                    active.set(None);
                    anchor.set(None);
                }
                Key::Enter => {
                    event.prevent_default();
                    if let Some(row) = all.iter().find(|row| grid::row_key(row) == cell.row) {
                        recording.set(Some(row.dto.clone()));
                    }
                }
                Key::Tab => {
                    event.prevent_default();
                    let next =
                        tab_target(&|_| true, &all, &columns, &cell, !event.modifiers().shift());
                    if let Some(next) = next {
                        active.set(Some(next));
                    }
                }
                Key::ArrowDown => {
                    event.prevent_default();
                    if let Some(next) = move_selection(&all, &columns, &cell, 1, 0) {
                        active.set(Some(next));
                    }
                }
                Key::ArrowUp => {
                    event.prevent_default();
                    if let Some(next) = move_selection(&all, &columns, &cell, -1, 0) {
                        active.set(Some(next));
                    }
                }
                Key::ArrowLeft => {
                    event.prevent_default();
                    if let Some(next) = move_selection(&all, &columns, &cell, 0, -1) {
                        active.set(Some(next));
                    }
                }
                Key::ArrowRight => {
                    event.prevent_default();
                    if let Some(next) = move_selection(&all, &columns, &cell, 0, 1) {
                        active.set(Some(next));
                    }
                }
                Key::Home => {
                    event.prevent_default();
                    if let Some(row) = all.iter().position(|row| grid::row_key(row) == cell.row)
                        && let Some(next) = active_at(&all, &columns, row, 0, false)
                    {
                        active.set(Some(next));
                    }
                }
                Key::End => {
                    event.prevent_default();
                    if let Some(row) = all.iter().position(|row| grid::row_key(row) == cell.row)
                        && let Some(next) =
                            active_at(&all, &columns, row, columns.len().saturating_sub(1), false)
                    {
                        active.set(Some(next));
                    }
                }
                _ => {}
            }
        }
    };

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
                    disabled: active().is_none(),
                    onclick: move |_| {
                        let Some(cell) = active() else { return };
                        if let Some(row) = sheet_rows().into_iter().find(|row| grid::row_key(row) == cell.row) {
                            recording.set(Some(row.dto.clone()));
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
                        for column in production_sheet::COLUMNS.iter() {
                            {
                                let fixed = production_sheet::is_frozen(column.key);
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
                div { class: "search-wrap",
                    ui::Icon { name: "search".to_string() }
                    input {
                        class: "inp",
                        placeholder: "Drawing, joint, WPS",
                        value: "{search}",
                        oninput: move |event| {
                            active.set(None);
                            anchor.set(None);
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
                            active.set(None);
                            anchor.set(None);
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
                // Saying the number out loud rather than silently counting 1000: a
                // register that hides its own tail makes "no such joint" a lie.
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
                // The server answered and said no. An empty table here would claim
                // the project has no joints — a statement the server never made.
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
                        // The rows below the window are this padding: the container
                        // is the scroll content, so the scrollbar keeps the height of
                        // the full sheet while the tables only hold the window.
                        div { class: "dc-grid-inner", style: "padding-bottom:{trailing}px",
                            // Frozen pane. Sticky is on this DIV, not on table cells:
                            // a wide table with separate borders cannot keep header
                            // cells and body cells pinned in step.
                            div { class: "dc-left",
                                table { class: "tbl data-control-table dc-left-table",
                                    thead {
                                        tr {
                                            for column in columns.iter().filter(|column| production_sheet::is_frozen(column.key)) {
                                                {
                                                    let mut head_class = grid::cell_class(*column).to_string();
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
                                                let row_id = grid::row_key(row);
                                                let row_active = active_cell
                                                    .as_ref()
                                                    .is_some_and(|cell| cell.row == row_id);
                                                let dto = row.dto.clone();
                                                rsx! {
                                                    tr {
                                                        key: "{row_id}",
                                                        class: if row_active { "dc-active-row" } else { "" },
                                                        ondoubleclick: move |_| recording.set(Some(dto.clone())),
                                                        for (column_index, column) in columns.iter().enumerate().filter(|(_, column)| production_sheet::is_frozen(column.key)) {
                                                            { cells.cell(row, *column, row_index, column_index) }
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
                                            for column in columns.iter().filter(|column| !production_sheet::is_frozen(column.key)) {
                                                {
                                                    let mut head_class = grid::cell_class(*column).to_string();
                                                    if active_key == Some(column.key) {
                                                        head_class.push_str(" dc-active-col");
                                                    }
                                                    rsx! {
                                                        th {
                                                            key: "{column.key}",
                                                            scope: "col",
                                                            class: "{head_class}",
                                                            style: grid::width_style(*column, false),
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
                                                let row_id = grid::row_key(row);
                                                let row_active = active_cell
                                                    .as_ref()
                                                    .is_some_and(|cell| cell.row == row_id);
                                                let dto = row.dto.clone();
                                                rsx! {
                                                    tr {
                                                        key: "{row_id}",
                                                        class: if row_active { "dc-active-row" } else { "" },
                                                        ondoubleclick: move |_| recording.set(Some(dto.clone())),
                                                        for (column_index, column) in columns.iter().enumerate().filter(|(_, column)| !production_sheet::is_frozen(column.key)) {
                                                            { cells.cell(row, *column, row_index, column_index) }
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

        if let Some(row) = recording() {
            RecordDialog {
                row: row.clone(),
                project_code: code.clone(),
                api: ClientHandle(api.read().clone()),
                store: StoreHandle(store.read().clone()),
                on_close: move |_| recording.set(None),
                on_optimistic: move |request: RecordStageRequest| {
                    // In-place so every other row keeps its identity for Dioxus;
                    // `apply_optimistically` is the same function the .NET client's
                    // twin uses, and it recomputes the state with the domain rule.
                    let mut current = rows.write();
                    apply_optimistically(&mut current, &request);
                },
                on_done: move |settled: bool| {
                    recording.set(None);
                    // Re-reading is only safe once the write has left the queue.
                    // While it still waits (offline, queued), a reload would draw
                    // the page from BEFORE it out of the cache and the row would
                    // snap back to its old step — which reads as "the pass was
                    // lost" and invites the same one to be typed again. The dialog
                    // has already reported the queue counts, and the optimistic row
                    // already carries the step.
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

/// What every cell needs from the sheet around it. Passed as one value so the
/// cell markup is written once and used by both the frozen and the scrolling
/// pane.
struct CellContext {
    active_cell: Option<ActiveCell>,
    selection: Option<(usize, usize, usize, usize)>,
    active: Signal<Option<ActiveCell>>,
    anchor: Signal<Option<CellRef>>,
    draft: Signal<String>,
}

impl CellContext {
    /// One read-only cell. The selected cell is rendered as the sheet's single
    /// input (readonly) exactly like the QC workbooks, so the keyboard keeps
    /// focus on the cell it is moving.
    fn cell(
        &self,
        row: &ProductionRow,
        column: wms_contract::columns::ColumnSpec,
        row_index: usize,
        column_index: usize,
    ) -> Element {
        let row_id = grid::row_key(row);
        let key = column.key.to_string();
        let value = row.text(column.key);
        let is_active = self
            .active_cell
            .as_ref()
            .is_some_and(|cell| cell.row == row_id && cell.key == key);
        let in_range =
            self.selection
                .is_some_and(|(first_row, last_row, first_column, last_column)| {
                    row_index >= first_row
                        && row_index <= last_row
                        && column_index >= first_column
                        && column_index <= last_column
                });
        let mut inner_class = "dc-cell".to_string();
        if let Some(tone) = row.tone(column.key) {
            inner_class.push_str(&format!(" tone-{tone}"));
        }
        let mut cell_class = grid::cell_class(column).to_string();
        if in_range {
            cell_class.push_str(" dc-selected");
        }
        let mut active = self.active;
        let mut anchor = self.anchor;
        let click_value = value.clone();
        let click_row = row_id.clone();
        let click_key = key.clone();
        rsx! {
            td {
                key: "{key}",
                class: "{cell_class}",
                style: grid::width_style(column, false),
                if is_active {
                    ActiveCellInput {
                        value: value.clone(),
                        can_edit: false,
                        editing: false,
                        title: value.clone(),
                        draft: self.draft,
                        on_input: move |_| {},
                        on_click: move |_| {},
                        on_blur: move |_| {},
                    }
                } else {
                    div {
                        class: "{inner_class}",
                        role: "gridcell",
                        tabindex: "-1",
                        title: "{value}",
                        onclick: move |event: MouseEvent| {
                            // Shift+click extends the range; a plain click starts a new one.
                            if !event.modifiers().shift() || anchor().is_none() {
                                anchor.set(Some(CellRef {
                                    row: click_row.clone(),
                                    key: click_key.clone(),
                                }));
                            }
                            active.set(Some(ActiveCell {
                                row: click_row.clone(),
                                key: click_key.clone(),
                                draft: click_value.clone(),
                                original: click_value.clone(),
                                editing: false,
                            }));
                        },
                        "{value}"
                    }
                }
            }
        }
    }
}

/// Recording one step.
///
/// <para>The dialog offers every step the joint has already REACHED, defaulting to
/// the one it sits on. Offering only the current step made two real situations
/// impossible to record: a failure found on an already-passed step (the repair loop
/// walking back from NDT to visual) and a failure on a joint whose six steps all
/// passed — both of which the domain rule explicitly allows. A step ahead of the
/// pipeline stays unoffered: nothing not yet reached can have a verdict.</para>
///
/// <para>Result and date are the only fields; the notes and welder are optional and
/// absent by default, because a form that guesses them teaches the reader wrong
/// data.</para>
/// Dioxus compares a component's props on every parent render, and `Arc<T>` has no
/// `PartialEq`. A handle is the same handle or it is not: identity is the only
/// meaningful comparison, and a mutation never swaps the client mid-dialog.
#[derive(Clone)]
struct ClientHandle(Arc<WmsApi>);

impl PartialEq for ClientHandle {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

#[derive(Clone)]
struct StoreHandle(Arc<SqliteStore>);

impl PartialEq for StoreHandle {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// Which steps the dialog offers: every step the joint has reached.
///
/// <para>The same rule as the .NET client's `Recordable`: a step at or before the
/// current one is offered, because a failure found on a passed step is how the
/// pipeline walks back for rework. A step ahead of the pipeline is not, because
/// nothing not yet reached can have a verdict.</para>
fn recordable_stages(flow: &wms_core::JointFlow) -> Vec<JointStage> {
    match flow.current_stage {
        // The hand-over has one step on offer: the one whose turn it is.
        Some(current) => vec![current],
        // Every step passed. A FAILED verdict on a judged step is how a defect
        // found after completion re-opens the record; the derivation then sends
        // the joint back one step.
        None => JointStage::ALL
            .into_iter()
            .filter(|stage| wms_core::judged(*stage))
            .collect(),
    }
}

#[component]
fn RecordDialog(
    row: JointProductionDto,
    project_code: String,
    api: ClientHandle,
    store: StoreHandle,
    /// Applies the queued write to the row on screen with the SAME domain rule the
    /// server will use, so the pipeline under the dialog already shows the step
    /// moving instead of waiting for the reload.
    #[props(!default)]
    on_optimistic: EventHandler<RecordStageRequest>,
    #[props(!default)] on_close: EventHandler<()>,
    /// Whether the write has LEFT this machine's queue — sent, or refused and
    /// parked. Only then may the screen re-read. A write still waiting must keep
    /// its optimistic row, because a re-read would return the page from before it
    /// (the cache, offline) and the row would snap back.
    #[props(!default)]
    on_done: EventHandler<bool>,
    #[props(!default)] on_pending: EventHandler<usize>,
    #[props(!default)] on_blocked: EventHandler<usize>,
    #[props(!default)] on_error: EventHandler<String>,
) -> Element {
    let flow = wms_core::derive_flow_states(&row.stages);
    let current_stage = flow.current_stage;
    // The current step unless the joint is finished — then the last one, because
    // that is where a re-opening failure is usually found.
    let default_stage = current_stage
        .or_else(|| JointStage::ALL.last().copied())
        .unwrap_or(JointStage::Cutting);
    let offered = recordable_stages(&flow);
    let options: Vec<(String, String)> = offered
        .iter()
        .map(|candidate| {
            let label = if Some(*candidate) == current_stage {
                format!("{} (the joint is here)", crate::stage_label(*candidate))
            } else {
                crate::stage_label(*candidate).to_string()
            };
            (format!("{candidate:?}"), label)
        })
        .collect();

    let mut stage = use_signal(|| default_stage);
    // A finished joint cannot pass anything again, so its only useful verdict is a
    // failure that re-opens the pipeline somewhere.
    let mut status = use_signal(|| {
        if current_stage.is_none() {
            JointStageStatus::Failed
        } else if current_stage
            .is_some_and(|stage| wms_core::owner(stage) == wms_core::StageOwner::Construction)
        {
            // Construction's half: declaring the work done and handing it over.
            JointStageStatus::Submitted
        } else {
            JointStageStatus::Passed
        }
    });
    // Today, in the local sense a person means by "today". The server stores UTC
    // instants; a work date is a DateOnly and belongs to the calendar on the wall.
    let mut work_date = use_signal(crate::today::local_today_text);
    let mut notes = use_signal(String::new);
    let mut busy = use_signal(|| false);
    // A rule refusal stated beside the save button, not in the page banner: the
    // person is looking at this form, not at the top of the screen.
    let mut problem = use_signal(|| None::<String>);

    let drawing = row.weld_map_drawing_no.clone();
    let joint = row.joint_no.clone();

    rsx! {
        div { class: "scrim", onclick: move |_| on_close.call(()),
            div {
                class: "dialog",
                role: "dialog",
                "aria-modal": "true",
                "aria-label": "Record a production step",
                tabindex: "-1",
                autofocus: true,
                onkeydown: move |event| {
                    if event.key() == Key::Escape {
                        event.stop_propagation();
                        on_close.call(());
                    }
                },
                onclick: move |event| event.stop_propagation(),

                header {
                    div {
                        h2 { "Record a step" }
                        p { class: "page-sub", "{drawing} · {joint}" }
                    }
                }

                div { class: "dialog-body",
                    div { class: "field",
                        label { "Step" }
                        crate::ui::Select {
                            value: format!("{:?}", stage()),
                            options,
                            // An earlier step can only carry a FAILED verdict, so
                            // the choice sets the result instead of leaving two
                            // fields disagreeing in a way the server refuses.
                            // Coming back to the current step restores Passed, the
                            // verdict that actually moves the pipeline on.
                            on_change: move |next: String| {
                                let Some(next) = JointStage::parse(&next) else {
                                    return;
                                };
                                stage.set(next);
                                problem.set(None);
                                status.set(if current_stage == Some(next)
                                    && wms_core::owner(next)
                                        == wms_core::StageOwner::Construction
                                {
                                    JointStageStatus::Submitted
                                } else if current_stage.is_none() {
                                    JointStageStatus::Failed
                                } else {
                                    JointStageStatus::Passed
                                });
                            },
                        }
                        if current_stage.is_none() {
                            p { class: "page-sub",
                                "Every step has passed. A failed verdict re-opens the pipeline at the step where the problem was found."
                            }
                        } else if Some(stage()) != current_stage {
                            p { class: "page-sub",
                                "This step has already passed. A failed verdict re-opens the pipeline here."
                            }
                        }
                    }

                    div { class: "field",
                        span { class: "field-label", "Result" }
                        // Construction's half is one declaration; QC's half is
                        // the two-verdict choice. Showing both to both parties is
                        // exactly what the old single-voice ledger looked like.
                        if wms_core::owner(stage()) == wms_core::StageOwner::Construction
                            && current_stage == Some(stage())
                        {
                            div { class: "seg",
                                button {
                                    class: "seg-item",
                                    r#type: "button",
                                    "aria-pressed": "true",
                                    onclick: move |_| status.set(JointStageStatus::Submitted),
                                    "Submit for QC"
                                }
                            }
                        } else {
                            div { class: "seg",
                                button {
                                    class: "seg-item",
                                    r#type: "button",
                                    disabled: current_stage != Some(stage()),
                                    "aria-pressed": if status() == JointStageStatus::Passed { "true" } else { "false" },
                                    onclick: move |_| status.set(JointStageStatus::Passed),
                                    "Passed"
                                }
                                button {
                                    class: "seg-item",
                                    r#type: "button",
                                    "aria-pressed": if status() == JointStageStatus::Failed { "true" } else { "false" },
                                    onclick: move |_| status.set(JointStageStatus::Failed),
                                    "Failed"
                                }
                            }
                        }
                        // The chosen result is stated once, in words, instead of
                        // two buttons fighting over which one is filled.
                        p { class: "page-sub", "Will be recorded as: {status_label(status())}" }
                    }

                    div { class: "field",
                        label { "Work date" }
                        crate::ui::DateField {
                            value: work_date(),
                            opens_up: true,
                            on_change: move |next: String| work_date.set(next),
                        }
                    }

                    div { class: "field",
                        label { r#for: "record-notes", "Notes (optional)" }
                        textarea {
                            id: "record-notes",
                            class: "inp",
                            placeholder: "What the inspector should know",
                            value: "{notes}",
                            oninput: move |event| notes.set(event.value()),
                        }
                    }

                    if let Some(message) = problem() {
                        p { class: "field-error", role: "alert", "{message}" }
                    }

                    p { class: "page-sub",
                        "The change is queued on this computer first and sent when the server is "
                        "reachable, so a dropped connection does not lose it."
                    }
                }

                div { class: "dialog-actions",
                    button {
                        class: "btn",
                        onclick: move |_| on_close.call(()),
                        "Cancel"
                    }
                    button {
                        class: "btn primary",
                        disabled: busy(),
                        onclick: {
                            let project_code = project_code.clone();
                            let drawing = drawing.clone();
                            let joint = joint.clone();
                            move |_| {
                                if busy() { return; }
                                let chosen = stage();
                                // The same rule the server runs, asked BEFORE the
                                // queue: a request it would refuse must not become
                                // an outbox entry parked as failed, which would hold
                                // every later write for this joint behind it.
                                let verdict = if status() == JointStageStatus::Submitted {
                                    wms_core::can_submit(chosen, &flow)
                                } else if flow.all_passed {
                                    // A finished record can be re-opened only by a
                                    // failed verdict on a judged step.
                                    if status() == JointStageStatus::Failed
                                        && wms_core::judged(chosen)
                                    {
                                        Ok(())
                                    } else {
                                        Err("A finished joint can only be re-opened by a failed verdict on a judged step.".to_string())
                                    }
                                } else {
                                    wms_core::can_judge(chosen, &flow)
                                };
                                if let Err(message) = verdict {
                                    problem.set(Some(message));
                                    return;
                                }
                                problem.set(None);
                                busy.set(true);
                                let request = RecordStageRequest {
                                    weld_map_drawing_no: drawing.clone(),
                                    joint_no: joint.clone(),
                                    stage: chosen,
                                    status: status(),
                                    event_date: chrono::NaiveDate::parse_from_str(
                                        &work_date(),
                                        "%Y-%m-%d",
                                    )
                                    .ok(),
                                    welder_id: None,
                                    notes: {
                                        let trimmed = notes().trim().to_string();
                                        (!trimmed.is_empty()).then_some(trimmed)
                                    },
                                };
                                let client = api.0.clone();
                                let local = store.0.clone();
                                let project_code = project_code.clone();
                                let optimistic = request.clone();
                                spawn(async move {
                                    let write = match PendingStageWrite::new(project_code, request) {
                                        Ok(write) => write,
                                        Err(error) => {
                                            busy.set(false);
                                            on_error.call(format!(
                                                "This change could not be prepared for the queue. {error}"
                                            ));
                                            return;
                                        }
                                    };
                                    let entry_id = write.id.clone();
                                    // Queuing comes FIRST, and failing to queue ENDS
                                    // the attempt: nothing was saved anywhere, so the
                                    // row must not move and the dialog must not close
                                    // as if it had.
                                    if let Err(error) = local.enqueue(client.stamp_entry(write.to_entry())).await {
                                        busy.set(false);
                                        on_error.call(format!(
                                            "This change could not be saved on this computer, so the row was left as it was. {error}"
                                        ));
                                        return;
                                    }
                                    let drained = match client.drain_outbox(local.as_ref()).await {
                                        Ok(_) => true,
                                        Err(error) => {
                                            on_error.call(error.to_string());
                                            false
                                        }
                                    };
                                    let entries = local.pending().await.unwrap_or_default();
                                    let blocked = entries
                                        .iter()
                                        .filter(|entry| {
                                            matches!(
                                                entry.status,
                                                OutboxStatus::Conflict
                                            ) || (entry.status == OutboxStatus::Failed
                                                && entry.next_retry_at.is_none())
                                        })
                                        .count();
                                    on_pending.call(entries.len().saturating_sub(blocked));
                                    on_blocked.call(blocked);

                                    // The row moves now: the event is either on the
                                    // server already or waiting in this machine's
                                    // queue, and both mean the pipeline on screen
                                    // includes it.
                                    on_optimistic.call(optimistic);
                                    // Re-reading is safe only once the write can no
                                    // longer arrive: sent, or refused by the server.
                                    // While it is still going to be sent (Pending,
                                    // Sending, or a Failed parked with a retry time)
                                    // or the drain itself broke, a reload would read
                                    // the page from BEFORE the write out of the cache
                                    // and the row would snap back — which reads as
                                    // "the pass was lost" and invites it to be typed
                                    // a second time.
                                    let still_coming = !drained
                                        || entries.iter().any(|entry| {
                                            entry.id == entry_id
                                                && will_reach_server(
                                                    entry.status,
                                                    entry.next_retry_at,
                                                )
                                        });
                                    busy.set(false);
                                    on_done.call(!still_coming);
                                });
                            }
                        },
                        if status() == JointStageStatus::Submitted {
                            "Submit {crate::stage_label(stage())}"
                        } else {
                            "Record {crate::stage_label(stage())}"
                        }
                    }
                }
            }
        }
    }
}

fn status_label(status: JointStageStatus) -> &'static str {
    match status {
        JointStageStatus::Submitted => "submitted for QC",
        JointStageStatus::Passed => "passed",
        JointStageStatus::Failed => "failed",
    }
}

/// One open column-filter panel. Keeping the draft separate from the applied
/// filters lets Cancel truly cancel without disturbing the result count.
#[derive(Clone)]
struct WeldMapFilterDraft {
    column: DisplayColumn,
    applied: ColumnFilter,
    values: Option<std::collections::BTreeSet<FilterValue>>,
    minimum: String,
    maximum: String,
    search: String,
    error: Option<String>,
    /// The header button that opened this draft. Closing returns keyboard focus
    /// there instead of leaving it on a removed DOM node.
    trigger_id: String,
}

impl WeldMapFilterDraft {
    fn new(column: DisplayColumn, applied: Option<&ColumnFilter>) -> Self {
        let applied = applied.cloned().unwrap_or_default();
        Self {
            column,
            values: applied.values.clone(),
            minimum: applied
                .minimum
                .map(|value| value.to_string())
                .unwrap_or_default(),
            maximum: applied
                .maximum
                .map(|value| value.to_string())
                .unwrap_or_default(),
            applied,
            search: String::new(),
            error: None,
            trigger_id: String::new(),
        }
    }

    fn focus_panel(&self) {
        let panel_id = self.panel_id();
        spawn(async move {
            let script = format!("document.getElementById({panel_id:?})?.focus();");
            let _ = dioxus::document::eval(&script).await;
        });
    }

    fn panel_id(&self) -> String {
        format!("weld-map-filter-{}", self.column.key)
    }

    fn restore_trigger(&self) {
        let trigger_id = self.trigger_id.clone();
        spawn(async move {
            let script = format!("document.getElementById({trigger_id:?})?.focus();");
            let _ = dioxus::document::eval(&script).await;
        });
    }

    fn toggle_value(&mut self, value: FilterValue, all_values: &[FilterValue]) {
        let values = self
            .values
            .get_or_insert_with(|| all_values.iter().cloned().collect());
        if !values.remove(&value) {
            values.insert(value);
        }
    }

    fn select_all(&mut self) {
        self.values = None;
    }

    fn clear(&mut self) {
        // Clear is the inverse of Select all: an explicit empty selection must
        // filter every row out after Apply. None means "all values" and would
        // silently restore the register instead.
        self.values = Some(BTreeSet::new());
        self.minimum.clear();
        self.maximum.clear();
        self.error = None;
    }

    fn apply(&mut self) -> Result<ColumnFilter, String> {
        let result = (|| {
            let minimum = parse_number_bound(&self.minimum)?;
            let maximum = parse_number_bound(&self.maximum)?;
            if let (Some(minimum), Some(maximum)) = (minimum, maximum)
                && minimum > maximum
            {
                return Err("Minimum must be less than or equal to maximum.".to_string());
            }
            Ok(ColumnFilter {
                values: self.values.clone(),
                minimum,
                maximum,
            })
        })();
        match result {
            Ok(filter) => {
                self.applied = filter.clone();
                self.error = None;
                Ok(filter)
            }
            Err(message) => {
                self.error = Some(message.clone());
                Err(message)
            }
        }
    }
}

/// Excel-style values and number range for one column. It renders outside the
/// scrolling table so `overflow-x` cannot clip the panel or its footer.
#[component]
fn WeldMapColumnFilter(
    draft: Signal<Option<WeldMapFilterDraft>>,
    rows: Signal<Vec<wms_contract::WeldMapRowDto>>,
    columns: Vec<DisplayColumn>,
    filters: Signal<ColumnFilters>,
) -> Element {
    let Some(draft_value) = draft() else {
        return rsx! {};
    };
    // Borrowed, not cloned: the panel re-renders on every keystroke in its value
    // search and the register can hold a thousand rows. Nothing here writes the
    // register, so the read guard can live for the whole render.
    let rows = rows.read();
    let column = draft_value.column.clone();
    let values = distinct_values(&rows, &columns, &column, &filters(), &draft_value.search);
    let all_values = distinct_values(&rows, &columns, &column, &filters(), "");
    let value_count = draft_value
        .values
        .as_ref()
        .map_or(all_values.len(), BTreeSet::len);
    let close = move |_| {
        let current = draft();
        draft.set(None);
        if let Some(current) = current {
            current.restore_trigger();
        }
    };
    let title = format!("Filter {}", column.label);
    // Native autofocus only runs during initial document parsing, not when a
    // Dioxus component is mounted later, so focus the panel explicitly.
    draft_value.focus_panel();

    rsx! {
        div {
            class: "filter-panel-backdrop",
            onmousedown: move |_| {
                let current = draft();
                draft.set(None);
                if let Some(current) = current {
                    current.restore_trigger();
                }
            },
        }
        section {
            id: "{draft_value.panel_id()}",
            class: "filter-panel",
            role: "dialog",
            "aria-modal": "true",
            "aria-label": "{title}",
            tabindex: "-1",
            onmousedown: move |event| event.stop_propagation(),
            onkeydown: move |event| {
                if event.key() == Key::Escape {
                    event.stop_propagation();
                    let current = draft();
                    draft.set(None);
                    if let Some(current) = current {
                        current.restore_trigger();
                    }
                }
            },
            header {
                class: "filter-panel-head",
                div {
                    strong { "{column.label}" }
                    span { "Select values or enter a range" }
                }
                button {
                    class: "btn icon-btn",
                    r#type: "button",
                    "aria-label": "Close column filter",
                    title: "Close",
                    onclick: close,
                    "×"
                }
            }
            if column.is_number() {
                div { class: "filter-range",
                    label { class: "field",
                        span { "Minimum" }
                        input {
                            class: "inp num",
                            r#type: "number",
                            step: "any",
                            placeholder: "Any",
                            value: "{draft().unwrap().minimum}",
                            oninput: move |event| {
                                if let Some(current) = draft.write().as_mut() {
                                    current.minimum = event.value();
                                    current.error = None;
                                }
                            }
                        }
                    }
                    label { class: "field",
                        span { "Maximum" }
                        input {
                            class: "inp num",
                            r#type: "number",
                            step: "any",
                            placeholder: "Any",
                            value: "{draft().unwrap().maximum}",
                            oninput: move |event| {
                                if let Some(current) = draft.write().as_mut() {
                                    current.maximum = event.value();
                                    current.error = None;
                                }
                            }
                        }
                    }
                }
            }
            div { class: "filter-search search-wrap",
                ui::Icon { name: "search".to_string() }
                input {
                    class: "inp",
                    "aria-label": "Search {column.label} values",
                    placeholder: "Find a value",
                    value: "{draft().unwrap().search}",
                    oninput: move |event| {
                        if let Some(current) = draft.write().as_mut() {
                            current.search = event.value();
                        }
                    }
                }
            }
            div { class: "filter-list-actions",
                button {
                    class: "btn",
                    r#type: "button",
                    onclick: move |_| {
                        if let Some(current) = draft.write().as_mut() {
                            current.select_all();
                        }
                    },
                    "Select all"
                }
                button {
                    class: "btn",
                    r#type: "button",
                    onclick: move |_| {
                        if let Some(current) = draft.write().as_mut() {
                            current.clear();
                        }
                    },
                    "Clear"
                }
            }
            div { class: "filter-values", role: "group", "aria-label": "{column.label} values",
                if values.is_empty() {
                    p { class: "filter-no-values", "No values match this search." }
                }
                for value in values {
                    {
                        let selected = draft().unwrap().values.as_ref().is_none_or(|selected| {
                            selected.iter().any(|candidate| candidate.normalized == value.normalized)
                        });
                        let value_for_click = value.clone();
                        let all_for_click = all_values.clone();
                        rsx! {
                            label {
                                class: "filter-value",
                                key: "{value.label()}",
                                input {
                                    r#type: "checkbox",
                                    checked: selected,
                                    onchange: move |_| {
                                        if let Some(current) = draft.write().as_mut() {
                                            current.toggle_value(value_for_click.clone(), &all_for_click);
                                        }
                                    }
                                }
                                span { title: "{value.label()}", "{value.label()}" }
                            }
                        }
                    }
                }
            }
            if let Some(error) = draft().unwrap().error {
                p { class: "field-error", role: "alert", "{error}" }
            }
            footer { class: "filter-panel-actions",
                span { class: "result-note", "{value_count} selected" }
                button {
                    class: "btn primary",
                    r#type: "button",
                    onclick: move |_| {
                        let result = draft.write().as_mut().and_then(|current| current.apply().ok());
                        if let Some(filter) = result {
                            if filter.is_active() {
                                filters.write().insert(column.key.clone(), filter);
                            } else {
                                filters.write().remove(&column.key);
                            }
                            let current = draft();
                            draft.set(None);
                            if let Some(current) = current {
                                current.restore_trigger();
                            }
                        }
                    },
                    "Apply"
                }
            }
        }
    }
}

/// The full project-configured weld-map register, with the workbook import that
/// fills it. The grid, search and column filters share one field catalogue.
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
    // Same reason as on Production: a 403/500 is not an empty weld map.
    let mut load_failure = use_signal(|| None::<LoadFailure>);
    let importing = use_signal(|| false);
    // Which project columns the person hid on the sheet. The project settings
    // still decide which columns exist.
    let mut hidden = use_signal(BTreeSet::<String>::new);
    let mut picker_open = use_signal(|| false);
    // Excel-style selection: the active cell plus the fixed corner of the
    // Shift+click range Ctrl+C copies.
    let mut active = use_signal(|| None::<ActiveCell>);
    let mut anchor = use_signal(|| None::<CellRef>);
    // The active cell is the one input on the sheet. Nothing here is editable,
    // so this draft never changes; the component still needs one to exist.
    let draft = use_signal(String::new);
    // Only the rows the viewport can show are rendered (grid::row_window).
    let mut scroll_top = use_signal(|| 0f64);
    let mut viewport_h = use_signal(|| 1000f64);

    let api_value = api.read().clone();
    let store_value = store.read().clone();
    let loader_code = project_code.clone();
    let code = project_code.clone();

    use_effect(move || {
        let _tick = reload();
        let client = api_value.clone();
        let local = store_value.clone();
        let code = loader_code.clone();
        // Columns are a project setting, not part of the row page. If this read
        // is refused or stale, the canonical 34-column register is still honest.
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
            // The GET address is the key, so the import's invalidation prefix
            // (`/api/v1/projects/{code}/weld-map-rows`) actually reaches it. The
            // old `weldmap:{code}` key was invisible to every prefix the drain
            // computes, so the register served pre-import rows indefinitely.
            let key = wms_sync::cache_keys::key_for(
                &weld_map_path(&code),
                Some(&format!("page=1&pageSize={PAGE_SIZE}")),
            );
            let page = match fresh {
                Ok(page) => {
                    // The WHOLE page, not just `items`: the cache has to remember
                    // the server's count too, or an offline read reports a project
                    // as complete when it loaded only its first thousand rows.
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
                    // The server answered. Recording the failure keeps the empty
                    // row list from being drawn as "no weld map on this project".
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

    // The visible sheet: the catalogue minus hidden columns, then one line per
    // filtered weld-map row. Memos, so a scroll that stays inside the same rows
    // does not redo the filtering or the projection.
    let sheet_columns =
        use_memo(move || to_sheet_columns(&visible_display_columns(&columns(), &hidden())));
    let sheet_rows = use_memo(move || {
        let all = rows();
        let filtered = filter_rows(&all, &columns(), &search(), &filters());
        project_rows(&filtered, &sheet_columns())
    });
    let row_window = use_memo(move || {
        grid::row_window(
            scroll_top(),
            viewport_h(),
            sheet_rows().len(),
            ROW_HEIGHT,
            ROW_OVERSCAN,
        )
    });

    // A reload, a filter or a hidden column can drop the row the selection
    // points at. Keeping a stale key would make every later arrow silently do
    // nothing.
    use_effect(move || {
        let present = active().as_ref().is_some_and(|cell| {
            sheet_rows()
                .iter()
                .any(|row| grid::row_key(row) == cell.row)
        });
        if active().is_some() && !present {
            active.set(None);
        }
    });
    // Same for the fixed corner of a Shift+click range: dropping the range is
    // kinder than silently copying a different rectangle.
    use_effect(move || {
        let present = anchor().as_ref().is_some_and(|corner| {
            sheet_rows()
                .iter()
                .any(|row| grid::row_key(row) == corner.row)
        });
        if anchor().is_some() && !present {
            anchor.set(None);
        }
    });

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

    let active_cell = active();
    let active_key = active_cell.as_ref().map(|cell| cell.key.as_str());
    let anchor_cell = anchor();
    let selection = match (&anchor_cell, &active_cell) {
        (Some(corner), Some(focus)) => {
            grid::selection_bounds(corner, focus, &rows_now, &columns_now)
        }
        _ => None,
    };
    let (window_start, window_end) = {
        let (start, end) = row_window();
        // The selected cell must exist even when the viewport scrolled away
        // from it, or its input disappears mid-keystroke.
        match active_cell.as_ref().and_then(|cell| {
            rows_now
                .iter()
                .position(|row| grid::row_key(row) == cell.row)
        }) {
            Some(index) => (start.min(index), end.max(index + 1)),
            None => (start, end),
        }
    };
    let rows_len = rows_now.len();
    let trailing = ((rows_len.saturating_sub(window_end)) as f64 * ROW_HEIGHT) as i64;
    let frozen_count = columns_now.len().min(FROZEN_COLUMNS);
    let scrolling_count = columns_now.len() - frozen_count;
    let cells = WeldMapCells {
        active_cell: active_cell.clone(),
        selection,
        active,
        anchor,
        draft,
    };

    // One keyboard owner for the whole sheet, the same rules as the QC
    // workbooks: arrows move, Tab walks, Home/End jump within the row, Ctrl+C
    // copies the range and Enter opens the column filter of the active column.
    let keyboard = {
        let columns = sheet_columns;
        let sheet = sheet_rows;
        let mut active = active;
        let mut anchor = anchor;
        let mut filter_draft = filter_draft;
        move |event: KeyboardEvent| {
            let all = sheet();
            let columns = columns();
            // With nothing selected yet the first arrow picks the first cell,
            // like a freshly opened Excel sheet.
            let Some(cell) = active() else {
                if matches!(
                    event.key(),
                    Key::ArrowDown | Key::ArrowUp | Key::ArrowRight | Key::ArrowLeft | Key::Tab
                ) {
                    event.prevent_default();
                    if let Some(first) = active_at(&all, &columns, 0, 0, false) {
                        active.set(Some(first));
                    }
                }
                return;
            };
            if event.modifiers().ctrl() {
                if let Key::Character(text) = event.key()
                    && text.eq_ignore_ascii_case("c")
                {
                    event.prevent_default();
                    // A single cell has no range; use the cell itself as both
                    // corners so copy works without a Shift+click.
                    let corner = anchor().unwrap_or(CellRef {
                        row: cell.row.clone(),
                        key: cell.key.clone(),
                    });
                    copy_selection(&all, &columns, &corner, &cell, on_error, on_notice);
                }
                return;
            }
            if event.modifiers().alt() || event.modifiers().meta() {
                return;
            }
            match event.key() {
                Key::Escape => {
                    event.prevent_default();
                    active.set(None);
                    anchor.set(None);
                }
                Key::Enter => {
                    event.prevent_default();
                    // Read-only sheet: a cell's "edit" is its column filter. The
                    // trigger id is the one the header button owns, so closing
                    // the panel returns focus there.
                    if let Some(column) = columns.iter().find(|column| column.key() == cell.key) {
                        let applied = filters().get(column.key()).cloned();
                        let mut next =
                            WeldMapFilterDraft::new(column.display.clone(), applied.as_ref());
                        next.trigger_id = format!("weld-map-filter-trigger-{}", column.key());
                        filter_draft.set(Some(next));
                    }
                }
                Key::Tab => {
                    event.prevent_default();
                    if let Some(next) =
                        tab_target(&|_| true, &all, &columns, &cell, !event.modifiers().shift())
                    {
                        active.set(Some(next));
                    }
                }
                Key::ArrowDown => {
                    event.prevent_default();
                    if let Some(next) = move_selection(&all, &columns, &cell, 1, 0) {
                        active.set(Some(next));
                    }
                }
                Key::ArrowUp => {
                    event.prevent_default();
                    if let Some(next) = move_selection(&all, &columns, &cell, -1, 0) {
                        active.set(Some(next));
                    }
                }
                Key::ArrowLeft => {
                    event.prevent_default();
                    if let Some(next) = move_selection(&all, &columns, &cell, 0, -1) {
                        active.set(Some(next));
                    }
                }
                Key::ArrowRight => {
                    event.prevent_default();
                    if let Some(next) = move_selection(&all, &columns, &cell, 0, 1) {
                        active.set(Some(next));
                    }
                }
                Key::Home => {
                    event.prevent_default();
                    if let Some(row) = all.iter().position(|row| grid::row_key(row) == cell.row)
                        && let Some(next) = active_at(&all, &columns, row, 0, false)
                    {
                        active.set(Some(next));
                    }
                }
                Key::End => {
                    event.prevent_default();
                    if let Some(row) = all.iter().position(|row| grid::row_key(row) == cell.row)
                        && let Some(next) =
                            active_at(&all, &columns, row, columns.len().saturating_sub(1), false)
                    {
                        active.set(Some(next));
                    }
                }
                _ => {}
            }
        }
    };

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
                            // Never hide below the two identity columns: the
                            // pinned pane is the first two VISIBLE ones.
                            let locked = shown && visible_count <= FROZEN_COLUMNS;
                            let is_active_column = active()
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
                                                    active.set(None);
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

        // A search box over a refusal would frame "you may not see this" as if it
        // were an empty register.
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
                                    active.set(None);
                                    anchor.set(None);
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
            // The server answered and said no. An empty register here would claim
            // the project has no weld map — a statement the server never made.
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
                    // The rows below the window are this padding: the container
                    // is the scroll content, so the scrollbar keeps the height of
                    // the full sheet while the tables only hold the window.
                    div { class: "dc-grid-inner", style: "padding-bottom:{trailing}px",
                        // Frozen pane. Sticky is on this DIV, not on table cells:
                        // a wide table with separate borders cannot keep header
                        // cells and body cells pinned in step.
                        div { class: "dc-left",
                            table { class: "tbl data-control-table dc-left-table",
                                thead {
                                    tr {
                                        for column in columns_now.iter().enumerate().filter(|(index, _)| is_frozen(*index)).map(|(_, column)| column) {
                                            { head_cell(column, active_key, filters, filter_draft) }
                                        }
                                    }
                                }
                                tbody {
                                    // The rows above the window are one empty cell whose
                                    // height is exactly what those rows would take.
                                    if window_start > 0 && frozen_count > 0 {
                                        tr { td { class: "dc-spacer", colspan: "{frozen_count}", style: "height:{window_start as f64 * ROW_HEIGHT}px" } }
                                    }
                                    for (row_index, row) in rows_now.iter().enumerate().skip(window_start).take(window_end - window_start) {
                                        {
                                            let row_id = grid::row_key(row);
                                            let row_active = active_cell
                                                .as_ref()
                                                .is_some_and(|cell| cell.row == row_id);
                                            rsx! {
                                                tr {
                                                    key: "{row_id}",
                                                    class: if row_active { "dc-active-row" } else { "" },
                                                    for (column_index, column) in columns_now.iter().enumerate().filter(|(index, _)| is_frozen(*index)) {
                                                        { cells.cell(row, column, row_index, column_index) }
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
                                        for column in columns_now.iter().enumerate().filter(|(index, _)| !is_frozen(*index)).map(|(_, column)| column) {
                                            { head_cell(column, active_key, filters, filter_draft) }
                                        }
                                    }
                                }
                                tbody {
                                    // Same window as the frozen pane, or the two
                                    // tables would not share a row line.
                                    if window_start > 0 && scrolling_count > 0 {
                                        tr { td { class: "dc-spacer", colspan: "{scrolling_count}", style: "height:{window_start as f64 * ROW_HEIGHT}px" } }
                                    }
                                    for (row_index, row) in rows_now.iter().enumerate().skip(window_start).take(window_end - window_start) {
                                        {
                                            let row_id = grid::row_key(row);
                                            let row_active = active_cell
                                                .as_ref()
                                                .is_some_and(|cell| cell.row == row_id);
                                            rsx! {
                                                tr {
                                                    key: "{row_id}",
                                                    class: if row_active { "dc-active-row" } else { "" },
                                                    for (column_index, column) in columns_now.iter().enumerate().filter(|(index, _)| !is_frozen(*index)) {
                                                        { cells.cell(row, column, row_index, column_index) }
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

        WeldMapColumnFilter {
            draft: filter_draft,
            rows,
            columns: column_list.clone(),
            filters,
        }
    }
}

/// The first two VISIBLE columns are the row's identity and stay pinned while
/// the sheet scrolls sideways. The rule counts positions, not names: the
/// catalogue is a project setting, so a project that reorders its columns still
/// pins whatever it puts first.
const FROZEN_COLUMNS: usize = 2;

fn is_frozen(index: usize) -> bool {
    index < FROZEN_COLUMNS
}

/// One column of the Weld Map sheet.
///
/// <para>The catalogue is a project setting (`DisplayColumn`, runtime keys),
/// while the shared Excel helpers were written against `ColumnSpec` whose keys
/// are `&'static str`. This wrapper carries the display column plus the one
/// thing the catalogue lacks - a width - and reaches those helpers through
/// `grid::SheetColumn`, so the selection rules are not copied per key type.</para>
#[derive(Debug, Clone, PartialEq)]
struct WeldMapColumn {
    display: DisplayColumn,
    /// Excel width units, the same unit `ColumnSpec.width` uses, so the px
    /// factor in `width_style` stays the only conversion.
    width: f32,
}

impl WeldMapColumn {
    fn key(&self) -> &str {
        &self.display.key
    }

    fn label(&self) -> &str {
        &self.display.label
    }

    fn numeric(&self) -> bool {
        self.display.is_number()
    }

    fn raw<'a>(&self, row: &'a wms_contract::WeldMapRowDto) -> &'a str {
        self.display.raw(row)
    }
}

impl grid::SheetColumn for WeldMapColumn {
    fn key(&self) -> &str {
        &self.display.key
    }
}

/// The sheet catalogue: the visible project columns plus a width.
///
/// <para>Width grows with the header text so a column never ellipsises its own
/// name; eight extra units cover the header padding, the gap and the 24px filter
/// button the header carries. Project settings decide which columns EXIST, this
/// only measures them.</para>
fn to_sheet_columns(columns: &[DisplayColumn]) -> Vec<WeldMapColumn> {
    columns
        .iter()
        .map(|column| WeldMapColumn {
            width: column.label.chars().count() as f32 + 8.0,
            display: column.clone(),
        })
        .collect()
}

/// The columns the person has not hidden. Hiding one on the sheet never removes
/// it from the catalogue: the filter panel still filters on it, exactly as it
/// did before the sheet existed.
fn visible_display_columns(
    columns: &[DisplayColumn],
    hidden: &BTreeSet<String>,
) -> Vec<DisplayColumn> {
    columns
        .iter()
        .filter(|column| !hidden.contains(&column.key))
        .cloned()
        .collect()
}

/// The inline width of one sheet column.
///
/// <para>Applied to the pinned pane too, unlike `grid::width_style`: there is no
/// CSS rule for a runtime column key, and a cell that cannot be bounded stretches
/// the pinned pane to its longest drawing number. The pane is sized by its own
/// table (`width: max-content`), so an explicit width cannot move the seam
/// between the two panes.</para>
fn width_style(column: &WeldMapColumn) -> String {
    let px = (column.width * 7.0).clamp(60.0, 320.0);
    format!("min-width:{px:.0}px;max-width:{px:.0}px;")
}

/// One weld-map row as the sheet sees it: a stable key plus the text under every
/// visible project column.
#[derive(Debug, Clone, PartialEq, Eq)]
struct WeldMapSheetRow {
    /// The server id. Drawing and joint repeat across the sheets of a drawing,
    /// so only the id identifies a row.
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

/// Project the filtered weld-map rows into sheet rows. Pure, so the projection,
/// the catalogue and the frozen rule are testable without a window.
fn project_rows(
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

/// One header cell: the column label plus the trigger that opens this column's
/// filter panel. Shared by both panes so a column owns exactly one trigger id,
/// whether it is pinned or scrolling.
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

/// What every cell needs from the sheet around it. One value shared by both
/// panes so the cell markup exists once.
struct WeldMapCells {
    active_cell: Option<ActiveCell>,
    selection: Option<(usize, usize, usize, usize)>,
    active: Signal<Option<ActiveCell>>,
    anchor: Signal<Option<CellRef>>,
    draft: Signal<String>,
}

impl WeldMapCells {
    /// One read-only cell. The selected cell is the sheet's single input
    /// (readonly) exactly like the QC workbooks, so the keyboard keeps focus on
    /// the cell it is moving.
    fn cell(
        &self,
        row: &WeldMapSheetRow,
        column: &WeldMapColumn,
        row_index: usize,
        column_index: usize,
    ) -> Element {
        let row_id = grid::row_key(row);
        let key = column.key().to_string();
        let value = row.text(&key);
        let is_active = self
            .active_cell
            .as_ref()
            .is_some_and(|cell| cell.row == row_id && cell.key == key);
        let in_range =
            self.selection
                .is_some_and(|(first_row, last_row, first_column, last_column)| {
                    row_index >= first_row
                        && row_index <= last_row
                        && column_index >= first_column
                        && column_index <= last_column
                });
        let mut cell_class = String::new();
        if in_range {
            cell_class.push_str(" dc-selected");
        }
        let mut active = self.active;
        let mut anchor = self.anchor;
        let click_value = value.clone();
        let click_row = row_id.clone();
        let click_key = key.clone();
        rsx! {
            td {
                key: "{key}",
                class: "{cell_class}",
                style: width_style(column),
                if is_active {
                    ActiveCellInput {
                        value: value.clone(),
                        can_edit: false,
                        editing: false,
                        title: value.clone(),
                        draft: self.draft,
                        on_input: move |_| {},
                        on_click: move |_| {},
                        on_blur: move |_| {},
                    }
                } else {
                    div {
                        class: if column.numeric() { "dc-cell ro r num" } else { "dc-cell ro" },
                        role: "gridcell",
                        tabindex: "-1",
                        title: "{value}",
                        onclick: move |event: MouseEvent| {
                            // Shift+click extends the range; a plain click starts a new one.
                            if !event.modifiers().shift() || anchor().is_none() {
                                anchor.set(Some(CellRef {
                                    row: click_row.clone(),
                                    key: click_key.clone(),
                                }));
                            }
                            active.set(Some(ActiveCell {
                                row: click_row.clone(),
                                key: click_key.clone(),
                                draft: click_value.clone(),
                                original: click_value.clone(),
                                editing: false,
                            }));
                        },
                        "{value}"
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::weld_map_filter::CanonicalField;
    use wms_contract::JointStageStateDto;

    /// The dialog offers exactly the step whose turn it is: a hand-over has one
    /// action, a QC verdict has two, and a step ahead of the pipeline has none.
    #[test]
    fn the_dialog_offers_only_the_step_whose_turn_it_is() {
        let flow = wms_core::derive_flow_states(&[
            JointStageStateDto {
                stage: JointStage::Cutting,
                status: JointStageStatus::Passed,
                last_event_id: Some(1),
                event_date: None,
                welder_name: None,
                notes: None,
            },
            JointStageStateDto {
                stage: JointStage::Dimension,
                status: JointStageStatus::Passed,
                last_event_id: Some(2),
                event_date: None,
                welder_name: None,
                notes: None,
            },
        ]);
        let offered = recordable_stages(&flow);
        assert_eq!(offered, vec![JointStage::FitUp]);
        assert!(wms_core::can_submit(JointStage::FitUp, &flow).is_ok());
        assert!(wms_core::can_submit(JointStage::Welding, &flow).is_err());

        // A finished record offers only the judged steps, because a failed
        // verdict there is how a late defect re-opens the pipeline.
        let done = wms_core::derive_flow_states(
            &JointStage::ALL
                .into_iter()
                .enumerate()
                .map(|(index, stage)| JointStageStateDto {
                    stage,
                    status: JointStageStatus::Passed,
                    last_event_id: Some(index as i64 + 1),
                    event_date: None,
                    welder_name: None,
                    notes: None,
                })
                .collect::<Vec<_>>(),
        );
        let offered = recordable_stages(&done);
        assert!(offered.contains(&JointStage::NDT));
        assert!(!offered.contains(&JointStage::Welding));
    }

    /// A joint with every step passed used to open a dialog with nothing in it,
    /// so a defect found after NDT could not be recorded at all. The judged steps
    /// stay offered, because a FAILED verdict there is how the record re-opens.
    #[test]
    fn a_finished_joint_can_still_record_a_reopening_failure() {
        let done = wms_core::derive_flow_states(
            &JointStage::ALL
                .into_iter()
                .enumerate()
                .map(|(index, stage)| JointStageStateDto {
                    stage,
                    status: JointStageStatus::Passed,
                    last_event_id: Some(index as i64 + 1),
                    event_date: None,
                    welder_name: None,
                    notes: None,
                })
                .collect::<Vec<_>>(),
        );
        assert!(done.all_passed);
        let offered = recordable_stages(&done);
        assert!(offered.contains(&JointStage::NDT));
        assert!(!offered.contains(&JointStage::Welding));
        assert!(wms_core::judged(JointStage::NDT));
        assert!(!wms_core::judged(JointStage::Welding));
    }

    /// A transport blip the drain parked for later still counts as "this write is
    /// coming": the row must keep showing it, and a reload must not be requested.
    /// A conflict or a terminal refusal is the server's answer and must NOT be
    /// painted onto the pipeline.
    #[test]
    fn a_write_parked_for_retry_still_counts_as_coming() {
        let soon = Some(chrono::Utc::now() + chrono::Duration::seconds(30));
        assert!(will_reach_server(OutboxStatus::Pending, None));
        assert!(will_reach_server(OutboxStatus::Sending, None));
        assert!(will_reach_server(OutboxStatus::Failed, soon));
        assert!(!will_reach_server(OutboxStatus::Failed, None));
        assert!(!will_reach_server(OutboxStatus::Conflict, soon));
    }

    /// The cache key a read is stored under must lie INSIDE the prefix a write's
    /// invalidation computes, or the register serves pre-write rows forever. This
    /// is the bug hand-made keys like `production:{code}` had.
    #[test]
    fn the_register_cache_key_falls_under_the_write_invalidation_prefix() {
        let code = "W2M-DEMO";
        let key = wms_sync::cache_keys::key_for(
            &production_path(code),
            Some(&format!("page=1&pageSize={PAGE_SIZE}")),
        );
        // The path the outbox entry carries for a recorded step.
        let record_path = format!("{}:record", production_path(code));
        let prefixes = wms_sync::cache_keys::invalidate_for("POST", &record_path, Some(code));
        assert!(
            prefixes
                .iter()
                .any(|prefix| key.starts_with(prefix.as_str())),
            "the production cache key {key} must be dropped by {prefixes:?}"
        );

        let map_key = wms_sync::cache_keys::key_for(
            &weld_map_path(code),
            Some(&format!("page=1&pageSize={PAGE_SIZE}")),
        );
        let import_path = weld_map_import_path(code);
        let import_prefixes =
            wms_sync::cache_keys::invalidate_for("POST", &import_path, Some(code));
        assert!(
            import_prefixes
                .iter()
                .any(|prefix| map_key.starts_with(prefix.as_str())),
            "the weld-map cache key {map_key} must be dropped by {import_prefixes:?}"
        );
    }

    /// The import address must be the read path plus exactly one `:import` — the
    /// shape `cache_keys` recognises as a collection verb. A path with an extra
    /// segment (or a hard-coded route) would leave the invalidation prefixes
    /// pointing somewhere the read key never lies under, and the screen would
    /// serve the pre-import map forever.
    #[test]
    fn the_import_address_is_the_read_address_plus_import() {
        let code = "W2M-DEMO";
        assert_eq!(
            weld_map_import_path(code),
            "/api/v1/projects/W2M-DEMO/weld-map-rows:import"
        );

        // `cache_keys` computes the collection by looking at the FOURTH segment;
        // `weld-map-rows:import` is the one that names the weld map + batch reads.
        let prefixes =
            wms_sync::cache_keys::invalidate_for("POST", &weld_map_import_path(code), None);
        assert!(
            prefixes
                .iter()
                .any(|prefix| prefix == "/api/v1/projects/W2M-DEMO/weld-map-rows"),
            "the import must invalidate the weld-map read it changed: {prefixes:?}"
        );
        assert!(
            prefixes
                .iter()
                .any(|prefix| prefix == "/api/v1/projects/W2M-DEMO/qac-batches"),
            "the import creates a batch, so the batch list is stale too: {prefixes:?}"
        );
    }

    fn numeric_column() -> DisplayColumn {
        DisplayColumn {
            key: "RTPercent".into(),
            label: "RTPercent".into(),
            canonical: Some(CanonicalField::RtPercent),
        }
    }

    #[test]
    fn an_invalid_number_range_stays_visible_in_the_filter_draft() {
        let mut draft = WeldMapFilterDraft::new(numeric_column(), None);
        draft.minimum = "90".into();
        draft.maximum = "10".into();

        let error = draft
            .apply()
            .expect_err("an inverted range must be refused");

        assert_eq!(error, "Minimum must be less than or equal to maximum.");
        assert_eq!(draft.error.as_deref(), Some(error.as_str()));
        assert!(!draft.applied.is_active());
    }

    #[test]
    fn a_valid_number_range_replaces_the_draft_error() {
        let mut draft = WeldMapFilterDraft::new(numeric_column(), None);
        draft.minimum = "90".into();
        draft.maximum = "10".into();
        let _ = draft.apply();
        draft.maximum = "100".into();

        let applied = draft.apply().expect("a valid inclusive range must apply");

        assert_eq!(applied.minimum, Some(90.0));
        assert_eq!(applied.maximum, Some(100.0));
        assert!(draft.error.is_none());
        assert_eq!(draft.applied, applied);
    }

    #[test]
    fn clear_selects_no_values_and_select_all_restores_every_value() {
        let mut draft = WeldMapFilterDraft::new(numeric_column(), None);
        draft.minimum = "50".into();
        draft.maximum = "75".into();

        draft.clear();

        assert_eq!(draft.values, Some(BTreeSet::new()));
        assert!(draft.minimum.is_empty());
        assert!(draft.maximum.is_empty());
        let cleared = draft.apply().expect("an empty selection is a valid filter");
        assert!(!cleared.matches("100"));

        draft.select_all();

        assert!(draft.values.is_none());
        let all = draft
            .apply()
            .expect("select all removes the value restriction");
        assert!(!all.is_active());
        assert!(all.matches("100"));
    }

    /// A project code with characters that mean something to a URL must still land
    /// on the right route, and `%`/`_` must not widen the LIKE prefix the cache
    /// drop uses.
    #[test]
    fn the_import_address_encodes_the_project_code() {
        let path = weld_map_import_path("A B/C");
        assert_eq!(path, "/api/v1/projects/A%20B%2FC/weld-map-rows:import");
        assert!(!path.contains(' '));
    }

    /// A 403, a 500 and any other server answer must never be drawn as an empty
    /// register; only 403 gets the refusal panel.
    #[test]
    fn only_a_forbidden_gets_the_refusal_panel() {
        let failure = |status: u16| ApiFailure::Api {
            status,
            error: Box::new(wms_contract::ApiError {
                code: format!("http_{status}"),
                message: "refused".into(),
                field_errors: Default::default(),
                row_errors: Default::default(),
                conflict: None,
            }),
        };
        assert_eq!(LoadFailure::classify(&failure(403)), LoadFailure::Forbidden);
        assert_eq!(
            LoadFailure::classify(&failure(500)),
            LoadFailure::Refused,
            "a 500 is a failure, not a permission refusal"
        );
        assert_eq!(LoadFailure::classify(&failure(404)), LoadFailure::Refused);
        // A transport failure is handled before classify (cache + offline banner);
        // if one ever reached here it must still not look like an empty project.
        assert_eq!(
            LoadFailure::classify(&ApiFailure::Invalid("boom".into())),
            LoadFailure::Refused
        );
    }

    /// The success banner says what the server actually answered. The weld-map
    /// result has no created/updated — promising them would be inventing numbers.
    #[test]
    fn the_import_notice_reports_the_batch_it_was_given() {
        let report = WeldMapImportReport {
            batch_id: 42,
            source_name: "WM-Rev2.xlsx".into(),
            row_count: 137,
            sheet_name: "WeldMap".into(),
            header_row: 3,
            warnings: Vec::new(),
        };
        let message = import_notice(&report);
        assert!(message.contains("137"), "{message}");
        assert!(message.contains("WM-Rev2.xlsx"), "{message}");
        assert!(message.contains("WeldMap"), "{message}");
        assert!(message.contains("#42"), "{message}");
        assert!(!message.contains("created"), "{message}");
        assert!(!message.contains("updated"), "{message}");

        // Warnings are carried through — dropping them hides that the file was
        // missing standard columns.
        let warned = WeldMapImportReport {
            warnings: vec!["Columns the file does not carry keep their current values.".into()],
            ..report.clone()
        };
        assert!(import_notice(&warned).contains("keep their current values"));

        // An accepted-but-empty workbook is not a silent success.
        let empty = WeldMapImportReport {
            row_count: 0,
            ..report
        };
        assert!(import_notice(&empty).contains("carried no rows"));
    }

    /// A refused import names the spreadsheet rows, in row order, so the person
    /// can fix the workbook instead of guessing which line broke.
    #[test]
    fn an_import_refusal_names_every_broken_row_in_order() {
        let mut row_errors = std::collections::BTreeMap::new();
        row_errors.insert("12".to_string(), "\"12,5\" is not a number.".to_string());
        row_errors.insert(
            "5".to_string(),
            "Welder 'A' is not in the roster.".to_string(),
        );
        let failure = ApiFailure::Api {
            status: 422,
            error: Box::new(wms_contract::ApiError {
                code: "import_failed".into(),
                message: "The file was refused: 2 problems.".into(),
                field_errors: Default::default(),
                row_errors,
                conflict: None,
            }),
        };
        let message = import_failure_message(&failure);
        assert!(message.starts_with("The file was refused"), "{message}");
        // Row 5 before row 12: the banner has to read top-down like the workbook.
        let five = message.find("row 5").expect("row 5 named");
        let twelve = message.find("row 12").expect("row 12 named");
        assert!(
            five < twelve,
            "rows must be in spreadsheet order: {message}"
        );
        assert!(message.contains("not in the roster"), "{message}");

        // A failure with no envelope (a transport error) still says something.
        assert!(!import_failure_message(&ApiFailure::Unauthorized).is_empty());
    }

    /// The Weld Map's columns are a project setting, so its catalogue type is
    /// built from runtime keys - and the shared Excel helpers must still see
    /// them through `grid::SheetColumn`.
    fn record_columns() -> Vec<DisplayColumn> {
        vec![
            DisplayColumn {
                key: "WeldMapDrawingNo".into(),
                label: "Weld map drawing".into(),
                canonical: Some(CanonicalField::WeldMapDrawingNo),
            },
            DisplayColumn {
                key: "JointNo".into(),
                label: "Joint".into(),
                canonical: Some(CanonicalField::JointNo),
            },
            DisplayColumn {
                key: "WPSNo".into(),
                label: "WPS".into(),
                canonical: Some(CanonicalField::WpsNo),
            },
            DisplayColumn {
                key: "Spool".into(),
                label: "Spool".into(),
                canonical: None,
            },
        ]
    }

    fn weld_map_row(id: i64, drawing: &str, joint: &str) -> wms_contract::WeldMapRowDto {
        serde_json::from_value(serde_json::json!({
            "id": id,
            "batchId": 1,
            "projectCode": "P",
            "facilityCode": "",
            "priority": "",
            "afcDrawingNo": "",
            "afcSheet": "",
            "afcRev": "",
            "weldMapDrawingNo": drawing,
            "wmSheet": "",
            "wmRev": "",
            "pieceMarkNo": "",
            "pieceDescription": "",
            "pieceMat": "",
            "partCat": "",
            "pieceMarkNo02": "",
            "pieceDescriptionNo02": "",
            "piece2Mat": "",
            "piece2Cat": "",
            "inspectionLevel": "",
            "structuralCategory": "",
            "jointNo": joint,
            "weldType": "",
            "cat": "",
            "catcal": "",
            "utlamPercent": "",
            "utPercent": "",
            "mtPercent": "",
            "rtPercent": "",
            "ptPercent": "",
            "pautPercent": "",
            "lengthWeld": "",
            "thicknessWeld": "",
            "wpsNo": "",
            "remark": "",
            "fabricationType": "",
            "extra": {},
            "createdAt": "2026-11-27T00:00:00Z"
        }))
        .expect("the weld-map fixture must match the DTO")
    }

    #[test]
    fn the_weld_map_sheet_pins_its_first_two_visible_columns() {
        assert!(is_frozen(0));
        assert!(is_frozen(1));
        assert!(!is_frozen(2));
        assert_eq!(FROZEN_COLUMNS, 2);

        // Hiding a column shifts the seam: the rule is positional, not a list
        // of names, because the catalogue itself is a project setting.
        let visible = visible_display_columns(
            &record_columns(),
            &BTreeSet::from(["WeldMapDrawingNo".to_string()]),
        );
        let columns = to_sheet_columns(&visible);
        let frozen: Vec<&str> = columns
            .iter()
            .enumerate()
            .filter(|(index, _)| is_frozen(*index))
            .map(|(_, column)| column.key())
            .collect();
        assert_eq!(frozen, vec!["JointNo", "WPSNo"]);
    }

    #[test]
    fn the_weld_map_column_catalogue_measures_labels_and_keeps_numbers() {
        let columns = to_sheet_columns(&record_columns());
        assert_eq!(columns.len(), 4);
        assert_eq!(columns[0].key(), "WeldMapDrawingNo");
        assert_eq!(columns[0].label(), "Weld map drawing");
        assert!(!columns[0].numeric());
        // A longer header gets a wider column, in the same Excel units the
        // shared catalogue uses.
        assert!(columns[0].width > columns[1].width);

        let numeric = to_sheet_columns(&[DisplayColumn {
            key: "RTPercent".into(),
            label: "RT %".into(),
            canonical: Some(CanonicalField::RtPercent),
        }]);
        assert!(numeric[0].numeric());
    }

    #[test]
    fn weld_map_rows_project_the_server_id_and_the_visible_column_text() {
        let row = weld_map_row(7, "WM-1", "J-1");
        let columns = to_sheet_columns(&record_columns()[..3]);
        let sheet = project_rows(&[&row], &columns);
        assert_eq!(sheet.len(), 1);
        // The id is the key: drawing/joint alone repeat across sheets.
        assert_eq!(sheet[0].key(), "7");
        assert_eq!(sheet[0].text("WeldMapDrawingNo"), "WM-1");
        assert_eq!(sheet[0].text("JointNo"), "J-1");
        // A column the sheet does not show is not projected.
        assert_eq!(sheet[0].text("Spool"), "");
    }

    #[test]
    fn the_shared_selection_rules_walk_runtime_weld_map_columns() {
        use crate::grid::{self, CellRef};

        let first = weld_map_row(1, "WM-1", "J-1");
        let second = weld_map_row(2, "WM-1", "J-2");
        let columns = to_sheet_columns(&record_columns());
        let sheet = project_rows(&[&first, &second], &columns);

        let start = grid::active_at(&sheet, &columns, 0, 1, false).expect("first row, joint");
        assert_eq!(start.row, "1");
        assert_eq!(start.key, "JointNo");
        let down = grid::move_selection(&sheet, &columns, &start, 1, 0).expect("second row");
        assert_eq!(down.row, "2");
        let right = grid::move_selection(&sheet, &columns, &start, 0, 1).expect("next column");
        assert_eq!(right.key, "WPSNo");

        let bounds = grid::selection_bounds(
            &CellRef {
                row: start.row.clone(),
                key: start.key.clone(),
            },
            &down,
            &sheet,
            &columns,
        )
        .expect("a two-row range");
        assert_eq!(grid::selection_tsv(&sheet, &columns, bounds), "J-1\nJ-2\n");
    }
}
