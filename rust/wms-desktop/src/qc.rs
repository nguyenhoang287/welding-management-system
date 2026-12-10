//! QC evidence screen: inspection attempts, defects, repairs, job approval,
//! and spool holds. Both tabular registers run on the shared `crate::grid`
//! split-pane spreadsheet engine.

mod forms;
mod io;
mod panels;
mod rows;
#[cfg(test)]
mod tests;

use std::sync::Arc;

use dioxus::prelude::*;
use wms_api::WmsApi;
use wms_contract::qc::{
    DefectDto, HoldDto, InspectionDto, JointQcSummaryDto, ReleaseHoldRequest, SetHoldRequest,
};
use wms_storage::SqliteStore;

use crate::grid::{
    self, SheetState, SplitSheetOptions, handle_readonly_keydown, render_split_sheet,
};
use crate::qc_pending::PendingQcWrite;

use forms::{
    AttemptForm, InspectionFormState, JobFormState, QcCtx, RepairFormState,
    render_import_and_new_inspection,
};
use io::{TransferState, enqueue, fetch_page, nonempty};
use panels::{render_job_approval_card, render_selected_attempt_card};
use rows::{
    HOLD_SHEET_COLUMNS, HoldSheetRow, INSPECTION_SHEET_COLUMNS, InspectionSheetRow, QC_PAGE_SIZE,
    QC_REPORT_FORMATS, hold_frozen, hold_key, hold_sheet_rows, inspection_frozen, inspection_key,
    inspection_sheet_rows, last_page, render_release_cell,
};

