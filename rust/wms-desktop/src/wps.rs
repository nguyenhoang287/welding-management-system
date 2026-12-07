//! The WPS register: one row per WPS head (approved revision, or the newest
//! when nothing is approved), a detail panel with every revision, and the
//! editors for the head and its revisions.
//!
//! <para>Every write goes through the outbox, like the other registers: a row
//! typed during a network drop must reach the server later, exactly once.
//! Approve/obsolete are queued as verb actions on the revision row.</para>

use std::collections::BTreeMap;
use std::sync::Arc;

use chrono::NaiveDate;
use dioxus::prelude::*;
use wms_api::WmsApi;
use wms_contract::PagedResult;
use wms_contract::wps::{
    CreateWpsDocumentRequest, CreateWpsRevisionRequest, ResolveWpsReviewRequest,
    UpdateWpsDocumentRequest, UpdateWpsRevisionRequest, WpsDocumentDto, WpsListRow, WpsReviewGroup,
    WpsRevisionActionRequest, WpsRevisionDto, WpsRevisionFields, WpsUsageJoint,
};
use wms_storage::SqliteStore;
use wms_sync::SyncStore;
use wms_sync::register_write::{PendingRegisterWrite, RegisterTarget};

use crate::files::ExportFolder;
use crate::ui::{EmptyState, PageHead, Pill, SkeletonRows};

fn or_dash(value: Option<&String>) -> String {
    value
        .map(|text| text.trim())
        .filter(|text| !text.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| "—".into())
}

fn status_tone(status: Option<&String>) -> &'static str {
    match status.map(String::as_str) {
        Some("Approved") => "ok",
        Some("Draft") => "warn",
        Some("Obsolete") => "neutral",
        _ => "neutral",
    }
}

fn date_text(date: Option<NaiveDate>) -> String {
    date.map(|value| value.to_string())
        .unwrap_or_else(|| "—".into())
}

/// The shared handles of one write, bundled so the queue helper does not grow
/// one parameter per signal.
#[derive(Clone, Copy, PartialEq)]
struct WriteUi {
    on_error: EventHandler<String>,
    on_notice: EventHandler<String>,
    reload: Signal<u32>,
    selected: Signal<Option<WpsDocumentDto>>,
    usage: Signal<Vec<WpsUsageJoint>>,
    editor: Signal<Option<Editor>>,
    saving: Signal<bool>,
}

/// Enqueue one write, drain the outbox, then refresh the detail and the list.
/// The server stays the truth: nothing is rendered optimistically.
fn enqueue_write(
    client: Arc<WmsApi>,
    local: Arc<SqliteStore>,
    write: Result<PendingRegisterWrite, serde_json::Error>,
    mut ui: WriteUi,
    refresh_document: Option<i64>,
) {
    spawn(async move {
        ui.saving.set(true);
        match write {
            Ok(write) => {
                if let Err(error) = local.enqueue(client.stamp_entry(write.to_entry())).await {
                    ui.on_error.call(error.to_string());
                }
                if let Err(error) = client.drain_outbox(local.as_ref()).await {
                    ui.on_error.call(error.to_string());
                }
                ui.editor.set(None);
                if let Some(id) = refresh_document {
                    match client.wps_document(id).await {
                        Ok(document) => ui.selected.set(Some(document)),
                        Err(error) => ui.on_error.call(error.to_string()),
                    }
                    match client
                        .get::<Vec<WpsUsageJoint>>(&format!("/api/v1/wps/{id}/usage"))
                        .await
                    {
                        Ok(list) => ui.usage.set(list),
                        Err(error) => ui.on_error.call(error.to_string()),
                    }
                }
                ui.reload += 1;
            }
            Err(error) => ui.on_error.call(error.to_string()),
        }
        ui.saving.set(false);
    });
}

#[derive(Clone, PartialEq)]
enum Editor {
    Head(HeadDraft),
    Revision(Box<RevisionDraft>),
}

#[derive(Clone, PartialEq)]
struct HeadDraft {
    id: Option<i64>,
    version: i32,
    wps_no: String,
    subcontractor: String,
}

#[derive(Clone, PartialEq)]
struct RevisionDraft {
    document_id: i64,
    id: Option<i64>,
    version: i32,
    /// The revision a NEW draft copies its untouched fields from.
    source_id: Option<i64>,
    revision: String,
    title: String,
    discipline: String,
    standard_code: String,
    process: String,
    position: String,
    joint_type: String,
    base_material: String,
    p_no: String,
    group_no: String,
    thickness_range: String,
    od_range: String,
    backing: String,
    consumable_range: String,
    preheat: String,
    interpass_temperature: String,
    pwht: String,
    shielding_gas: String,
    issued_date: String,
    approval_date: String,
    effective_date: String,
    issuer: String,
    approver: String,
    notes: String,
}

fn text(value: Option<&String>) -> String {
    value.cloned().unwrap_or_default()
}

fn date(value: Option<NaiveDate>) -> String {
    value.map(|value| value.to_string()).unwrap_or_default()
}

