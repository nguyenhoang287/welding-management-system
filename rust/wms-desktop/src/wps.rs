//! The WPS register as one flat sheet: one line per revision, every field of
//! the document as a column, cells edited in place.
//!
//! <para>This replaces the old list + detail panel + editor cards. A WPS is
//! reference data that QC Data Control and the weld map are read against, so
//! the whole document belongs in one table the way Data Control shows a joint.
//! The head (the WPS number) and its revisions share a line: a WPS with three
//! revisions is three lines.</para>
//!
//! <para>Every write goes through the outbox, like the other registers: a cell
//! typed during a network drop reaches the server later, exactly once. A cell
//! belongs to the head (the WPS number, the subcontractor) or to the revision
//! (everything else), and the commit sends it to the matching endpoint.</para>

use std::collections::BTreeMap;
use std::sync::Arc;

use chrono::NaiveDate;
use dioxus::prelude::*;
use wms_api::WmsApi;
use wms_contract::PagedResult;
use wms_contract::wps::{
    CreateWpsDocumentRequest, CreateWpsRevisionRequest, UpdateWpsDocumentRequest,
    UpdateWpsRevisionRequest, WpsDocumentDto, WpsListRow, WpsRevisionActionRequest, WpsRevisionDto,
    WpsRevisionFields,
};
use wms_storage::SqliteStore;
use wms_sync::SyncStore;
use wms_sync::register_write::{PendingRegisterWrite, RegisterTarget};

use crate::files::ExportFolder;
use crate::grid::{self, ActiveCell, CellRef, GridWrite};
use crate::ui::{EmptyState, PageHead, Pill, SkeletonRows};

fn status_tone(status: &str) -> &'static str {
    match status {
        "Approved" => "ok",
        "Draft" => "warn",
        _ => "neutral",
    }
}

/// One line of the sheet: a revision and the head it hangs under. The head's
/// version and the revision's version travel with the row because the server
/// refuses a write that was decided against an older copy of either.
#[derive(Clone, PartialEq)]
struct WpsRow {
    document_id: i64,
    document_version: i32,
    wps_no: String,
    subcontractor: String,
    revision_id: i64,
    revision_version: i32,
    status: String,
    file_count: usize,
    /// The first line of this head: the only one that offers to delete it.
    head_first: bool,
    values: BTreeMap<&'static str, String>,
}

impl WpsRow {
    /// A head with no revision yet. It has to be a line of its own: otherwise a
    /// new WPS would vanish from the sheet until its first revision existed,
    /// and there would be nowhere to rename it or add that revision.
    fn head_only(document: &WpsDocumentDto, head_first: bool) -> Self {
        Self {
            document_id: document.id,
            document_version: document.version,
            wps_no: document.wps_no.clone(),
            subcontractor: document.subcontractor.clone().unwrap_or_default(),
            revision_id: 0,
            revision_version: 0,
            status: "No revision".to_string(),
            file_count: 0,
            head_first,
            values: BTreeMap::new(),
        }
    }

    fn from_document(document: &WpsDocumentDto, revision: &WpsRevisionDto) -> Self {
        let mut values = BTreeMap::new();
        values.insert("revision", revision.revision.clone());
        values.insert("title", revision.title.clone());
        for (key, value) in [
            ("discipline", revision.discipline.as_ref()),
            ("standardCode", revision.standard_code.as_ref()),
            ("process", revision.process.as_ref()),
            ("position", revision.position.as_ref()),
            ("jointType", revision.joint_type.as_ref()),
            ("baseMaterial", revision.base_material.as_ref()),
            ("pNo", revision.p_no.as_ref()),
            ("groupNo", revision.group_no.as_ref()),
            ("thicknessRange", revision.thickness_range.as_ref()),
            ("odRange", revision.od_range.as_ref()),
            ("backing", revision.backing.as_ref()),
            ("consumableRange", revision.consumable_range.as_ref()),
            ("preheat", revision.preheat.as_ref()),
            (
                "interpassTemperature",
                revision.interpass_temperature.as_ref(),
            ),
            ("pwht", revision.pwht.as_ref()),
            ("shieldingGas", revision.shielding_gas.as_ref()),
            ("issuer", revision.issuer.as_ref()),
            ("approver", revision.approver.as_ref()),
            ("notes", revision.notes.as_ref()),
        ] {
            values.insert(key, value.cloned().unwrap_or_default());
        }
        for (key, value) in [
            ("issuedDate", revision.issued_date),
            ("approvalDate", revision.approval_date),
            ("effectiveDate", revision.effective_date),
        ] {
            values.insert(key, value.map(|date| date.to_string()).unwrap_or_default());
        }
        Self {
            document_id: document.id,
            document_version: document.version,
            wps_no: document.wps_no.clone(),
            subcontractor: document.subcontractor.clone().unwrap_or_default(),
            revision_id: revision.id,
            revision_version: revision.version,
            status: revision.status.clone(),
            file_count: revision.files.len(),
            head_first: false,
            values,
        }
    }