#[component]
pub fn Quality(
    project_code: String,
    api: ReadSignal<Arc<WmsApi>>,
    store: ReadSignal<Arc<SqliteStore>>,
    #[props(!default)] user_id: i64,
    #[props(!default)] on_error: EventHandler<String>,
    #[props(default)] on_notice: EventHandler<String>,
    #[props(default)] on_pop_out: Option<EventHandler<()>>,
) -> Element {
    let mut inspections = use_signal(Vec::<InspectionDto>::new);
    let mut inspection_total = use_signal(|| 0i32);
    let mut inspection_page = use_signal(|| 1i32);
    let mut defects = use_signal(Vec::<DefectDto>::new);
    let mut holds = use_signal(Vec::<HoldDto>::new);
    let mut hold_total = use_signal(|| 0i32);
    let mut hold_page = use_signal(|| 1i32);
    let mut inspections_offline = use_signal(|| false);
    let mut holds_offline = use_signal(|| false);
    let mut summary = use_signal(|| None::<JointQcSummaryDto>);
    let mut evidence_for = use_signal(|| None::<i64>);
    let mut hold_spool = use_signal(String::new);
    let mut hold_reason = use_signal(String::new);
    let mut report_format = use_signal(|| "xlsx".to_string());
    let transfer = TransferState {
        busy: use_signal(|| false),
        export_folder: use_signal(crate::files::ExportFolder::default),
    };
    let mut transferring = transfer.busy;
    let export_folder = transfer.export_folder;
    let mut reload = use_signal(|| 0u32);
    let project = use_signal(|| project_code.clone());

    let mut attempt_form = AttemptForm::use_init();
    let inspection_form = InspectionFormState::use_init();
    let repair_form = RepairFormState::use_init();
    let job_form = JobFormState::use_init();

    let inspection_sheet = SheetState::use_init();
    let hold_sheet = SheetState::use_init();

    let ctx = QcCtx {
        project,
        api,
        store,
        user_id,
        transfer,
        report_format,
        reload,
        on_error,
        on_notice,
    };

    let api_value = api.read().clone();
    let store_value = store.read().clone();

    let loader_api = api_value.clone();
    let loader_store = store_value.clone();
    let loader_project = project();
    use_effect(move || {
        let _tick = reload();
        let page_no = inspection_page();
        let api = loader_api.clone();
        let store = loader_store.clone();
        let project = loader_project.clone();
        spawn(async move {
            let base = format!(
                "/api/v1/projects/{}/qc/inspections",
                urlencoding::encode(&project)
            );
            let query = format!("page={page_no}&pageSize={QC_PAGE_SIZE}");
            match fetch_page::<InspectionDto>(&api, store.as_ref(), &base, &query).await {
                Ok((page, cached)) => {
                    inspections_offline.set(cached);
                    inspection_total.set(page.total);
                    inspections.set(page.items);
                    let last = last_page(page.total);
                    if page_no > last {
                        inspection_page.set(last);
                    }
                }
                Err(error) if error.is_offline() => {
                    inspections_offline.set(true);
                    on_error.call(format!(
                        "Offline — no cached QC page on this computer. {error}"
                    ));
                }
                Err(error) => {
                    inspections_offline.set(false);
                    on_error.call(error.to_string());
                }
            }
        });
    });

    let loader_api = api_value.clone();
    let loader_store = store_value.clone();
    let loader_project = project();
    use_effect(move || {
        let _tick = reload();
        let page_no = hold_page();
        let api = loader_api.clone();
        let store = loader_store.clone();
        let project = loader_project.clone();
        spawn(async move {
            let base = format!(
                "/api/v1/projects/{}/qc/holds",
                urlencoding::encode(&project)
            );
            let query = format!("page={page_no}&pageSize={QC_PAGE_SIZE}");
            match fetch_page::<HoldDto>(&api, store.as_ref(), &base, &query).await {
                Ok((page, cached)) => {
                    holds_offline.set(cached);
                    hold_total.set(page.total);
                    holds.set(page.items);
                    let last = last_page(page.total);
                    if page_no > last {
                        hold_page.set(last);
                    }
                }
                Err(error) if error.is_offline() => {
                    holds_offline.set(true);
                    on_error.call(format!(
                        "Offline — no cached hold page on this computer. {error}"
                    ));
                }
                Err(error) => {
                    holds_offline.set(false);
                    on_error.call(error.to_string());
                }
            }
        });
    });

    let effect_project = project();
    let effect_api = api_value.clone();
    use_effect(move || {
        let project = effect_project.clone();
        let selection = (attempt_form.selected)();
        let row =
            selection.and_then(|id| inspections.read().iter().find(|row| row.id == id).cloned());
        let Some(row) = row else {
            if evidence_for.peek().is_some() {
                defects.set(Vec::new());
                summary.set(None);
                evidence_for.set(None);
            }
            return;
        };
        if evidence_for.peek().as_ref() != Some(&row.id) {
            defects.set(Vec::new());
            summary.set(None);
            evidence_for.set(Some(row.id));
        }
        let api = effect_api.clone();
        spawn(async move {
            match api.qc_defects(&project, row.id).await {
                Ok(rows) => {
                    if attempt_form.selected.peek().as_ref() == Some(&row.id) {
                        defects.set(rows);
                    }
                }
                Err(error) => on_error.call(error.to_string()),
            }
            match api
                .joint_qc_summary(&project, &row.weld_map_drawing_no, &row.joint_no)
                .await
            {
                Ok(value) => {
                    if attempt_form.selected.peek().as_ref() == Some(&row.id) {
                        summary.set(Some(value));
                    }
                }
                Err(error) => on_error.call(error.to_string()),
            }
        });
    });

    let inspection_rows = use_memo(move || inspection_sheet_rows(&inspections.read()));
    let hold_rows = use_memo(move || hold_sheet_rows(&holds.read(), user_id));

    inspection_sheet.use_sync_selection(move |id| {
        inspections
            .read()
            .iter()
            .any(|row| inspection_key(row.id) == id)
    });
    hold_sheet.use_sync_selection(move |id| holds.read().iter().any(|row| hold_key(row.id) == id));

    let inspection_window = inspection_sheet.use_row_window(move || inspections.read().len());
    let hold_window = hold_sheet.use_row_window(move || holds.read().len());

    let inspection_rows_now = inspection_rows();
    let hold_rows_now = hold_rows();
    let inspection_active_now = (inspection_sheet.active)();
    let hold_active_now = (hold_sheet.active)();
    let inspection_win = inspection_sheet.window_for(
        inspection_window(),
        &inspection_rows_now,
        inspection_active_now.as_ref(),
    );
    let hold_win = hold_sheet.window_for(hold_window(), &hold_rows_now, hold_active_now.as_ref());

    let hold_selectable = &HOLD_SHEET_COLUMNS[..HOLD_SHEET_COLUMNS.len() - 1];

    let inspection_keyboard = use_callback(move |event: KeyboardEvent| {
        let rows = inspection_rows();
        handle_readonly_keydown(
            event,
            inspection_sheet,
            &rows,
            &INSPECTION_SHEET_COLUMNS,
            on_error,
            on_notice,
            |cell| {
                if let Some(row) = rows.iter().find(|row| grid::row_key(row) == cell.row) {
                    attempt_form.select(row);
                }
            },
        );
    });

    let hold_keyboard = use_callback(move |event: KeyboardEvent| {
        let rows = hold_rows();
        // Enter never releases a hold: the explicit Release button is the only
        // write path so a keystroke cannot close a hold.
        handle_readonly_keydown(
            event,
            hold_sheet,
            &rows,
            hold_selectable,
            on_error,
            on_notice,
            |_| {},
        );
    });

    let on_inspection_double_click = use_callback(move |row: InspectionSheetRow| {
        attempt_form.select(&row);
    });

    let release_hold = use_callback(move |row_key: String| {
        let Some(hold_id) = holds
            .read()
            .iter()
            .find(|hold| hold_key(hold.id) == row_key)
            .map(|hold| hold.id)
        else {
            return;
        };
        let request = ReleaseHoldRequest {
            hold_id,
            reason: Some("Released from the desktop".into()),
        };
        enqueue(
            api.read().clone(),
            store.read().clone(),
            PendingQcWrite::release(project(), request),
            on_error,
            reload,
        );
    });

    let selected_row = inspections
        .read()
        .iter()
        .find(|row| Some(row.id) == (attempt_form.selected)())
        .cloned();
    let defect_list = defects.read().clone();
    let summary_value = summary();
    let inspection_shown = inspection_rows_now.len();
    let inspection_page_no = inspection_page();
    let inspection_count = inspection_total();
    let hold_shown = hold_rows_now.len();
    let hold_page_no = hold_page();
    let hold_count = hold_total();

    rsx! {
        div { class: "page",
            crate::ui::PageHead {
                title: "QC".to_string(),
                sub: Some(format!("{project_code} · inspections, defects, repairs and holds")),
                on_pop_out,
                button {
                    class: "btn",
                    "aria-label": "Refresh",
                    title: "Refresh",
                    onclick: move |_| reload += 1,
                    crate::ui::Icon { name: "refresh-cw".to_string() }
                }
                div { class: "field", style: "width: 110px", title: "Report format",
                    crate::ui::Select {
                        value: report_format(),
                        options: QC_REPORT_FORMATS
                            .iter()
                            .map(|format| (format.to_string(), format.to_uppercase()))
                            .collect(),
                        on_change: move |next: String| report_format.set(next),
                    }
                }
                button {
                    class: "btn primary",
                    disabled: transferring(),
                    onclick: move |_| {
                        if transferring() {
                            return;
                        }
                        transferring.set(true);
                        let path = format!(
                            "/api/v1/projects/{}/qc/report?format={}",
                            urlencoding::encode(&project()),
                            urlencoding::encode(&report_format())
                        );
                        crate::files::save_download(
                            api.read().clone(),
                            path,
                            export_folder,
                            transferring,
                            on_notice,
                            on_error,
                        );
                    },
                    if transferring() { "Exporting…" } else { "Download QC report ({report_format().to_uppercase()})" }
                }
            }

            if inspections_offline() || holds_offline() {
                div { class: "banner", role: "status",
                    span { class: "dot", "aria-hidden": "true" }
                    span { "No server connection: this is the last QC page read on this computer." }
                    span { class: "spacer" }
                    button { class: "btn ghost sm", onclick: move |_| reload += 1, "Try again" }
                }
            }

            if let Some(value) = summary_value {
                div { class: "banner blocked", role: "status",
                    span { class: "dot", "aria-hidden": "true" }
                    span { "{value.weld_map_drawing_no}/{value.joint_no}" }
                    span { if value.complete { "QC complete" } else { "QC incomplete" } }
                    span { class: "spacer" }
                    span {
                        if value.has_unresolved_reject_or_repair {
                            "Unresolved rejection or repair"
                        } else {
                            "No unresolved rejection or repair"
                        }
                    }
                    if value.methods.iter().any(|method| method.pending) {
                        span { "Awaiting a result" }
                    }
                    span { "Open holds: {value.open_hold_count}" }
                }
            }

            { render_import_and_new_inspection(ctx, attempt_form, inspection_form) }

            div { class: "card dc-grid-card",
                header {
                    h2 { "Inspection attempts" }
                    span { class: "hint", "Enter or double-click a row to select the attempt" }
                }
                {
                    render_split_sheet(SplitSheetOptions {
                        rows: &inspection_rows_now,
                        columns: &INSPECTION_SHEET_COLUMNS,
                        selectable_len: INSPECTION_SHEET_COLUMNS.len(),
                        state: inspection_sheet,
                        window: inspection_win,
                        is_frozen: &|column, _| inspection_frozen(column.key),
                        css_frozen_widths: false,
                        is_editable: &|_, _| false,
                        readonly_tooltip_suffix: None,
                        mark_readonly_td: false,
                        mark_ro_cell: true,
                        cell_tone: Some(&|row: &InspectionSheetRow, col| row.tone(col.key)),
                        render_head: None,
                        render_custom_cell: None,
                        on_keydown: inspection_keyboard,
                        on_row_double_click: Some(on_inspection_double_click),
                        on_blur_commit: None,
                    })
                }
                div { class: "filters", style: "justify-content:space-between;align-items:center;padding:8px 12px",
                    span { class: "page-sub",
                        "Showing {inspection_shown} of {inspection_count} inspections · page {inspection_page_no}"
                        if inspection_count > QC_PAGE_SIZE {
                            " · older attempts are on the next page"
                        }
                    }
                    div { class: "filters",
                        button {
                            class: "btn sm",
                            disabled: inspection_page_no <= 1,
                            onclick: move |_| {
                                inspection_sheet.clear_selection();
                                inspection_page -= 1;
                            },
                            "Previous"
                        }
                        button {
                            class: "btn sm",
                            disabled: inspection_page_no * QC_PAGE_SIZE >= inspection_count,
                            onclick: move |_| {
                                inspection_sheet.clear_selection();
                                inspection_page += 1;
                            },
                            "Next"
                        }
                    }
                }
            }

            if let Some(row) = selected_row.clone() {
                { render_selected_attempt_card(ctx, row, defect_list, attempt_form, inspection_form, repair_form) }
            }

            { render_job_approval_card(ctx, selected_row, job_form) }

            div { class: "card dc-grid-card",
                header {
                    h2 { "Hold events" }
                    span { class: "hint", "A hold stops work on a spool until somebody releases it" }
                }
                div { class: "card-body", style: "display:flex;flex-direction:column;gap:8px",
                    div { class: "filters",
                        input {
                            class: "inp",
                            placeholder: "Spool code",
                            value: "{hold_spool}",
                            oninput: move |e| hold_spool.set(e.value()),
                        }
                        input {
                            class: "inp",
                            placeholder: "Reason",
                            value: "{hold_reason}",
                            oninput: move |e| hold_reason.set(e.value()),
                        }
                        button {
                            class: "btn danger",
                            onclick: move |_| {
                                let request = SetHoldRequest {
                                    target_type: "Spool".into(),
                                    spool_code: nonempty(&hold_spool()),
                                    weld_map_drawing_no: None,
                                    joint_no: None,
                                    reason: hold_reason().trim().into(),
                                };
                                enqueue(
                                    api.read().clone(),
                                    store.read().clone(),
                                    PendingQcWrite::hold(project(), request),
                                    on_error,
                                    reload,
                                );
                            },
                            "Set spool hold"
                        }
                    }
                    {
                        render_split_sheet(SplitSheetOptions {
                            rows: &hold_rows_now,
                            columns: &HOLD_SHEET_COLUMNS,
                            selectable_len: HOLD_SHEET_COLUMNS.len() - 1,
                            state: hold_sheet,
                            window: hold_win,
                            is_frozen: &|column, _| hold_frozen(column.key),
                            css_frozen_widths: false,
                            is_editable: &|_, _| false,
                            readonly_tooltip_suffix: None,
                            mark_readonly_td: false,
                            mark_ro_cell: true,
                            cell_tone: Some(&|row: &HoldSheetRow, col| row.tone(col.key)),
                            render_head: None,
                            render_custom_cell: Some(&|row: &HoldSheetRow, col| {
                                (col.key == "release")
                                    .then(|| render_release_cell(row, *col, release_hold))
                            }),
                            on_keydown: hold_keyboard,
                            on_row_double_click: None,
                            on_blur_commit: None,
                        })
                    }
                    div { class: "filters", style: "justify-content:space-between;align-items:center;padding:8px 12px",
                        span { class: "page-sub",
                            "Showing {hold_shown} of {hold_count} hold events · page {hold_page_no}"
                            if hold_count > QC_PAGE_SIZE {
                                " · older events are on the next page"
                            }
                        }
                        div { class: "filters",
                            button {
                                class: "btn sm",
                                disabled: hold_page_no <= 1,
                                onclick: move |_| {
                                    hold_sheet.clear_selection();
                                    hold_page -= 1;
                                },
                                "Previous"
                            }
                            button {
                                class: "btn sm",
                                disabled: hold_page_no * QC_PAGE_SIZE >= hold_count,
                                onclick: move |_| {
                                    hold_sheet.clear_selection();
                                    hold_page += 1;
                                },
                                "Next"
                            }
                        }
                    }
                }
            }
        }
    }
}