impl RevisionDraft {
    fn edit(document_id: i64, revision: &WpsRevisionDto) -> Self {
        Self {
            document_id,
            id: Some(revision.id),
            version: revision.version,
            source_id: None,
            revision: revision.revision.clone(),
            title: revision.title.clone(),
            discipline: text(revision.discipline.as_ref()),
            standard_code: text(revision.standard_code.as_ref()),
            process: text(revision.process.as_ref()),
            position: text(revision.position.as_ref()),
            joint_type: text(revision.joint_type.as_ref()),
            base_material: text(revision.base_material.as_ref()),
            p_no: text(revision.p_no.as_ref()),
            group_no: text(revision.group_no.as_ref()),
            thickness_range: text(revision.thickness_range.as_ref()),
            od_range: text(revision.od_range.as_ref()),
            backing: text(revision.backing.as_ref()),
            consumable_range: text(revision.consumable_range.as_ref()),
            preheat: text(revision.preheat.as_ref()),
            interpass_temperature: text(revision.interpass_temperature.as_ref()),
            pwht: text(revision.pwht.as_ref()),
            shielding_gas: text(revision.shielding_gas.as_ref()),
            issued_date: date(revision.issued_date),
            approval_date: date(revision.approval_date),
            effective_date: date(revision.effective_date),
            issuer: text(revision.issuer.as_ref()),
            approver: text(revision.approver.as_ref()),
            notes: text(revision.notes.as_ref()),
        }
    }

    /// A NEW revision: the number starts empty, every other field copies the
    /// revision supplied (or stays blank when the WPS has none yet).
    fn fresh(document_id: i64, source: Option<&WpsRevisionDto>) -> Self {
        match source {
            None => Self {
                document_id,
                id: None,
                version: 0,
                source_id: None,
                revision: String::new(),
                title: String::new(),
                discipline: String::new(),
                standard_code: String::new(),
                process: String::new(),
                position: String::new(),
                joint_type: String::new(),
                base_material: String::new(),
                p_no: String::new(),
                group_no: String::new(),
                thickness_range: String::new(),
                od_range: String::new(),
                backing: String::new(),
                consumable_range: String::new(),
                preheat: String::new(),
                interpass_temperature: String::new(),
                pwht: String::new(),
                shielding_gas: String::new(),
                issued_date: String::new(),
                approval_date: String::new(),
                effective_date: String::new(),
                issuer: String::new(),
                approver: String::new(),
                notes: String::new(),
            },
            Some(source) => {
                let mut draft = Self::edit(document_id, source);
                draft.id = None;
                draft.version = 0;
                draft.source_id = Some(source.id);
                draft.revision = String::new();
                draft
            }
        }
    }

    fn to_fields(&self, on_error: EventHandler<String>) -> Option<WpsRevisionFields> {
        fn parse(value: &str, label: &str) -> Result<Option<NaiveDate>, String> {
            let value = value.trim();
            if value.is_empty() {
                return Ok(None);
            }
            NaiveDate::parse_from_str(value, "%Y-%m-%d")
                .map(Some)
                .map_err(|_| format!("{label} must be a date (YYYY-MM-DD), got '{value}'."))
        }
        let issued_date = match parse(&self.issued_date, "Issued date") {
            Ok(value) => value,
            Err(error) => {
                on_error.call(error);
                return None;
            }
        };
        let approval_date = match parse(&self.approval_date, "Approval date") {
            Ok(value) => value,
            Err(error) => {
                on_error.call(error);
                return None;
            }
        };
        let effective_date = match parse(&self.effective_date, "Effective date") {
            Ok(value) => value,
            Err(error) => {
                on_error.call(error);
                return None;
            }
        };
        Some(WpsRevisionFields {
            revision: Some(self.revision.clone()),
            title: Some(self.title.clone()),
            discipline: Some(self.discipline.clone()),
            standard_code: Some(self.standard_code.clone()),
            process: Some(self.process.clone()),
            position: Some(self.position.clone()),
            joint_type: Some(self.joint_type.clone()),
            base_material: Some(self.base_material.clone()),
            p_no: Some(self.p_no.clone()),
            group_no: Some(self.group_no.clone()),
            thickness_range: Some(self.thickness_range.clone()),
            od_range: Some(self.od_range.clone()),
            backing: Some(self.backing.clone()),
            consumable_range: Some(self.consumable_range.clone()),
            preheat: Some(self.preheat.clone()),
            interpass_temperature: Some(self.interpass_temperature.clone()),
            pwht: Some(self.pwht.clone()),
            shielding_gas: Some(self.shielding_gas.clone()),
            issued_date,
            approval_date,
            effective_date,
            issuer: Some(self.issuer.clone()),
            approver: Some(self.approver.clone()),
            notes: Some(self.notes.clone()),
        })
    }
}

const TEXT_FIELDS: [(&str, &str); 18] = [
    ("discipline", "Discipline"),
    ("standard_code", "Standard"),
    ("process", "Process (e.g. GTAW/FCAW)"),
    ("position", "Position"),
    ("joint_type", "Joint type"),
    ("base_material", "Base material"),
    ("p_no", "P-No"),
    ("group_no", "Group No"),
    ("thickness_range", "Thickness range"),
    ("od_range", "OD range"),
    ("backing", "Backing"),
    ("consumable_range", "Consumable range"),
    ("preheat", "Preheat"),
    ("interpass_temperature", "Interpass temperature"),
    ("pwht", "PWHT"),
    ("shielding_gas", "Shielding gas"),
    ("issuer", "Issuer"),
    ("approver", "Approver"),
];