    fn has_revision(&self) -> bool {
        self.revision_id != 0
    }

    /// Identifies the line: a cell belongs to one revision of one head.
    fn row_key(&self) -> String {
        format!("{}|{}", self.document_id, self.revision_id)
    }

    fn cell_text(&self, key: &str) -> String {
        match key {
            "wpsNo" => self.wps_no.clone(),
            "subcontractor" => self.subcontractor.clone(),
            "status" => self.status.clone(),
            "files" => self.file_count.to_string(),
            other => self.values.get(other).cloned().unwrap_or_default(),
        }
    }
}

/// The shared Excel rules read a row through this trait; the WPS register is a
/// sheet like the others, so it takes part in the same selection/copy rules.
impl grid::SheetRow for WpsRow {
    fn key(&self) -> String {
        self.row_key()
    }

    fn text(&self, column: &str) -> String {
        self.cell_text(column)
    }
}

/// One column of the sheet. `key` is the wire name of the field, so the commit
/// can name it in the request without a second table to keep in step.
struct Column {
    key: &'static str,
    header: &'static str,
    width: f64,
}

/// The shared navigation rules take any column with a key; this sheet's
/// catalogue is a local type because its widths are pixels, not Excel units.
impl grid::SheetColumn for Column {
    fn key(&self) -> &str {
        self.key
    }
}

const COLUMNS: &[Column] = &[
    Column {
        key: "wpsNo",
        header: "WPS",
        width: 130.0,
    },
    Column {
        key: "revision",
        header: "Rev",
        width: 70.0,
    },
    Column {
        key: "status",
        header: "Status",
        width: 110.0,
    },
    Column {
        key: "title",
        header: "Title",
        width: 200.0,
    },
    Column {
        key: "process",
        header: "Process",
        width: 130.0,
    },
    Column {
        key: "discipline",
        header: "Discipline",
        width: 110.0,
    },
    Column {
        key: "standardCode",
        header: "Standard",
        width: 120.0,
    },
    Column {
        key: "position",
        header: "Position",
        width: 90.0,
    },
    Column {
        key: "jointType",
        header: "Joint type",
        width: 110.0,
    },
    Column {
        key: "baseMaterial",
        header: "Base material",
        width: 150.0,
    },
    Column {
        key: "pNo",
        header: "P-No",
        width: 70.0,
    },
    Column {
        key: "groupNo",
        header: "Group No",
        width: 80.0,
    },
    Column {
        key: "thicknessRange",
        header: "Thickness",
        width: 110.0,
    },
    Column {
        key: "odRange",
        header: "OD range",
        width: 100.0,
    },
    Column {
        key: "backing",
        header: "Backing",
        width: 90.0,
    },
    Column {
        key: "consumableRange",
        header: "Consumable",
        width: 120.0,
    },
    Column {
        key: "preheat",
        header: "Preheat",
        width: 90.0,
    },
    Column {
        key: "interpassTemperature",
        header: "Interpass",
        width: 100.0,
    },
    Column {
        key: "pwht",
        header: "PWHT",
        width: 90.0,
    },
    Column {
        key: "shieldingGas",
        header: "Shielding gas",
        width: 120.0,
    },
    Column {
        key: "issuedDate",
        header: "Issued",
        width: 100.0,
    },
    Column {
        key: "approvalDate",
        header: "Approved",
        width: 100.0,
    },
    Column {
        key: "effectiveDate",
        header: "Effective",
        width: 100.0,
    },
    Column {
        key: "issuer",
        header: "Issuer",
        width: 110.0,
    },
    Column {
        key: "approver",
        header: "Approver",
        width: 110.0,
    },
    Column {
        key: "notes",
        header: "Remark",
        width: 180.0,
    },
    Column {
        key: "subcontractor",
        header: "Subcontractor",
        width: 120.0,
    },
    Column {
        key: "files",
        header: "Files",
        width: 60.0,
    },
];

/// Status and the file count are read-only: the first is moved by approve and
/// obsolete, the second by attaching a file, never by typing.
fn editable(key: &str) -> bool {
    !matches!(key, "status" | "files")
}

