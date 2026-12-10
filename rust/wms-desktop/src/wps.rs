//! The WPS register as one flat sheet: one line per revision, every field of
//! the document as a column, cells edited in place through the outbox.

mod actions;
mod dialogs;
mod model;
#[cfg(test)]
mod tests;

use std::sync::Arc;

use dioxus::prelude::*;
use wms_api::WmsApi;
use wms_contract::PagedResult;
use wms_contract::wps::WpsListRow;
use wms_storage::SqliteStore;

use crate::files::ExportFolder;
use crate::grid::{
    self, ActiveCell, CellRef, FlatSheetOptions, GridColumn, GridWrite, SheetState,
    render_flat_sheet,
};
use crate::ui::{EmptyState, PageHead, Pill, SkeletonRows};

use actions::{commit_active, commit_dirty};
use dialogs::{render_clone_dialog, render_create_dialog, render_row_menu};
use model::{COLUMNS, WpsRow, cell_editable, editable, status_tone};

#[component]
pub fn Wps(
    project_code: String,
    api: ReadSignal<Arc<WmsApi>>,
    store: ReadSignal<Arc<SqliteStore>>,
    #[props(!default)] on_error: EventHandler<String>,
    #[props(!default)] on_notice: EventHandler<String>,
    #[props(default)] on_pop_out: Option<EventHandler<()>>,
) -> Element {
    let mut rows = use_signal(Vec::<WpsRow>::new);
    let mut loading = use_signal(|| true);
    let mut reload = use_signal(|| 0u32);
    let mut sheet = SheetState::use_init();
    let saving = use_signal(|| false);
    let mut filter_q = use_signal(String::new);
    let mut filter_status = use_signal(String::new);
    let mut filter_process = use_signal(String::new);
    let mut filter_discipline = use_signal(String::new);
    let mut creating = use_signal(|| false);
    let mut new_wps_no = use_signal(String::new);
    let mut new_subcontractor = use_signal(String::new);
    let cloning = use_signal(|| None::<WpsRow>);
    let new_revision = use_signal(String::new);
    let new_title = use_signal(String::new);
    let mut menu_row = use_signal(|| None::<WpsRow>);
    let folder = use_signal(|| ExportFolder(None));
    let exporting = use_signal(|| false);
    let mut importing = use_signal(|| false);

    let load_code = project_code.clone();
    use_effect(move || {
        let _tick = reload();
        let code = load_code.clone();
        let client = api.read().clone();
        let local = store.read().clone();
        let filters = [
            ("q", filter_q()),
            ("status", filter_status()),
            ("process", filter_process()),
            ("discipline", filter_discipline()),
        ];
        spawn(async move {
            loading.set(true);
            let mut path = format!(
                "/api/v1/projects/{}/wps?page=1&pageSize=200",
                urlencoding::encode(&code)
            );
            for (key, value) in filters {
                if !value.trim().is_empty() {
                    path.push_str(&format!("&{key}={}", urlencoding::encode(value.trim())));
                }
            }
            let flat = match client
                .cached_get::<PagedResult<WpsListRow>>(local.as_ref(), &path)
                .await
            {
                Ok(read) => {
                    let mut flat = Vec::new();
                    for head in read.data.items {
                        match client.wps_document(head.id).await {
                            Ok(document) => {
                                let first = flat.len();
                                if document.revisions.is_empty() {
                                    flat.push(WpsRow::head_only(&document, true));
                                } else {
                                    for revision in &document.revisions {
                                        flat.push(WpsRow::from_document(&document, revision));
                                    }
                                    if let Some(row) = flat.get_mut(first) {
                                        row.head_first = true;
                                    }
                                }
                            }
                            Err(error) => on_error.call(error.to_string()),
                        }
                    }
                    flat
                }
                Err(error) => {
                    on_error.call(error.to_string());
                    Vec::new()
                }
            };
            rows.set(flat);
            loading.set(false);
        });
    });

    let write = GridWrite::new(
        api.read().clone(),
        store.read().clone(),
        project_code.clone(),
        on_error,
        on_notice,
        reload,
    );

    let kbd_code = project_code.clone();
    let keyboard = use_callback(move |event: KeyboardEvent| {
        let Some(cell) = (sheet.active)() else {
            return;
        };
        let make_write = || {
            GridWrite::new(
                api.read().clone(),
                store.read().clone(),
                kbd_code.clone(),
                on_error,
                on_notice,
                reload,
            )
        };
        if event.modifiers().ctrl() {
            if let Key::Character(text) = event.key()
                && text.eq_ignore_ascii_case("c")
                && !cell.editing
            {
                event.prevent_default();
                let corner = CellRef {
                    row: cell.row.clone(),
                    key: cell.key.clone(),
                };
                grid::copy_selection(&rows(), COLUMNS, &corner, &cell, on_error, on_notice);
            }
            return;
        }
        if event.modifiers().alt() || event.modifiers().meta() {
            return;
        }
        let all = rows();
        match event.key() {
            Key::Escape => sheet.clear_active(),
            Key::Enter => {
                event.prevent_default();
                if cell.editing {
                    commit_active(make_write(), sheet.active, sheet.draft, rows, saving);
                } else if editable(&cell.key) {
                    let text = cell.original.clone();
                    sheet.draft.set(text.clone());
                    sheet.active.set(Some(ActiveCell {
                        draft: text,
                        editing: true,
                        ..cell
                    }));
                }
            }
            Key::Tab => {
                event.prevent_default();
                let next = grid::tab_target(
                    &|key: &str| editable(key),
                    &all,
                    COLUMNS,
                    &cell,
                    !event.modifiers().shift(),
                );
                if cell.editing {
                    commit_active(make_write(), sheet.active, sheet.draft, rows, saving);
                }
                if let Some(next) = next {
                    sheet.active.set(Some(next));
                }
            }
            Key::ArrowDown if !cell.editing => {
                event.prevent_default();
                if let Some(next) = grid::move_selection(&all, COLUMNS, &cell, 1, 0) {
                    sheet.active.set(Some(next));
                }
            }
            Key::ArrowUp if !cell.editing => {
                event.prevent_default();
                if let Some(next) = grid::move_selection(&all, COLUMNS, &cell, -1, 0) {
                    sheet.active.set(Some(next));
                }
            }
            Key::ArrowLeft if !cell.editing => {
                event.prevent_default();
                if let Some(next) = grid::move_selection(&all, COLUMNS, &cell, 0, -1) {
                    sheet.active.set(Some(next));
                }
            }
            Key::ArrowRight if !cell.editing => {
                event.prevent_default();
                if let Some(next) = grid::move_selection(&all, COLUMNS, &cell, 0, 1) {
                    sheet.active.set(Some(next));
                }
            }
            Key::Home if !cell.editing => {
                event.prevent_default();
                if let Some(next) = grid::row_edge(&all, COLUMNS, &cell, false) {
                    sheet.active.set(Some(next));
                }
            }
            Key::End if !cell.editing => {
                event.prevent_default();
                if let Some(next) = grid::row_edge(&all, COLUMNS, &cell, true) {
                    sheet.active.set(Some(next));
                }
            }
            Key::Character(text)
                if !cell.editing
                    && editable(&cell.key)
                    && !text.is_empty()
                    && !text.chars().any(char::is_control) =>
            {
                event.prevent_default();
                sheet.draft.set(text.clone());
                sheet.active.set(Some(ActiveCell {
                    draft: text,
                    editing: true,
                    ..cell
                }));
            }
            _ => {}
        }
    });

    let blur_code = project_code.clone();
    let on_blur_commit = use_callback(move |(blur_row, blur_key): (String, String)| {
        let still_here =
            (sheet.active)().is_some_and(|cell| cell.row == blur_row && cell.key == blur_key);
        if still_here {
            commit_dirty(
                GridWrite::new(
                    api.read().clone(),
                    store.read().clone(),
                    blur_code.clone(),
                    on_error,
                    on_notice,
                    reload,
                ),
                sheet.active,
                sheet.draft,
                rows,
                saving,
            );
        }
    });

    let rows_now = rows();

    rsx! {
        div { class: "page",
            PageHead {
                title: "WPS".to_string(),
                sub: Some(format!(
                    "{project_code} · {} revision line(s) · edit any cell",
                    rows_now.len()
                )),
                on_pop_out,
                button {
                    class: "btn primary",
                    onclick: move |_| {
                        new_wps_no.set(String::new());
                        new_subcontractor.set(String::new());
                        creating.set(true);
                    },
                    "New WPS"
                }
                button {
                    class: "btn",
                    "aria-label": "Import .xlsx",
                    title: "Import the WPS workbook",
                    disabled: importing(),
                    onclick: {
                        let client = api.read().clone();
                        let local = store.read().clone();
                        let code = project_code.clone();
                        move |_| {
                            if importing() {
                                return;
                            }
                            let Some(picked) = rfd::FileDialog::new()
                                .add_filter("Excel workbook", &["xlsx"])
                                .set_title("Import the WPS workbook")
                                .pick_file()
                            else {
                                return;
                            };
                            let client = client.clone();
                            let local = local.clone();
                            let code = code.clone();
                            importing.set(true);
                            spawn(async move {
                                match std::fs::read(&picked) {
                                    Ok(bytes) => {
                                        let name = crate::files::import_file_name(&picked);
                                        let path = format!(
                                            "/api/v1/projects/{}/wps:import",
                                            urlencoding::encode(&code)
                                        );
                                        match client.import_file(local.as_ref(), &path, &name, bytes).await {
                                            Ok(report) => {
                                                on_notice.call(format!(
                                                    "Imported {} WPS row(s): {} created, {} updated.",
                                                    report.row_count, report.created, report.updated
                                                ));
                                                reload += 1;
                                            }
                                            Err(error) => on_error.call(error.to_string()),
                                        }
                                    }
                                    Err(error) => on_error.call(format!(
                                        "The workbook could not be read: {error}"
                                    )),
                                }
                                importing.set(false);
                            });
                        }
                    },
                    crate::ui::Icon { name: "download".to_string() }
                }
                button {
                    class: "btn",
                    "aria-label": "Export .xlsx",
                    title: "Export the WPS register to .xlsx",
                    disabled: exporting(),
                    onclick: {
                        let client = api.read().clone();
                        let path = format!(
                            "/api/v1/projects/{}/wps:export",
                            urlencoding::encode(&project_code)
                        );
                        move |_| crate::files::save_download(
                            client.clone(),
                            path.clone(),
                            folder,
                            exporting,
                            on_notice,
                            on_error,
                        )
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
            }

            div { class: "toolbar",
                input {
                    class: "inp",
                    placeholder: "Search WPS, Rev, subcontractor",
                    value: filter_q(),
                    oninput: move |event| filter_q.set(event.value()),
                }
                crate::ui::Select {
                    value: filter_status(),
                    options: vec![
                        (String::new(), "Any status".to_string()),
                        ("Draft".to_string(), "Draft".to_string()),
                        ("Approved".to_string(), "Approved".to_string()),
                        ("Obsolete".to_string(), "Obsolete".to_string()),
                    ],
                    on_change: move |value| filter_status.set(value),
                }
                input {
                    class: "inp",
                    placeholder: "Process",
                    value: filter_process(),
                    oninput: move |event| filter_process.set(event.value()),
                }
                input {
                    class: "inp",
                    placeholder: "Discipline",
                    value: filter_discipline(),
                    oninput: move |event| filter_discipline.set(event.value()),
                }
                button {
                    class: "btn",
                    onclick: move |_| {
                        filter_q.set(String::new());
                        filter_status.set(String::new());
                        filter_process.set(String::new());
                        filter_discipline.set(String::new());
                    },
                    "Clear"
                }
            }

            if loading() {
                div { class: "card", SkeletonRows { rows: 6 } }
            } else if rows_now.is_empty() {
                div { class: "card",
                    EmptyState {
                        title: "No WPS yet".to_string(),
                        detail: Some("Add a WPS or import a workbook.".to_string()),
                    }
                }
            } else {
                div { class: "card dc-grid-card",
                    {
                        render_flat_sheet(FlatSheetOptions {
                            rows: &rows_now,
                            columns: COLUMNS,
                            table_class: "tbl data-control-table wps-grid",
                            state: sheet,
                            is_editable: &|row, col| cell_editable(row, col.key),
                            render_custom_cell: Some(&|row, col| {
                                if col.key != "status" {
                                    return None;
                                }
                                let style = col.width_style(false, false);
                                let col_key = col.key;
                                Some(rsx! {
                                    td { key: "{col_key}", class: "wps-td", style: "{style}",
                                        div { class: "dc-cell ro", role: "gridcell",
                                            Pill {
                                                tone: status_tone(&row.status).to_string(),
                                                label: row.status.clone(),
                                            }
                                        }
                                    }
                                })
                            }),
                            trailing_head: Some("Actions"),
                            render_trailing_cell: Some(&|row: &WpsRow| {
                                let row_for_menu = row.clone();
                                rsx! {
                                    td { class: "action-cell",
                                        button {
                                            class: "btn sm",
                                            title: "Actions for this line",
                                            onclick: move |_| menu_row.set(Some(row_for_menu.clone())),
                                            "…"
                                        }
                                    }
                                }
                            }),
                            on_keydown: keyboard,
                            on_blur_commit: Some(on_blur_commit),
                        })
                    }
                }
            }

            if let Some(row) = menu_row() {
                { render_row_menu(row, write.clone(), saving, menu_row, cloning, new_revision, new_title) }
            }
            if creating() {
                { render_create_dialog(write.clone(), saving, creating, new_wps_no, new_subcontractor) }
            }
            if let Some(row) = cloning() {
                { render_clone_dialog(row, write.clone(), saving, cloning, new_revision, new_title) }
            }
        }
    }
}