const DATE_FIELDS: [(&str, &str); 3] = [
    ("issued_date", "Issued"),
    ("approval_date", "Approved"),
    ("effective_date", "Effective"),
];

fn field(draft: &RevisionDraft, key: &str) -> String {
    match key {
        "revision" => draft.revision.clone(),
        "title" => draft.title.clone(),
        "discipline" => draft.discipline.clone(),
        "standard_code" => draft.standard_code.clone(),
        "process" => draft.process.clone(),
        "position" => draft.position.clone(),
        "joint_type" => draft.joint_type.clone(),
        "base_material" => draft.base_material.clone(),
        "p_no" => draft.p_no.clone(),
        "group_no" => draft.group_no.clone(),
        "thickness_range" => draft.thickness_range.clone(),
        "od_range" => draft.od_range.clone(),
        "backing" => draft.backing.clone(),
        "consumable_range" => draft.consumable_range.clone(),
        "preheat" => draft.preheat.clone(),
        "interpass_temperature" => draft.interpass_temperature.clone(),
        "pwht" => draft.pwht.clone(),
        "shielding_gas" => draft.shielding_gas.clone(),
        "issued_date" => draft.issued_date.clone(),
        "approval_date" => draft.approval_date.clone(),
        "effective_date" => draft.effective_date.clone(),
        "issuer" => draft.issuer.clone(),
        "approver" => draft.approver.clone(),
        "notes" => draft.notes.clone(),
        _ => String::new(),
    }
}

fn set_field(draft: &mut RevisionDraft, key: &str, value: String) {
    match key {
        "revision" => draft.revision = value,
        "title" => draft.title = value,
        "discipline" => draft.discipline = value,
        "standard_code" => draft.standard_code = value,
        "process" => draft.process = value,
        "position" => draft.position = value,
        "joint_type" => draft.joint_type = value,
        "base_material" => draft.base_material = value,
        "p_no" => draft.p_no = value,
        "group_no" => draft.group_no = value,
        "thickness_range" => draft.thickness_range = value,
        "od_range" => draft.od_range = value,
        "backing" => draft.backing = value,
        "consumable_range" => draft.consumable_range = value,
        "preheat" => draft.preheat = value,
        "interpass_temperature" => draft.interpass_temperature = value,
        "pwht" => draft.pwht = value,
        "shielding_gas" => draft.shielding_gas = value,
        "issued_date" => draft.issued_date = value,
        "approval_date" => draft.approval_date = value,
        "effective_date" => draft.effective_date = value,
        "issuer" => draft.issuer = value,
        "approver" => draft.approver = value,
        "notes" => draft.notes = value,
        _ => {}
    }
}