/// The revision fields one edited cell carries, by column key.
fn revision_fields(key: &str, value: &str) -> Result<WpsRevisionFields, String> {
    fn date(value: &str, label: &str) -> Result<Option<NaiveDate>, String> {
        let value = value.trim();
        if value.is_empty() {
            return Ok(None);
        }
        NaiveDate::parse_from_str(value, "%Y-%m-%d")
            .map(Some)
            .map_err(|_| format!("{label} must be a date (YYYY-MM-DD), got '{value}'."))
    }
    let text = Some(value.to_string());
    Ok(match key {
        "revision" => WpsRevisionFields {
            revision: text,
            ..Default::default()
        },
        "title" => WpsRevisionFields {
            title: text,
            ..Default::default()
        },
        "discipline" => WpsRevisionFields {
            discipline: text,
            ..Default::default()
        },
        "standardCode" => WpsRevisionFields {
            standard_code: text,
            ..Default::default()
        },
        "process" => WpsRevisionFields {
            process: text,
            ..Default::default()
        },
        "position" => WpsRevisionFields {
            position: text,
            ..Default::default()
        },
        "jointType" => WpsRevisionFields {
            joint_type: text,
            ..Default::default()
        },
        "baseMaterial" => WpsRevisionFields {
            base_material: text,
            ..Default::default()
        },
        "pNo" => WpsRevisionFields {
            p_no: text,
            ..Default::default()
        },
        "groupNo" => WpsRevisionFields {
            group_no: text,
            ..Default::default()
        },
        "thicknessRange" => WpsRevisionFields {
            thickness_range: text,
            ..Default::default()
        },
        "odRange" => WpsRevisionFields {
            od_range: text,
            ..Default::default()
        },
        "backing" => WpsRevisionFields {
            backing: text,
            ..Default::default()
        },
        "consumableRange" => WpsRevisionFields {
            consumable_range: text,
            ..Default::default()
        },
        "preheat" => WpsRevisionFields {
            preheat: text,
            ..Default::default()
        },
        "interpassTemperature" => WpsRevisionFields {
            interpass_temperature: text,
            ..Default::default()
        },
        "pwht" => WpsRevisionFields {
            pwht: text,
            ..Default::default()
        },
        "shieldingGas" => WpsRevisionFields {
            shielding_gas: text,
            ..Default::default()
        },
        "issuer" => WpsRevisionFields {
            issuer: text,
            ..Default::default()
        },
        "approver" => WpsRevisionFields {
            approver: text,
            ..Default::default()
        },
        "notes" => WpsRevisionFields {
            notes: text,
            ..Default::default()
        },
        "issuedDate" => WpsRevisionFields {
            issued_date: date(value, "Issued")?,
            ..Default::default()
        },
        "approvalDate" => WpsRevisionFields {
            approval_date: date(value, "Approved")?,
            ..Default::default()
        },
        "effectiveDate" => WpsRevisionFields {
            effective_date: date(value, "Effective")?,
            ..Default::default()
        },
        _ => return Err(format!("'{key}' is not a WPS field.")),
    })
}

/// Queue one WPS write, send it, and reload the sheet.
fn enqueue_write(
    write: GridWrite,
    request: Result<PendingRegisterWrite, serde_json::Error>,
    success: &'static str,
    saving: Signal<bool>,
) {
    let GridWrite {
        client,
        local,
        on_error,
        on_notice,
        mut reload,
        ..
    } = write;
    let mut saving = saving;
    spawn(async move {
        saving.set(true);
        match request {
            Ok(entry) => {
                let key = entry.resource_key.clone();
                if let Err(error) = local.enqueue(client.stamp_entry(entry.to_entry())).await {
                    on_error.call(error.to_string());
                } else if let Err(error) = client.drain_outbox(local.as_ref()).await {
                    on_error.call(error.to_string());
                } else {
                    // `drain_outbox` returns Ok even when the server refused the
                    // entry, so the queue is read back before any success is
                    // announced: a refusal must not be reported as "Saved".
                    let pending = local
                        .pending_by_keys(std::slice::from_ref(&key))
                        .await
                        .unwrap_or_default();
                    let keys = std::iter::once(key).collect();
                    match grid::queue_outcome(&pending, &keys) {
                        grid::QueueOutcome::Sent => on_notice.call(success.to_string()),
                        grid::QueueOutcome::Waiting => on_notice.call(format!(
                            "{success} It is saved on this computer and will be sent when the server is reachable."
                        )),
                        grid::QueueOutcome::Refused(message) => on_error.call(message),
                    }
                }
            }
            Err(error) => on_error.call(error.to_string()),
        }
        saving.set(false);
        reload += 1;
    });
}