#[component]
pub fn Wps(
    project_code: String,
    api: ReadSignal<Arc<WmsApi>>,
    store: ReadSignal<Arc<SqliteStore>>,
    #[props(!default)] on_error: EventHandler<String>,
    #[props(!default)] on_notice: EventHandler<String>,
) -> Element {
    let mut rows = use_signal(Vec::<WpsListRow>::new);
    let mut selected = use_signal(|| None::<WpsDocumentDto>);
    let mut usage = use_signal(Vec::<WpsUsageJoint>::new);
    let mut review_groups = use_signal(Vec::<WpsReviewGroup>::new);
    let mut review_open = use_signal(|| false);
    let mut chosen = use_signal(BTreeMap::<String, String>::new);
    let mut editor = use_signal(|| None::<Editor>);
    let saving = use_signal(|| false);
    let mut loading = use_signal(|| true);
    let mut reload = use_signal(|| 0u32);
    let load_code = project_code.clone();
    let folder = use_signal(|| ExportFolder(None));
    let exporting = use_signal(|| false);
    let mut importing = use_signal(|| false);
    let mut filter_q = use_signal(String::new);
    let mut filter_status = use_signal(String::new);
    let mut filter_process = use_signal(String::new);
    let mut filter_discipline = use_signal(String::new);

    // Typing in a filter re-runs the effect on every keystroke. Firing a read
    // per key would be two requests per letter, and two answers in flight can
    // land out of order: the run for "WPS-" could overwrite the run for
    // "WPS-1". Each run therefore arms a short timer and only the newest one
    // may hit the server when it wakes.
    let filter_tick = use_hook(|| std::rc::Rc::new(std::cell::Cell::new(0u32)));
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
        let mine = {
            let next = filter_tick.get() + 1;
            filter_tick.set(next);
            next
        };
        let filter_tick = filter_tick.clone();
        spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
            if filter_tick.get() != mine {
                return;
            }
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
            match client
                .cached_get::<PagedResult<WpsListRow>>(local.as_ref(), &path)
                .await
            {
                Ok(read) => rows.set(read.data.items),
                Err(error) => on_error.call(error.to_string()),
            }
            // The review queue is a second read: a failure here must not hide
            // the register, so it leaves the previous groups alone.
            let review_path = format!("/api/v1/projects/{}/wps-review", urlencoding::encode(&code));
            if let Ok(groups) = client.get::<Vec<WpsReviewGroup>>(&review_path).await {
                review_groups.set(groups);
            }
            loading.set(false);
        });
    });

    let ui = WriteUi {
        on_error,
        on_notice,
        reload,
        selected,
        usage,
        editor,
        saving,
    };

    let open = move |id: i64| {
        let client = api.read().clone();
        spawn(async move {
            match client.wps_document(id).await {
                Ok(document) => selected.set(Some(document)),
                Err(error) => on_error.call(error.to_string()),
            }
            match client
                .get::<Vec<WpsUsageJoint>>(&format!("/api/v1/wps/{id}/usage"))
                .await
            {
                Ok(list) => usage.set(list),
                Err(error) => on_error.call(error.to_string()),
            }
        });
    };

    let approved_options: Vec<(String, String)> = rows()
        .iter()
        .filter(|row| row.status.as_deref() == Some("Approved"))
        .filter_map(|row| {
            Some((
                row.revision_id?.to_string(),
                format!(
                    "{} · Rev {}",
                    row.wps_no,
                    row.revision.clone().unwrap_or_default()
                ),
            ))
        })
        .collect();
    let pending_review: i64 = review_groups().iter().map(|group| group.joint_count).sum();

    rsx! {
        div { class: "page",
            PageHead {
                title: "WPS".to_string(),
                sub: Some(format!(
                    "{project_code} · {} WPS · QC approves one revision per WPS",
                    rows().len()
                )),
                button {
                    // The one action of this screen: everything else here is a
                    // file or a refresh, and four identical buttons made none of
                    // them read as the way in.
                    class: "btn primary",
                    onclick: move |_| {
                        editor.set(Some(Editor::Head(HeadDraft {
                            id: None,
                            version: 0,
                            wps_no: String::new(),
                            subcontractor: String::new(),
                        })));
                    },
                    "New WPS"
                }
                button {
                    class: "btn",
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
                    if importing() { "Importing…" } else { "Import .xlsx" }
                }
                button {
                    class: "btn",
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
                    "Export .xlsx"
                }
                button {
                    class: "btn",
                    onclick: move |_| reload += 1,
                    "Refresh"
                }
            }

            // `.toolbar` is the app's row for search boxes, selects and toggles:
            // it gives every `.inp` one width rule and one height, so the three
            // text filters cannot drift away from the select and the button.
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

            if pending_review > 0 {
                div { class: "banner", role: "status",
                    span { class: "dot", "aria-hidden": "true" }
                    span {
                        if pending_review == 1 {
                            "1 joint carries a WPS number that matches no approved WPS."
                        } else {
                            "{pending_review} joints carry a WPS number that matches no approved WPS."
                        }
                    }
                    button {
                        class: "btn sm",
                        onclick: move |_| review_open.set(!review_open()),
                        if review_open() { "Hide" } else { "Review" }
                    }
                }
            }

            if review_open() && !review_groups().is_empty() {
                div { class: "card",
                    header {
                        h2 { "WPS review" }
                        p { class: "hint",
                            "Assign an approved revision to every joint waiting on a raw WPS number."
                        }
                    }
                    // No .tbl-wrap here: its scroll box would clip the Select
                    // popover on the last row, and four short columns never
                    // need a scrollbar.
                    table { class: "tbl",
                        thead { tr {
                            th { "WPS in weld map" }
                                th { "Joints" }
                                th { "Link to" }
                                th { "" }
                            } }
                            tbody {
                                for group in review_groups() {
                                    tr { key: "{group.wps_no_raw}",
                                        td { class: "mono", "{group.wps_no_raw}" }
                                        td { class: "num", "{group.joint_count}" }
                                        td {
                                            // The app's own dropdown, not the
                                            // platform one: same control as the
                                            // status filter above, same 32px row
                                            // height as the Assign beside it.
                                            crate::ui::Select {
                                                value: chosen().get(&group.wps_no_raw).cloned().unwrap_or_default(),
                                                options: {
                                                    let mut options = vec![(String::new(), "Choose a WPS…".to_string())];
                                                    options.extend(approved_options.iter().cloned());
                                                    options
                                                },
                                                on_change: {
                                                    let raw = group.wps_no_raw.clone();
                                                    move |value| {
                                                        let mut next = chosen();
                                                        next.insert(raw.clone(), value);
                                                        chosen.set(next);
                                                    }
                                                },
                                            }
                                        }
                                        td { class: "action-cell",
                                            button {
                                                class: "btn sm",
                                                // Nothing to assign yet: a live
                                                // button that can only produce an
                                                // error toast teaches the wrong
                                                // thing on the first click.
                                                disabled: chosen().get(&group.wps_no_raw).is_none_or(|value| value.is_empty()),
                                                onclick: {
                                                    let raw = group.wps_no_raw.clone();
                                                    let client = api.read().clone();
                                                    let local = store.read().clone();
                                                    let code = project_code.clone();
                                                    move |_| {
                                                        let Some(revision_id) = chosen()
                                                            .get(&raw)
                                                            .and_then(|value| value.parse::<i64>().ok())
                                                        else {
                                                            on_error.call("Choose a WPS revision first.".into());
                                                            return;
                                                        };
                                                        let request = ResolveWpsReviewRequest {
                                                            wps_no_raw: raw.clone(),
                                                            revision_id,
                                                        };
                                                        let body = match serde_json::to_vec(&request) {
                                                            Ok(body) => body,
                                                            Err(error) => {
                                                                on_error.call(error.to_string());
                                                                return;
                                                            }
                                                        };
                                                        let path = format!(
                                                            "/api/v1/projects/{}/wps-review:resolve",
                                                            urlencoding::encode(&code)
                                                        );
                                                        let client = client.clone();
                                                        let local = local.clone();
                                                        let code = code.clone();
                                                        let raw = raw.clone();
                                                        spawn(async move {
                                                            match client
                                                                .send_or_queue::<serde_json::Value>(
                                                                    local.as_ref(),
                                                                    "POST",
                                                                    &path,
                                                                    &body,
                                                                    Some(&code),
                                                                    None,
                                                                )
                                                                .await
                                                            {
                                                                Ok(_) => {
                                                                    on_notice.call(format!(
                                                                        "Linked the joints waiting for WPS {raw}."
                                                                    ));
                                                                    reload += 1;
                                                                }
                                                                Err(error) => on_error.call(error.to_string()),
                                                            }
                                                        });
                                                    }
                                                },
                                                "Assign"
                                            }
                                        }
                                    }
                                }
                            }
                        }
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
                div { class: "card",
                    div { class: "tbl-wrap",
                        table { class: "tbl tbl-wide",
                            thead { tr {
                                th { "WPS" }
                                th { "Rev" }
                                th { "Process" }
                                th { "Discipline" }
                                th { "Subcontractor" }
                                th { "Status" }
                                th { "Files" }
                                th { "Remark" }
                            } }
                            tbody {
                                for row in rows() {
                                    tr {
                                        key: "{row.id}",
                                        onclick: {
                                            let id = row.id;
                                            move |_| open(id)
                                        },
                                        td { class: "mono", "{row.wps_no}" }
                                        td { {or_dash(row.revision.as_ref())} }
                                        td { {or_dash(row.process.as_ref())} }
                                        td { {or_dash(row.discipline.as_ref())} }
                                        td { {or_dash(row.subcontractor.as_ref())} }
                                        td {
                                            Pill {
                                                tone: status_tone(row.status.as_ref()).to_string(),
                                                label: row.status.clone().unwrap_or_else(|| "No revision".into()),
                                            }
                                        }
                                        td { class: "num", "{row.file_count}" }
                                        td { {or_dash(row.remark.as_ref())} }
                                    }
                                }
                            }
                        }
                    }
                }
            }

            if let Some(document) = selected() {
                WpsDetail {
                    document,
                    ui,
                    api,
                    store,
                    project_code: project_code.clone(),
                    usage: usage(),
                    on_close: move |_| selected.set(None),
                }
            }

            match editor() {
                Some(Editor::Head(draft)) => rsx! {
                    HeadEditor {
                        key: "{draft.id:?}",
                        initial: draft,
                        saving: saving(),
                        on_save: move |draft: HeadDraft| {
                            let client = api.read().clone();
                            let local = store.read().clone();
                            let write = match draft.id {
                                None => PendingRegisterWrite::create(
                                    RegisterTarget::Wps,
                                    Some(&project_code),
                                    None,
                                    &CreateWpsDocumentRequest {
                                        wps_no: draft.wps_no.clone(),
                                        subcontractor: non_empty(&draft.subcontractor),
                                    },
                                ),
                                Some(id) => PendingRegisterWrite::update(
                                    RegisterTarget::Wps,
                                    Some(&project_code),
                                    id,
                                    &UpdateWpsDocumentRequest {
                                        version: draft.version,
                                        wps_no: Some(draft.wps_no.clone()),
                                        subcontractor: Some(draft.subcontractor.clone()),
                                    },
                                ),
                            };
                            enqueue_write(client, local, write, ui, draft.id);
                        },
                        on_cancel: move |_| editor.set(None),
                    }
                },
                Some(Editor::Revision(draft)) => rsx! {
                    RevisionEditor {
                        key: "{draft.id:?}-{draft.source_id:?}",
                        initial: *draft,
                        saving: saving(),
                        on_save: move |draft: RevisionDraft| {
                            let Some(fields) = draft.to_fields(on_error) else { return };
                            let client = api.read().clone();
                            let local = store.read().clone();
                            let write = match draft.id {
                                None => PendingRegisterWrite::create(
                                    RegisterTarget::WpsRevision,
                                    Some(&project_code),
                                    Some(draft.document_id),
                                    &CreateWpsRevisionRequest {
                                        clone_from_revision_id: draft.source_id,
                                        fields,
                                    },
                                ),
                                Some(id) => PendingRegisterWrite::update(
                                    RegisterTarget::WpsRevision,
                                    Some(&project_code),
                                    id,
                                    &UpdateWpsRevisionRequest {
                                        version: draft.version,
                                        fields,
                                    },
                                ),
                            };
                            enqueue_write(client, local, write, ui, Some(draft.document_id));
                        },
                        on_cancel: move |_| editor.set(None),
                    }
                },
                None => rsx! {},
            }
        }
    }
}