/// The write one edited cell means: the head's own fields go to the document,
/// everything else is a revision field.
fn cell_request(
    row: &WpsRow,
    cell: &ActiveCell,
    project_code: &str,
) -> Result<PendingRegisterWrite, String> {
    match cell.key.as_str() {
        "wpsNo" | "subcontractor" => PendingRegisterWrite::update(
            RegisterTarget::Wps,
            Some(project_code),
            row.document_id,
            &UpdateWpsDocumentRequest {
                version: row.document_version,
                wps_no: (cell.key == "wpsNo").then(|| cell.draft.clone()),
                subcontractor: (cell.key == "subcontractor").then(|| cell.draft.clone()),
            },
        )
        .map_err(|error| error.to_string()),
        key => {
            let fields = revision_fields(key, &cell.draft)?;
            PendingRegisterWrite::update(
                RegisterTarget::WpsRevision,
                Some(project_code),
                row.revision_id,
                &UpdateWpsRevisionRequest {
                    version: row.revision_version,
                    fields,
                },
            )
            .map_err(|error| error.to_string())
        }
    }
}

/// Commit the cell the keyboard is on, if it changed anything, and drop the
/// selection: Enter and Tab finish the edit.
fn commit_active(
    write: GridWrite,
    active: Signal<Option<ActiveCell>>,
    draft: Signal<String>,
    rows: Signal<Vec<WpsRow>>,
    saving: Signal<bool>,
) {
    grid::fold_draft(active, draft);
    let Some(cell) = active() else { return };
    let mut active = active;
    active.set(None);
    commit_cell(write, &cell, rows, saving);
}

/// Commit the active cell's text but KEEP the selection. Blur uses this: the
/// input element is also recreated when an arrow or Tab moves the selection, and
/// clearing the cell there would throw away the cell the keyboard just moved to.
fn commit_dirty(
    write: GridWrite,
    active: Signal<Option<ActiveCell>>,
    draft: Signal<String>,
    rows: Signal<Vec<WpsRow>>,
    saving: Signal<bool>,
) {
    grid::fold_draft(active, draft);
    let Some(cell) = active() else { return };
    commit_cell(write, &cell, rows, saving);
}

fn commit_cell(
    write: GridWrite,
    cell: &ActiveCell,
    rows: Signal<Vec<WpsRow>>,
    saving: Signal<bool>,
) {
    if !cell.dirty() {
        return;
    }
    let Some(row) = rows().into_iter().find(|row| row.row_key() == cell.row) else {
        return;
    };
    let project_code = write.project_code.clone();
    match cell_request(&row, cell, &project_code) {
        Ok(request) => enqueue_write(write, Ok(request), "Saved.", saving),
        Err(message) => write.on_error.call(message),
    }
}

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
    let mut active = use_signal(|| None::<ActiveCell>);
    let mut draft = use_signal(String::new);
    let saving = use_signal(|| false);
    let mut filter_q = use_signal(String::new);
    let mut filter_status = use_signal(String::new);
    let mut filter_process = use_signal(String::new);
    let mut filter_discipline = use_signal(String::new);
    // The two small dialogs: a new head, and a new revision copied from a row.
    let mut creating = use_signal(|| false);
    let mut new_wps_no = use_signal(String::new);
    let mut new_subcontractor = use_signal(String::new);
    let mut cloning = use_signal(|| None::<WpsRow>);
    let mut new_revision = use_signal(String::new);
    let mut new_title = use_signal(String::new);
    // The line whose "…" menu is open. The menu is a fixed panel outside the
    // grid's scroll box, so it is never clipped by the table.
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
        // Read in the effect body, not inside the task: the read is what
        // subscribes this effect to the filters in the first place.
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
                    // One read per head: the list only carries the displayed
                    // revision, and the sheet shows every revision of it.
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

    let active_cell = active();
    let active_row = active_cell.as_ref().map(|cell| cell.row.clone());
    let active_key = active_cell.as_ref().map(|cell| cell.key.clone());

    rsx! {
        div { class: "page",
            PageHead {
                title: "WPS".to_string(),
                sub: Some(format!(
                    "{project_code} · {} revision line(s) · edit any cell",
                    rows().len()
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
            } else if rows().is_empty() {
                div { class: "card",
                    EmptyState {
                        title: "No WPS yet".to_string(),
                        detail: Some("Add a WPS or import a workbook.".to_string()),
                    }
                }
            } else {
                div { class: "card dc-grid-card",
                    div {
                        class: "dc-scroll",
                        tabindex: "0",
                        // Excel navigation over the sheet: arrows/Tab/Home/End
                        // move the selected cell, Ctrl+C copies the range, Enter
                        // opens a cell for typing or commits it, Escape drops it.
                        // Typing on a selected cell starts the edit with that text,
                        // exactly like Data Control.
                        onkeydown: {
                            let write = write.clone();
                            let mut active = active;
                            move |event: KeyboardEvent| {
                                let Some(cell) = active() else { return; };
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
                                        grid::copy_selection(
                                            &rows(),
                                            COLUMNS,
                                            &corner,
                                            &cell,
                                            on_error,
                                            on_notice,
                                        );
                                    }
                                    return;
                                }
                                if event.modifiers().alt() || event.modifiers().meta() {
                                    return;
                                }
                                match event.key() {
                                    Key::Escape => active.set(None),
                                    Key::Enter => {
                                        event.prevent_default();
                                        if cell.editing {
                                            commit_active(write.clone(), active, draft, rows, saving);
                                        } else if editable(&cell.key) {
                                            let text = cell.original.clone();
                                            draft.set(text.clone());
                                            active.set(Some(ActiveCell {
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
                                            &rows(),
                                            COLUMNS,
                                            &cell,
                                            !event.modifiers().shift(),
                                        );
                                        if cell.editing {
                                            commit_active(write.clone(), active, draft, rows, saving);
                                        }
                                        if let Some(next) = next {
                                            active.set(Some(next));
                                        }
                                    }
                                    Key::ArrowDown if !cell.editing => {
                                        event.prevent_default();
                                        if let Some(next) =
                                            grid::move_selection(&rows(), COLUMNS, &cell, 1, 0)
                                        {
                                            active.set(Some(next));
                                        }
                                    }
                                    Key::ArrowUp if !cell.editing => {
                                        event.prevent_default();
                                        if let Some(next) =
                                            grid::move_selection(&rows(), COLUMNS, &cell, -1, 0)
                                        {
                                            active.set(Some(next));
                                        }
                                    }
                                    Key::ArrowLeft if !cell.editing => {
                                        event.prevent_default();
                                        if let Some(next) =
                                            grid::move_selection(&rows(), COLUMNS, &cell, 0, -1)
                                        {
                                            active.set(Some(next));
                                        }
                                    }
                                    Key::ArrowRight if !cell.editing => {
                                        event.prevent_default();
                                        if let Some(next) =
                                            grid::move_selection(&rows(), COLUMNS, &cell, 0, 1)
                                        {
                                            active.set(Some(next));
                                        }
                                    }
                                    Key::Home if !cell.editing => {
                                        event.prevent_default();
                                        if let Some(row) =
                                            rows().iter().position(|row| row.row_key() == cell.row)
                                            && let Some(next) =
                                                grid::active_at(&rows(), COLUMNS, row, 0, false)
                                        {
                                            active.set(Some(next));
                                        }
                                    }
                                    Key::End if !cell.editing => {
                                        event.prevent_default();
                                        if let Some(row) =
                                            rows().iter().position(|row| row.row_key() == cell.row)
                                            && let Some(next) = grid::active_at(
                                                &rows(),
                                                COLUMNS,
                                                row,
                                                COLUMNS.len().saturating_sub(1),
                                                false,
                                            )
                                        {
                                            active.set(Some(next));
                                        }
                                    }
                                    Key::Character(text)
                                        if !cell.editing
                                            && editable(&cell.key)
                                            && !text.is_empty()
                                            && !text.chars().any(char::is_control) =>
                                    {
                                        event.prevent_default();
                                        draft.set(text.clone());
                                        active.set(Some(ActiveCell {
                                            draft: text,
                                            editing: true,
                                            ..cell
                                        }));
                                    }
                                    _ => {}
                                }
                            }
                        },
                        table { class: "tbl data-control-table wps-grid",
                            thead { tr {
                                for column in COLUMNS {
                                    th {
                                        key: "{column.key}",
                                        scope: "col",
                                        class: if active_key.as_deref() == Some(column.key) { "dc-active-col" } else { "" },
                                        style: "width:{column.width}px;min-width:{column.width}px;max-width:{column.width}px",
                                        "{column.header}"
                                    }
                                }
                                th { class: "action-head", "Actions" }
                            } }
                            tbody {
                                for row in rows() {
                                    {
                                        let row_key = row.row_key();
                                        let row_for_cells = row.clone();
                                        rsx! {
                                            tr {
                                                key: "{row_key}",
                                                class: if active_row.as_deref() == Some(row_key.as_str()) { "dc-active-row" } else { "" },
                                                for column in COLUMNS {
                                                    {
                                                        let key = column.key.to_string();
                                                        let value = row_for_cells.cell_text(column.key);
                                                        let is_active = active_cell
                                                            .as_ref()
                                                            .is_some_and(|cell| cell.row == row_key && cell.key == key);
                                                        let is_editing = is_active
                                                            && active_cell.as_ref().is_some_and(|cell| cell.editing);
                                                        let input_value = if is_editing {
                                                            active_cell.as_ref().map(|cell| cell.draft.clone()).unwrap_or_default()
                                                        } else {
                                                            value.clone()
                                                        };
                                                        let row_for_click = row_for_cells.clone();
                                                        let key_for_click = key.clone();
                                                        let value_for_click = value.clone();
                                                        // Without a revision only the head's own cells are editable.
                                                        let can_edit = editable(column.key)
                                                            && (row_for_cells.has_revision()
                                                                || matches!(column.key, "wpsNo" | "subcontractor"));
                                                        rsx! {
                                                            td {
                                                                key: "{key}",
                                                                class: "wps-td",
                                                                style: "width:{column.width}px;min-width:{column.width}px;max-width:{column.width}px",
                                                                if column.key == "status" {
                                                                    div { class: "dc-cell ro", role: "gridcell",
                                                                        Pill {
                                                                            tone: status_tone(&row_for_cells.status).to_string(),
                                                                            label: row_for_cells.status.clone(),
                                                                        }
                                                                    }
                                                                } else if is_active {
                                                                    grid::ActiveCellInput {
                                                                        value: input_value,
                                                                        can_edit,
                                                                        editing: is_editing,
                                                                        title: value.clone(),
                                                                        draft,
                                                                        on_click: move |_| {
                                                                            if !can_edit {
                                                                                return;
                                                                            }
                                                                            if let Some(cell) = active.write().as_mut() {
                                                                                cell.editing = true;
                                                                            }
                                                                        },
                                                                        on_input: move |typed: String| {
                                                                            if !can_edit {
                                                                                return;
                                                                            }
                                                                            draft.set(typed);
                                                                            if let Some(cell) = active.write().as_mut() {
                                                                                cell.editing = true;
                                                                            }
                                                                        },
                                                                        on_blur: {
                                                                            let write = write.clone();
                                                                            // The input also unmounts when an arrow or Tab moves the
                                                                            // selection: that blur is not a commit of the cell the
                                                                            // keyboard just moved to, so only the cell that is STILL
                                                                            // active may commit here.
                                                                            let row_of_input = row_key.clone();
                                                                            let key_of_input = key.clone();
                                                                            move |_| {
                                                                                let still_here = active().is_some_and(|cell| {
                                                                                    cell.row == row_of_input && cell.key == key_of_input
                                                                                });
                                                                                if still_here {
                                                                                    commit_dirty(write.clone(), active, draft, rows, saving);
                                                                                }
                                                                            }
                                                                        },
                                                                    }
                                                                } else {
                                                                    div {
                                                                        class: if can_edit { "dc-cell editable" } else { "dc-cell ro" },
                                                                        role: "gridcell",
                                                                        tabindex: "-1",
                                                                        // A click SELECTS the cell; a second click (or Enter, or
                                                                        // typing) opens it for editing, like Data Control.
                                                                        onclick: move |_| {
                                                                            active.set(Some(ActiveCell {
                                                                                row: row_for_click.row_key(),
                                                                                key: key_for_click.clone(),
                                                                                draft: value_for_click.clone(),
                                                                                original: value_for_click.clone(),
                                                                                editing: false,
                                                                            }));
                                                                            draft.set(value_for_click.clone());
                                                                        },
                                                                        "{value}"
                                                                    }
                                                                }
                                                            }
                                                        }
                                                    }
                                                }
                                                td { class: "action-cell",
                                                    button {
                                                        class: "btn sm",
                                                        title: "Actions for this line",
                                                        onclick: {
                                                            let row = row_for_cells.clone();
                                                            move |_| menu_row.set(Some(row.clone()))
                                                        },
                                                        "…"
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

            // Everything a line can do, in one place, outside the table: the
            // grid keeps a single "…" per row instead of a strip of buttons
            // that covered the columns under it.
            if let Some(row) = menu_row() {
                div { class: "dc-picker-panel",
                    div { class: "dc-picker-head",
                        strong {
                            "{row.wps_no} · Rev "
                            {row.values.get("revision").cloned().unwrap_or_default()}
                        }
                        button { class: "btn sm", onclick: move |_| menu_row.set(None), "Close" }
                    }
                    div { style: "display:flex;flex-direction:column;gap:6px",
                        if row.has_revision() {
                            if row.status == "Draft" {
                                button {
                                    class: "btn",
                                    disabled: saving(),
                                    onclick: {
                                        let write = write.clone();
                                        let row = row.clone();
                                        move |_| {
                                            menu_row.set(None);
                                            enqueue_write(
                                                write.clone(),
                                                PendingRegisterWrite::action(
                                                    RegisterTarget::WpsRevision,
                                                    Some(&write.project_code),
                                                    row.revision_id,
                                                    "approve",
                                                    &WpsRevisionActionRequest { version: row.revision_version },
                                                ),
                                                "Approved.",
                                                saving,
                                            )
                                        }
                                    },
                                    "Approve revision"
                                }
                            } else if row.status == "Approved" {
                                button {
                                    class: "btn",
                                    disabled: saving(),
                                    onclick: {
                                        let write = write.clone();
                                        let row = row.clone();
                                        move |_| {
                                            menu_row.set(None);
                                            enqueue_write(
                                                write.clone(),
                                                PendingRegisterWrite::action(
                                                    RegisterTarget::WpsRevision,
                                                    Some(&write.project_code),
                                                    row.revision_id,
                                                    "obsolete",
                                                    &WpsRevisionActionRequest { version: row.revision_version },
                                                ),
                                                "Obsoleted.",
                                                saving,
                                            )
                                        }
                                    },
                                    "Obsolete revision"
                                }
                            } else {
                                button {
                                    class: "btn",
                                    disabled: saving(),
                                    onclick: {
                                        let write = write.clone();
                                        let row = row.clone();
                                        move |_| {
                                            menu_row.set(None);
                                            enqueue_write(
                                                write.clone(),
                                                PendingRegisterWrite::delete(
                                                    RegisterTarget::WpsRevision,
                                                    Some(&write.project_code),
                                                    row.revision_id,
                                                    row.revision_version,
                                                ),
                                                "Deleted.",
                                                saving,
                                            )
                                        }
                                    },
                                    "Delete revision"
                                }
                            }
                        }
                        button {
                            class: "btn",
                            onclick: {
                                let row = row.clone();
                                move |_| {
                                    menu_row.set(None);
                                    new_revision.set(String::new());
                                    new_title.set(row.values.get("title").cloned().unwrap_or_default());
                                    cloning.set(Some(row.clone()));
                                }
                            },
                            "New revision from this line"
                        }
                        if row.head_first {
                            button {
                                class: "btn danger",
                                disabled: saving(),
                                onclick: {
                                    let write = write.clone();
                                    let row = row.clone();
                                    move |_| {
                                        menu_row.set(None);
                                        enqueue_write(
                                            write.clone(),
                                            PendingRegisterWrite::delete(
                                                RegisterTarget::Wps,
                                                Some(&write.project_code),
                                                row.document_id,
                                                row.document_version,
                                            ),
                                            "WPS deleted.",
                                            saving,
                                        )
                                    }
                                },
                                "Delete this WPS"
                            }
                        }
                    }
                }
            }

            if creating() {
                div {
                    class: "scrim",
                    onclick: move |_| creating.set(false),
                    div { class: "dialog", onclick: move |event| event.stop_propagation(),
                        header { h2 { "New WPS" } }
                        div { class: "dialog-body",
                            div { class: "field",
                                label { "WPS number *" }
                                input {
                                    class: "inp",
                                    value: new_wps_no(),
                                    oninput: move |event| new_wps_no.set(event.value()),
                                }
                            }
                            div { class: "field",
                                label { "Subcontractor" }
                                input {
                                    class: "inp",
                                    value: new_subcontractor(),
                                    oninput: move |event| new_subcontractor.set(event.value()),
                                }
                            }
                        }
                        div { class: "dialog-actions",
                            button { class: "btn", onclick: move |_| creating.set(false), "Cancel" }
                            button {
                                class: "btn primary",
                                disabled: new_wps_no().trim().is_empty() || saving(),
                                onclick: {
                                    let write = write.clone();
                                    move |_| {
                                        let subcontractor = new_subcontractor().trim().to_string();
                                        enqueue_write(
                                            write.clone(),
                                            PendingRegisterWrite::create(
                                                RegisterTarget::Wps,
                                                Some(&write.project_code),
                                                None,
                                                &CreateWpsDocumentRequest {
                                                    wps_no: new_wps_no().trim().to_string(),
                                                    subcontractor: (!subcontractor.is_empty()).then_some(subcontractor),
                                                },
                                            ),
                                            "WPS created.",
                                            saving,
                                        );
                                        creating.set(false);
                                    }
                                },
                                "Create WPS"
                            }
                        }
                    }
                }
            }

            if let Some(row) = cloning() {
                div {
                    class: "scrim",
                    onclick: move |_| cloning.set(None),
                    div { class: "dialog", onclick: move |event| event.stop_propagation(),
                        header { h2 { "New revision of {row.wps_no}" } }
                        div { class: "dialog-body",
                            p { class: "page-sub",
                                if row.has_revision() {
                                    "Every field is copied from Rev {row.values.get(\"revision\").cloned().unwrap_or_default()}; the new revision starts as a Draft."
                                } else {
                                    "This WPS has no revision yet; the new one starts as a Draft."
                                }
                            }
                            div { class: "field",
                                label { "Revision *" }
                                input {
                                    class: "inp",
                                    value: new_revision(),
                                    oninput: move |event| new_revision.set(event.value()),
                                }
                            }
                            // Title is required by the server for every revision,
                            // so a head with no revision to copy from has to ask
                            // for it here instead of failing after the fact.
                            div { class: "field",
                                label { "Title *" }
                                input {
                                    class: "inp",
                                    value: new_title(),
                                    oninput: move |event| new_title.set(event.value()),
                                }
                            }
                        }
                        div { class: "dialog-actions",
                            button { class: "btn", onclick: move |_| cloning.set(None), "Cancel" }
                            button {
                                class: "btn primary",
                                disabled: new_revision().trim().is_empty() || new_title().trim().is_empty() || saving(),
                                onclick: {
                                    let write = write.clone();
                                    move |_| {
                                        let Some(row) = cloning() else { return };
                                        enqueue_write(
                                            write.clone(),
                                            PendingRegisterWrite::create(
                                                RegisterTarget::WpsRevision,
                                                Some(&write.project_code),
                                                Some(row.document_id),
                                                &CreateWpsRevisionRequest {
                                                    clone_from_revision_id: row.has_revision().then_some(row.revision_id),
                                                    fields: WpsRevisionFields {
                                                        revision: Some(new_revision().trim().to_string()),
                                                        title: Some(new_title().trim().to_string()),
                                                        ..Default::default()
                                                    },
                                                },
                                            ),
                                    "Revision created.",
                                            saving,
                                        );
                                        cloning.set(None);
                                    }
                                },
                                "Create revision"
                            }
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

    /// One revision line without building a whole document DTO.
    fn row(document_id: i64, revision_id: i64, wps_no: &str) -> WpsRow {
        WpsRow {
            document_id,
            document_version: 1,
            wps_no: wps_no.to_string(),
            subcontractor: String::new(),
            revision_id,
            revision_version: 1,
            status: "Draft".to_string(),
            file_count: 0,
            head_first: true,
            values: BTreeMap::from([("title", format!("Title {revision_id}"))]),
        }
    }

    #[test]
    fn a_wps_line_reads_its_own_cell_text() {
        let row = row(1, 10, "WPS-100A");
        assert_eq!(grid::row_key(&row), "1|10");
        assert_eq!(row.cell_text("wpsNo"), "WPS-100A");
        assert_eq!(row.cell_text("status"), "Draft");
        assert_eq!(row.cell_text("files"), "0");
        assert_eq!(row.cell_text("title"), "Title 10");
        assert_eq!(row.cell_text("approver"), "");
    }

    #[test]
    fn the_sheet_navigation_walks_this_register() {
        let rows = vec![row(1, 10, "WPS-100A"), row(1, 11, "WPS-100A")];
        let start = grid::active_at(&rows, COLUMNS, 0, 0, false).expect("first cell");
        assert_eq!(start.key, "wpsNo");
        let down = grid::move_selection(&rows, COLUMNS, &start, 1, 0).expect("second line");
        assert_eq!(down.row, rows[1].row_key());
        assert_eq!(down.key, "wpsNo");
    }

    #[test]
    fn tab_skips_the_read_only_status_and_files_columns() {
        let rows = vec![row(1, 10, "WPS-100A")];
        let status_index = COLUMNS
            .iter()
            .position(|column| column.key == "status")
            .expect("status column");
        let status = grid::active_at(&rows, COLUMNS, 0, status_index, false).expect("status cell");
        let next = grid::tab_target(&|key: &str| editable(key), &rows, COLUMNS, &status, true)
            .expect("next editable cell");
        assert_eq!(next.key, "title");
        assert!(!editable("status"));
        assert!(!editable("files"));
        assert!(editable("title"));
    }
}