fn non_empty(value: &str) -> Option<String> {
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_string())
}

/// Pick one file and upload it. File bytes are deliberately outside the
/// outbox, so this is online-only and says so through the ordinary error path.
fn attach_file(
    client: Arc<WmsApi>,
    local: Arc<SqliteStore>,
    mut ui: WriteUi,
    revision_id: i64,
    kind: &'static str,
) {
    let dialog = if kind == "PrimaryPdf" {
        rfd::FileDialog::new().add_filter("PDF", &["pdf"])
    } else {
        rfd::FileDialog::new()
    };
    let Some(picked) = dialog.pick_file() else {
        return;
    };
    let Some(name) = picked
        .file_name()
        .and_then(|value| value.to_str())
        .map(str::to_string)
    else {
        ui.on_error
            .call("The selected file has no usable name.".into());
        return;
    };
    let bytes = match std::fs::read(&picked) {
        Ok(bytes) => bytes,
        Err(error) => {
            ui.on_error
                .call(format!("The file could not be read: {error}"));
            return;
        }
    };
    spawn(async move {
        let path = format!("/api/v1/wps/revisions/{revision_id}/files?kind={kind}");
        match client
            .upload_file::<WpsDocumentDto>(local.as_ref(), &path, &name, bytes)
            .await
        {
            Ok(document) => {
                ui.selected.set(Some(document));
                ui.reload += 1;
            }
            Err(error) => ui.on_error.call(error.to_string()),
        }
    });
}

#[component]
fn WpsDetail(
    document: WpsDocumentDto,
    ui: WriteUi,
    api: ReadSignal<Arc<WmsApi>>,
    store: ReadSignal<Arc<SqliteStore>>,
    project_code: String,
    usage: Vec<WpsUsageJoint>,
    #[props(!default)] on_close: EventHandler<()>,
) -> Element {
    let revisions = document.revisions.clone();
    let links = usage.clone();
    let document_id = document.id;
    let latest = revisions.iter().max_by_key(|revision| revision.id).cloned();
    let head = document.clone();

    rsx! {
        div { class: "card",
            header {
                div {
                    h2 { "{document.wps_no}" }
                    p { class: "hint",
                        {document.subcontractor.clone().unwrap_or_else(|| "Made in-house".into())}
                    }
                }
                div { class: "filters",
                    button {
                        class: "btn sm",
                        onclick: {
                            let head = head.clone();
                            move |_| {
                                ui.editor.set(Some(Editor::Head(HeadDraft {
                                    id: Some(head.id),
                                    version: head.version,
                                    wps_no: head.wps_no.clone(),
                                    subcontractor: head.subcontractor.clone().unwrap_or_default(),
                                })));
                            }
                        },
                        "Edit WPS"
                    }
                    button {
                        class: "btn sm",
                        onclick: {
                            let client = api.read().clone();
                            let local = store.read().clone();
                            let code = project_code.clone();
                            move |_| {
                                let write = PendingRegisterWrite::delete(
                                    RegisterTarget::Wps,
                                    Some(&code),
                                    document_id,
                                    head.version,
                                );
                                enqueue_write(client.clone(), local.clone(), write, ui, None);
                            }
                        },
                        "Delete WPS"
                    }
                    button {
                        class: "btn sm",
                        onclick: move |_| {
                            ui.editor.set(Some(Editor::Revision(Box::new(RevisionDraft::fresh(
                                document_id,
                                latest.as_ref(),
                            )))));
                        },
                        "New revision"
                    }
                    button { class: "btn sm", onclick: move |_| on_close.call(()), "Close" }
                }
            }
            div { class: "card-body", style: "display:flex;flex-direction:column;gap:16px",
                if revisions.is_empty() {
                    EmptyState {
                        title: "No revision yet".to_string(),
                        detail: Some("This WPS head has no live revision.".to_string()),
                    }
                }
                for revision in revisions {
                    RevisionCard {
                        key: "{revision.id}",
                        revision: revision.clone(),
                        document_id,
                        ui,
                        api,
                        store,
                        project_code: project_code.clone(),
                    }
                }
                div {
                    p { class: "page-sub", "Where used ({links.len()})" }
                    if links
                        .iter()
                        .any(|link| link.revision_status.as_deref() == Some("Obsolete"))
                    {
                        div { class: "banner", role: "status",
                            span { class: "dot", "aria-hidden": "true" }
                            span { "Some joints cite an Obsolete revision of this WPS." }
                        }
                    }
                    if links.is_empty() {
                        p { class: "page-sub", "No joint uses this WPS yet." }
                    } else {
                        table { class: "tbl",
                            thead { tr {
                                th { "Drawing" }
                                th { "Joint" }
                                th { "Rev" }
                                th { "Status" }
                            } }
                            tbody {
                                for link in links {
                                    tr { key: "{link.drawing_no}/{link.joint_no}",
                                        td { class: "mono", "{link.drawing_no}" }
                                        td { class: "mono", "{link.joint_no}" }
                                        td { {link.revision.clone().unwrap_or_else(|| "—".into())} }
                                        td {
                                            Pill {
                                                tone: status_tone(link.revision_status.as_ref()).to_string(),
                                                label: link.revision_status.clone().unwrap_or_else(|| "—".into()),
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

#[component]
fn RevisionCard(
    revision: WpsRevisionDto,
    document_id: i64,
    ui: WriteUi,
    api: ReadSignal<Arc<WmsApi>>,
    store: ReadSignal<Arc<SqliteStore>>,
    project_code: String,
) -> Element {
    let files = revision.files.clone();
    let row = revision.clone();
    let code = project_code.clone();
    let folder = use_signal(|| ExportFolder(None));
    let exporting = use_signal(|| false);

    rsx! {
        div { style: "border:1px solid var(--border);border-radius:12px;padding:14px;display:flex;flex-direction:column;gap:12px",
            div { class: "card-top",
                div {
                    span { class: "card-joint", "Rev {revision.revision}" }
                    span { class: "card-sub", " {revision.title}" }
                }
                div { class: "filters",
                    Pill {
                        tone: status_tone(Some(&revision.status)).to_string(),
                        label: revision.status.clone(),
                    }
                    if revision.status == "Draft" {
                        button {
                            class: "btn sm",
                            onclick: {
                                let row = row.clone();
                                move |_| ui.editor.set(Some(Editor::Revision(Box::new(RevisionDraft::edit(document_id, &row)))))
                            },
                            "Edit"
                        }
                        button {
                            class: "btn sm",
                            onclick: {
                                let row = row.clone();
                                let client = api.read().clone();
                                let local = store.read().clone();
                                let code = code.clone();
                                move |_| {
                                    let write = PendingRegisterWrite::action(
                                        RegisterTarget::WpsRevision,
                                        Some(&code),
                                        row.id,
                                        "approve",
                                        &WpsRevisionActionRequest { version: row.version },
                                    );
                                    enqueue_write(client.clone(), local.clone(), write, ui, Some(document_id));
                                }
                            },
                            "Approve"
                        }
                    }
                    if revision.status == "Approved" {
                        button {
                            class: "btn sm",
                            onclick: {
                                let row = row.clone();
                                let client = api.read().clone();
                                let local = store.read().clone();
                                let code = code.clone();
                                move |_| {
                                    let write = PendingRegisterWrite::action(
                                        RegisterTarget::WpsRevision,
                                        Some(&code),
                                        row.id,
                                        "obsolete",
                                        &WpsRevisionActionRequest { version: row.version },
                                    );
                                    enqueue_write(client.clone(), local.clone(), write, ui, Some(document_id));
                                }
                            },
                            "Obsolete"
                        }
                    }
                    if revision.status != "Approved" {
                        button {
                            class: "btn sm",
                            onclick: {
                                let row = row.clone();
                                let client = api.read().clone();
                                let local = store.read().clone();
                                let code = code.clone();
                                move |_| {
                                    let write = PendingRegisterWrite::delete(
                                        RegisterTarget::WpsRevision,
                                        Some(&code),
                                        row.id,
                                        row.version,
                                    );
                                    enqueue_write(client.clone(), local.clone(), write, ui, Some(document_id));
                                }
                            },
                            "Delete"
                        }
                    }
                }
            }
            div { class: "grid2",
                Field { label: "Process", value: revision.process.clone() }
                Field { label: "Discipline", value: revision.discipline.clone() }
                Field { label: "Standard", value: revision.standard_code.clone() }
                Field { label: "Position", value: revision.position.clone() }
                Field { label: "Joint type", value: revision.joint_type.clone() }
                Field { label: "Base material", value: revision.base_material.clone() }
                Field { label: "P-No", value: revision.p_no.clone() }
                Field { label: "Group No", value: revision.group_no.clone() }
                Field { label: "Thickness range", value: revision.thickness_range.clone() }
                Field { label: "OD range", value: revision.od_range.clone() }
                Field { label: "Consumable range", value: revision.consumable_range.clone() }
                Field { label: "Backing", value: revision.backing.clone() }
                Field { label: "Preheat", value: revision.preheat.clone() }
                Field { label: "Interpass", value: revision.interpass_temperature.clone() }
                Field { label: "PWHT", value: revision.pwht.clone() }
                Field { label: "Shielding gas", value: revision.shielding_gas.clone() }
                Field { label: "Issued", value: Some(date_text(revision.issued_date)) }
                Field { label: "Approved", value: Some(date_text(revision.approval_date)) }
                Field { label: "Effective", value: Some(date_text(revision.effective_date)) }
                Field { label: "Issuer", value: revision.issuer.clone() }
                Field { label: "Approver", value: revision.approver.clone() }
                Field { label: "Remark", value: revision.notes.clone() }
            }
            div {
                div { class: "filters",
                    p { class: "page-sub", "Files ({files.len()})" }
                    if !files.iter().any(|file| file.kind == "PrimaryPdf") {
                        button {
                            class: "btn sm",
                            onclick: {
                                let client = api.read().clone();
                                let local = store.read().clone();
                                let revision_id = revision.id;
                                move |_| attach_file(client.clone(), local.clone(), ui, revision_id, "PrimaryPdf")
                            },
                            "Attach PDF"
                        }
                    }
                    button {
                        class: "btn sm",
                        onclick: {
                            let client = api.read().clone();
                            let local = store.read().clone();
                            let revision_id = revision.id;
                            move |_| attach_file(client.clone(), local.clone(), ui, revision_id, "Supporting")
                        },
                        "Attach file"
                    }
                }
                if files.is_empty() {
                    p { class: "page-sub", "No file attached." }
                } else {
                    table { class: "tbl",
                        thead { tr {
                            th { "Kind" }
                            th { "Name" }
                            th { "Size" }
                            th { "SHA-256" }
                            th { "" }
                        } }
                        tbody {
                            for file in files {
                                tr { key: "{file.id}",
                                    td { "{file.kind}" }
                                    td { "{file.original_name}" }
                                    td { class: "num", "{file.size_bytes}" }
                                    td { class: "mono", "{file.sha256}" }
                                    td { class: "action-cell",
                                        button {
                                            class: "btn sm",
                                            onclick: {
                                                let client = api.read().clone();
                                                let path = format!("/api/v1/wps/files/{}/content", file.id);
                                                move |_| crate::files::save_download(
                                                    client.clone(),
                                                    path.clone(),
                                                    folder,
                                                    exporting,
                                                    ui.on_notice,
                                                    ui.on_error,
                                                )
                                            },
                                            "Download"
                                        }
                                        button {
                                            class: "btn sm",
                                            onclick: {
                                                let client = api.read().clone();
                                                let local = store.read().clone();
                                                let code = code.clone();
                                                let file_id = file.id;
                                                move |_| {
                                                    let write = PendingRegisterWrite::delete(
                                                        RegisterTarget::WpsFile,
                                                        Some(&code),
                                                        file_id,
                                                        0,
                                                    );
                                                    enqueue_write(client.clone(), local.clone(), write, ui, Some(document_id));
                                                }
                                            },
                                            "Remove"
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

#[component]
fn HeadEditor(
    initial: HeadDraft,
    saving: bool,
    #[props(!default)] on_save: EventHandler<HeadDraft>,
    #[props(!default)] on_cancel: EventHandler<()>,
) -> Element {
    let mut draft = use_signal(|| initial);
    rsx! {
        div { class: "card",
            header { h2 { if draft().id.is_some() { "Edit WPS" } else { "New WPS" } } }
            div { class: "card-body",
                div { class: "grid2",
                    div { class: "field",
                        label { "WPS number *" }
                        input {
                            class: "inp",
                            value: draft().wps_no,
                            oninput: move |event| {
                                let mut next = draft();
                                next.wps_no = event.value();
                                draft.set(next);
                            },
                        }
                    }
                    div { class: "field",
                        label { "Subcontractor" }
                        input {
                            class: "inp",
                            value: draft().subcontractor,
                            oninput: move |event| {
                                let mut next = draft();
                                next.subcontractor = event.value();
                                draft.set(next);
                            },
                        }
                    }
                }
                div { class: "filters", style: "margin-top:12px",
                    button {
                        class: "btn",
                        disabled: saving,
                        onclick: move |_| on_save.call(draft()),
                        if saving { "Saving…" } else { "Save WPS" }
                    }
                    button { class: "btn", onclick: move |_| on_cancel.call(()), "Cancel" }
                }
            }
        }
    }
}

#[component]
fn RevisionEditor(
    initial: RevisionDraft,
    saving: bool,
    #[props(!default)] on_save: EventHandler<RevisionDraft>,
    #[props(!default)] on_cancel: EventHandler<()>,
) -> Element {
    let mut draft = use_signal(|| initial);
    rsx! {
        div { class: "card",
            header { h2 { if draft().id.is_some() { "Edit revision" } else { "New revision" } } }
            div { class: "card-body",
                div { class: "grid2",
                    div { class: "field",
                        label { "Revision *" }
                        input {
                            class: "inp",
                            value: draft().revision,
                            oninput: move |event| {
                                let mut next = draft();
                                next.revision = event.value();
                                draft.set(next);
                            },
                        }
                    }
                    div { class: "field",
                        label { "Title *" }
                        input {
                            class: "inp",
                            value: draft().title,
                            oninput: move |event| {
                                let mut next = draft();
                                next.title = event.value();
                                draft.set(next);
                            },
                        }
                    }
                    for (key, label) in TEXT_FIELDS {
                        div { class: "field", key: "{key}",
                            label { "{label}" }
                            input {
                                class: "inp",
                                value: field(&draft(), key),
                                oninput: move |event| {
                                    let mut next = draft();
                                    set_field(&mut next, key, event.value());
                                    draft.set(next);
                                },
                            }
                        }
                    }
                    for (key, label) in DATE_FIELDS {
                        div { class: "field", key: "{key}",
                            label { "{label}" }
                            // The app's own calendar: a native date input shows
                            // mm/dd/yyyy or dd/mm/yyyy depending on the machine,
                            // and the API only ever takes yyyy-mm-dd.
                            crate::ui::DateField {
                                value: field(&draft(), key),
                                on_change: move |value: String| {
                                    let mut next = draft();
                                    set_field(&mut next, key, value);
                                    draft.set(next);
                                },
                            }
                        }
                    }
                }
                div { class: "field", style: "margin-top:12px",
                    label { "Remark" }
                    textarea {
                        class: "inp",
                        rows: "2",
                        value: draft().notes,
                        oninput: move |event| {
                            let mut next = draft();
                            next.notes = event.value();
                            draft.set(next);
                        },
                    }
                }
                div { class: "filters", style: "margin-top:12px",
                    button {
                        class: "btn",
                        disabled: saving,
                        onclick: move |_| on_save.call(draft()),
                        if saving { "Saving…" } else { "Save revision" }
                    }
                    button { class: "btn", onclick: move |_| on_cancel.call(()), "Cancel" }
                }
            }
        }
    }
}

#[component]
fn Field(label: String, value: Option<String>) -> Element {
    rsx! {
        div { class: "field",
            span { class: "field-label", "{label}" }
            span { {or_dash(value.as_ref())} }
        }
    }
}
