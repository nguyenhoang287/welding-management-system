//! Registers: the four lists the .NET desktop already has (materials, drawings,
//! welders, certificates).
//!
//! <para>Every write goes through the outbox. That is not a preference — a row
//! typed during a network drop must reach the server later, exactly once, and a
//! direct `POST` would simply lose it. The screens below therefore enqueue, drain,
//! then reload: the server's list is the truth, and an optimistic row for a CREATE
//! would have no id to patch.</para>
//!
//! <para>Edits and deletes carry the `version` the row was read at. A stale version
//! is refused with a 409, and the queue screen turns that into a decision ("keep
//! mine" / "use the server's") rather than an error nobody can act on.</para>

use std::sync::Arc;

use dioxus::prelude::*;
use wms_api::{ApiFailure, WmsApi};
use wms_contract::PagedResult;
use wms_contract::registers::{
    CertificateDto, CreateWelderRequest, DrawingDto, MaterialDto, UpdateWelderRequest, WelderDto,
};
use wms_storage::SqliteStore;
use wms_sync::SyncStore;

use wms_sync::register_write::{PendingRegisterWrite, RegisterTarget};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RegisterKind {
    Materials,
    Drawings,
    Welders,
    Certificates,
}

impl RegisterKind {
    pub fn label(self) -> &'static str {
        match self {
            RegisterKind::Materials => "Materials",
            RegisterKind::Drawings => "Drawings",
            RegisterKind::Welders => "Welders",
            RegisterKind::Certificates => "Certificates",
        }
    }

    fn target(self) -> RegisterTarget {
        match self {
            RegisterKind::Materials => RegisterTarget::Material,
            RegisterKind::Drawings => RegisterTarget::Drawing,
            RegisterKind::Welders => RegisterTarget::Welder,
            RegisterKind::Certificates => RegisterTarget::Certificate,
        }
    }
}

/// What one page holds. The variants stay separate instead of collapsing into a
/// table of strings: the columns differ per register, and a generic row would push
/// the formatting decision into the render layer anyway.
///
/// <para>Each variant carries the server's `PagedResult`, not just `items`: the
/// `total` is the only thing that tells the reader whether the table in front of
/// them is the register or only its first page. The cached body is that same
/// `PagedResult` (the server's own JSON shape), so an offline read still knows the
/// total and cannot present one page as the whole list.</para>
#[derive(Clone)]
enum RegisterPage {
    Materials(PagedResult<MaterialDto>),
    Drawings(PagedResult<DrawingDto>),
    Welders(PagedResult<WelderDto>),
    Certificates(PagedResult<CertificateDto>),
}

impl RegisterPage {
    fn items_len(&self) -> usize {
        match self {
            RegisterPage::Materials(page) => page.items.len(),
            RegisterPage::Drawings(page) => page.items.len(),
            RegisterPage::Welders(page) => page.items.len(),
            RegisterPage::Certificates(page) => page.items.len(),
        }
    }

    /// Rows the server says exist, before paging. NOT the rows on screen.
    fn total(&self) -> i32 {
        match self {
            RegisterPage::Materials(page) => page.total,
            RegisterPage::Drawings(page) => page.total,
            RegisterPage::Welders(page) => page.total,
            RegisterPage::Certificates(page) => page.total,
        }
    }

    fn page_no(&self) -> i32 {
        match self {
            RegisterPage::Materials(page) => page.page,
            RegisterPage::Drawings(page) => page.page,
            RegisterPage::Welders(page) => page.page,
            RegisterPage::Certificates(page) => page.page,
        }
    }

    fn page_size(&self) -> i32 {
        match self {
            RegisterPage::Materials(page) => page.page_size,
            RegisterPage::Drawings(page) => page.page_size,
            RegisterPage::Welders(page) => page.page_size,
            RegisterPage::Certificates(page) => page.page_size,
        }
    }

    fn items(&self) -> RegisterPageItems<'_> {
        match self {
            RegisterPage::Materials(page) => RegisterPageItems::Materials(&page.items),
            RegisterPage::Drawings(page) => RegisterPageItems::Drawings(&page.items),
            RegisterPage::Welders(page) => RegisterPageItems::Welders(&page.items),
            RegisterPage::Certificates(page) => RegisterPageItems::Certificates(&page.items),
        }
    }

    /// The cached body: exactly the shape the server answered with. Re-serializing
    /// the typed page is safe because `PagedResult` is the contract's own shape —
    /// a hand-built `Value` would drift from it the day a field is added.
    fn to_cached_bytes(&self) -> Option<Vec<u8>> {
        let bytes = match self {
            RegisterPage::Materials(page) => serde_json::to_vec(page),
            RegisterPage::Drawings(page) => serde_json::to_vec(page),
            RegisterPage::Welders(page) => serde_json::to_vec(page),
            RegisterPage::Certificates(page) => serde_json::to_vec(page),
        };
        bytes.ok()
    }

    fn from_cached_bytes(kind: RegisterKind, body: &[u8]) -> Option<RegisterPage> {
        match kind {
            RegisterKind::Materials => serde_json::from_slice(body)
                .ok()
                .map(RegisterPage::Materials),
            RegisterKind::Drawings => serde_json::from_slice(body)
                .ok()
                .map(RegisterPage::Drawings),
            RegisterKind::Welders => serde_json::from_slice(body).ok().map(RegisterPage::Welders),
            RegisterKind::Certificates => serde_json::from_slice(body)
                .ok()
                .map(RegisterPage::Certificates),
        }
    }
}

/// Borrowed view of one page's rows, so the render layer matches on rows and the
/// paging questions (`total`, `page`) stay on `RegisterPage` alone.
enum RegisterPageItems<'a> {
    Materials(&'a [MaterialDto]),
    Drawings(&'a [DrawingDto]),
    Welders(&'a [WelderDto]),
    Certificates(&'a [CertificateDto]),
}

/// Rows requested per page. The contract's default is 200 as well; stating it
/// here means the cache key and the request can never disagree.
const PAGE_SIZE: i32 = 200;

/// The row a person is editing. Held as its own signal so the form can be drawn in
/// one place instead of four near-identical ones.
#[derive(Clone)]
struct Editing {
    kind: RegisterKind,
    id: i64,
    version: i32,
}

#[component]
pub fn Registers(
    project_code: String,
    /// Which register the sidebar asked for. The sidebar is the only navigation
    /// between registers; the shell keys this component per route, so the value
    /// never changes under a mounted instance.
    #[props(!default)]
    open_on: RegisterKind,
    api: ReadSignal<Arc<WmsApi>>,
    store: ReadSignal<Arc<SqliteStore>>,
    #[props(!default)] on_error: EventHandler<String>,
    #[props(default)] on_notice: EventHandler<String>,
) -> Element {
    let pages = use_signal(|| None::<RegisterPage>);
    let mut notice = use_signal(|| None::<String>);
    let loaded = use_signal(|| false);
    let load_error = use_signal(|| None::<String>);
    let mut reload = use_signal(|| 0u32);
    // The page the reader is on. The server's `total` rides with each page, so it
    // needs no signal of its own: one page can never be presented as the register.
    let mut page_no = use_signal(|| 1i32);
    let mut editing = use_signal(|| None::<Editing>);
    let mut editing_primary = use_signal(String::new);
    let mut editing_secondary = use_signal(String::new);
    let mut transferring = use_signal(|| false);
    let export_folder = use_signal(crate::files::ExportFolder::default);

    // Add-form fields. One set per register keeps the form honest about what each
    // one actually requires; sharing them would let a "new material" arrive with a
    // drawing's fields.
    let mut new_material_heat = use_signal(String::new);
    let mut new_material_grade = use_signal(String::new);
    let mut new_drawing_number = use_signal(String::new);
    let mut new_drawing_rev = use_signal(String::new);
    let mut new_welder_name = use_signal(String::new);
    let mut new_welder_phone = use_signal(String::new);

    // Re-run the register whenever a queued write drains: the server list is the
    // truth, and a created row has no id to patch in optimistically.
    let reload_api = api.read().clone();
    let reload_store = store.read().clone();
    let reload_code = project_code.clone();
    use_effect(move || {
        let _tick = reload();
        load_register(
            open_on,
            reload_code.clone(),
            page_no(),
            reload_api.clone(),
            reload_store.clone(),
            RegisterLoadUi {
                pages,
                notice,
                loaded,
                load_error,
                page_no,
            },
            on_error,
        );
    });

    let current = open_on;
    rsx! {
        div { class: "page",
            crate::ui::PageHead {
                title: current.label().to_string(),
                sub: Some(format!(
                    "{project_code} · {}",
                    match pages.read().as_ref() {
                        Some(page) => rows_summary(page),
                        None => "no rows loaded".to_string(),
                    }
                )),
                button {
                    class: "btn",
                    disabled: transferring() || current == RegisterKind::Welders,
                    title: if current == RegisterKind::Welders {
                        "The welder roster has no workbook import; add welders one at a time."
                    } else {
                        "Choose an .xlsx workbook to import"
                    },
                    onclick: {
                        let code = project_code.clone();
                        move |_| {
                            if transferring() {
                                return;
                            }
                            let Some(picked) = rfd::FileDialog::new()
                                .add_filter("Excel workbook", &["xlsx"])
                                .set_title("Import a register workbook")
                                .pick_file()
                            else {
                                return;
                            };
                            let Some(target) = import_path(current, &code) else {
                                on_error.call(
                                    "The welder roster has no workbook import; add welders one at a time.".into(),
                                );
                                return;
                            };
                            transferring.set(true);
                            let client = api.read().clone();
                            let local = store.read().clone();
                            let on_error = on_error;
                            spawn(async move {
                                match std::fs::read(&picked) {
                                    Ok(bytes) => {
                                        let name = crate::files::import_file_name(&picked);
                                        match client
                                            .import_file(local.as_ref(), &target, &name, bytes)
                                            .await
                                        {
                                            Ok(report) => notice.set(Some(format!(
                                                "Imported {} row(s): {} created, {} updated.{}",
                                                report.row_count,
                                                report.created,
                                                report.updated,
                                                if report.warnings.is_empty() {
                                                    String::new()
                                                } else {
                                                    format!(" {}", report.warnings.join(" "))
                                                }
                                            ))),
                                            Err(error) => on_error.call(error.to_string()),
                                        }
                                        reload += 1;
                                    }
                                    Err(error) => on_error.call(format!(
                                        "The workbook could not be read: {error}"
                                    )),
                                }
                                transferring.set(false);
                            });
                        }
                    },
                    if transferring() { "Importing…" } else { "Import .xlsx" }
                }
                button {
                    class: "btn",
                    disabled: transferring(),
                    onclick: {
                        let code = project_code.clone();
                        move |_| {
                            if transferring() {
                                return;
                            }
                            transferring.set(true);
                            let target = export_path(current, &code);
                            crate::files::save_download(
                                api.read().clone(),
                                target,
                                export_folder,
                                transferring,
                                on_notice,
                                on_error,
                            );
                        }
                    },
                    if transferring() { "Exporting…" } else { "Export .xlsx" }
                }
                button {
                    class: "btn",
                    onclick: move |_| reload += 1,
                    "Refresh"
                }
            }

            if let Some(message) = notice() {
                div { class: "banner", role: "status",
                    span { class: "dot", "aria-hidden": "true" }
                    span { "{message}" }
                }
            }

            // ------------------------------------------------------------ add form
            div { class: "card",
                header {
                    h2 { "Add a {current.label().to_lowercase().trim_end_matches('s')}" }
                }
                div { class: "card-body",
                    div { style: "display:grid;grid-template-columns:repeat(auto-fit,minmax(180px,1fr));gap:8px",
                        match current {
                            RegisterKind::Materials => rsx! {
                                input {
                                    class: "inp",
                                    placeholder: "Heat no",
                                    value: "{new_material_heat}",
                                    oninput: move |e| new_material_heat.set(e.value()),
                                }
                                input {
                                    class: "inp",
                                    placeholder: "Grade (optional)",
                                    value: "{new_material_grade}",
                                    oninput: move |e| new_material_grade.set(e.value()),
                                }
                                button {
                                    // The screen's one action: the header above
                                    // only offers files and a refresh.
                                    class: "btn primary",
                                    disabled: new_material_heat().trim().is_empty(),
                                    onclick: {
                                        let code = project_code.clone();
                                        move |_| {
                                            let request = wms_contract::registers::CreateMaterialRequest {
                                                heat_no: new_material_heat().trim().to_string(),
                                                mtc_no: None,
                                                description: None,
                                                grade: nonempty(&new_material_grade()),
                                                spec: None,
                                                size: None,
                                                qty: None,
                                                unit: None,
                                                received_date: None,
                                                location: None,
                                            };
                                            enqueue(
                                                api.read().clone(),
                                                store.read().clone(),
                                                PendingRegisterWrite::create(
                                                    RegisterTarget::Material,
                                                    Some(&code),
                                                    None,
                                                    &request,
                                                ),
                                                on_error,
                                                reload,
                                            );
                                            new_material_heat.set(String::new());
                                            new_material_grade.set(String::new());
                                        }
                                    },
                                    "Queue material"
                                }
                            },
                            RegisterKind::Drawings => rsx! {
                                input {
                                    class: "inp",
                                    placeholder: "Drawing number",
                                    value: "{new_drawing_number}",
                                    oninput: move |e| new_drawing_number.set(e.value()),
                                }
                                input {
                                    class: "inp",
                                    placeholder: "Revision",
                                    value: "{new_drawing_rev}",
                                    oninput: move |e| new_drawing_rev.set(e.value()),
                                }
                                button {
                                    class: "btn primary",
                                    disabled: new_drawing_number().trim().is_empty(),
                                    onclick: {
                                        let code = project_code.clone();
                                        move |_| {
                                            let request = wms_contract::registers::CreateDrawingRequest {
                                                number: new_drawing_number().trim().to_string(),
                                                revision: nonempty(&new_drawing_rev()),
                                                title: None,
                                                discipline: None,
                                                status: None,
                                                issue_date: None,
                                                received_date: None,
                                                supersedes_id: None,
                                                notes: None,
                                            };
                                            enqueue(
                                                api.read().clone(),
                                                store.read().clone(),
                                                PendingRegisterWrite::create(
                                                    RegisterTarget::Drawing,
                                                    Some(&code),
                                                    None,
                                                    &request,
                                                ),
                                                on_error,
                                                reload,
                                            );
                                            new_drawing_number.set(String::new());
                                            new_drawing_rev.set(String::new());
                                        }
                                    },
                                    "Queue drawing"
                                }
                            },
                            RegisterKind::Welders => rsx! {
                                input {
                                    class: "inp",
                                    placeholder: "Name",
                                    value: "{new_welder_name}",
                                    oninput: move |e| new_welder_name.set(e.value()),
                                }
                                input {
                                    class: "inp",
                                    placeholder: "Phone (optional)",
                                    value: "{new_welder_phone}",
                                    oninput: move |e| new_welder_phone.set(e.value()),
                                }
                                button {
                                    class: "btn primary",
                                    disabled: new_welder_name().trim().is_empty(),
                                    onclick: {
                                        let code = project_code.clone();
                                        move |_| {
                                            let request = CreateWelderRequest {
                                                name: new_welder_name().trim().to_string(),
                                                dob: None,
                                                id_number: None,
                                                phone: nonempty(&new_welder_phone()),
                                                notes: None,
                                                status: None,
                                            };
                                            enqueue(
                                                api.read().clone(),
                                                store.read().clone(),
                                                // The roster is company-wide; the project is carried
                                                // only so a cache drop can name it.
                                                PendingRegisterWrite::create(
                                                    RegisterTarget::Welder,
                                                    Some(&code),
                                                    None,
                                                    &request,
                                                ),
                                                on_error,
                                                reload,
                                            );
                                            new_welder_name.set(String::new());
                                            new_welder_phone.set(String::new());
                                        }
                                    },
                                    "Queue welder"
                                }
                            },
                            RegisterKind::Certificates => rsx! {
                                // A certificate needs a welder, a process and a test date — none
                                // of which a one-line form can invent honestly. Point at the
                                // .NET editor until its Dioxus twin exists rather than queue a
                                // row the server will refuse for invented values.
                                p { class: "page-sub",
                                    "Certificates are added from the welder's own screen, where the process, "
                                    "position and test date can be entered together. Editing and deleting an "
                                    "existing certificate works here."
                                }
                            },
                        }
                    }
                }
            }

            // -------------------------------------------------------- edit row form
            if let Some(edit) = editing() {
                div { class: "card",
                    header {
                        h2 { "Edit {edit.kind.label().to_lowercase().trim_end_matches('s')} #{edit.id}" }
                    }
                    div { class: "card-body", style: "display:flex;flex-direction:column;gap:8px",
                        p { class: "page-sub",
                            "The change is queued and sent with version {edit.version}. If somebody else "
                            "changed this row first, the queue will ask which version to keep."
                        }
                        input {
                            class: "inp",
                            value: "{editing_primary}",
                            oninput: move |e| editing_primary.set(e.value()),
                        }
                        input {
                            class: "inp",
                            value: "{editing_secondary}",
                            oninput: move |e| editing_secondary.set(e.value()),
                        }
                        div { class: "filters",
                            button {
                                class: "btn primary",
                                onclick: {
                                    let code = project_code.clone();
                                    move |_| {
                                        let Some(edit) = editing() else {
                                            return;
                                        };
                                        let primary = editing_primary().trim().to_string();
                                        let secondary = nonempty(&editing_secondary());
                                        match build_update(&edit, &primary, secondary, Some(&code)) {
                                            Some(write) => enqueue(
                                                api.read().clone(),
                                                store.read().clone(),
                                                Ok(write),
                                                on_error,
                                                reload,
                                            ),
                                            None => on_error
                                                .call("This change has no field to send.".into()),
                                        }
                                        editing.set(None);
                                    }
                                },
                                "Queue change"
                            }
                            button {
                                class: "btn danger",
                                onclick: {
                                    let code = project_code.clone();
                                    move |_| {
                                        let Some(edit) = editing() else {
                                            return;
                                        };
                                        match PendingRegisterWrite::delete(
                                            edit.kind.target(),
                                            Some(&code),
                                            edit.id,
                                            edit.version,
                                        ) {
                                            Ok(write) => enqueue(
                                                api.read().clone(),
                                                store.read().clone(),
                                                Ok(write),
                                                on_error,
                                                reload,
                                            ),
                                            Err(error) => on_error.call(error.to_string()),
                                        }
                                        editing.set(None);
                                    }
                                },
                                "Queue delete"
                            }
                            button {
                                class: "btn ghost",
                                onclick: move |_| editing.set(None),
                                "Cancel"
                            }
                        }
                    }
                }
            }

            // ---------------------------------------------------------------- rows
            if let Some(page) = pages.read().clone() {
                div { class: "card",
                    div { class: "tbl-wrap",
                        match page.items() {
                            RegisterPageItems::Materials(rows) => rsx! {
                                table { class: "tbl tbl-wide",
                                    thead { tr {
                                        th { "Heat" }
                                        th { "MTC" }
                                        th { "Grade" }
                                        th { "Spec" }
                                        th { "Size" }
                                        th { "Qty" }
                                        th { "Location" }
                                        th { "" }
                                    } }
                                    tbody {
                                        for row in rows {
                                            tr { key: "{row.id}",
                                                td { "{row.heat_no}" }
                                                td { {or_dash(row.mtc_no.clone())} }
                                                td { {or_dash(row.grade.clone())} }
                                                td { {or_dash(row.spec.clone())} }
                                                td { {or_dash(row.size.clone())} }
                                                td { {row.qty.map(|q| q.to_string()).unwrap_or_else(|| "—".into())} }
                                                td { {or_dash(row.location.clone())} }
                                                td { class: "action-cell",
                                                    button {
                                                        class: "btn sm",
                                                        onclick: {
                                                            let row = row.clone();
                                                            move |_| {
                                                                start_editing(
                                                                    &mut editing,
                                                                    &mut editing_primary,
                                                                    &mut editing_secondary,
                                                                    RegisterKind::Materials,
                                                                    row.id,
                                                                    row.version,
                                                                    (row.heat_no.clone(), row.mtc_no.clone().unwrap_or_default()),
                                                                )
                                                            }
                                                        },
                                                        "Edit"
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            },
                            RegisterPageItems::Drawings(rows) => rsx! {
                                table { class: "tbl tbl-wide",
                                    thead { tr {
                                        th { "Number" }
                                        th { "Rev" }
                                        th { "Title" }
                                        th { "Discipline" }
                                        th { "Status" }
                                        th { "" }
                                    } }
                                    tbody {
                                        for row in rows {
                                            tr { key: "{row.id}",
                                                td { class: "mono", "{row.number}" }
                                                td { "{row.revision}" }
                                                td { {or_dash(row.title.clone())} }
                                                td { {or_dash(row.discipline.clone())} }
                                                td { crate::ui::Pill { tone: "neutral".to_string(), label: row.status.clone() } }
                                                td { class: "action-cell",
                                                    button {
                                                        class: "btn sm",
                                                        onclick: {
                                                            let row = row.clone();
                                                            move |_| {
                                                                start_editing(
                                                                    &mut editing,
                                                                    &mut editing_primary,
                                                                    &mut editing_secondary,
                                                                    RegisterKind::Drawings,
                                                                    row.id,
                                                                    row.version,
                                                                    (row.title.clone().unwrap_or_default(), row.revision.clone()),
                                                                )
                                                            }
                                                        },
                                                        "Edit"
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            },
                            RegisterPageItems::Welders(rows) => rsx! {
                                table { class: "tbl",
                                    thead { tr {
                                        th { "Name" }
                                        th { "Status" }
                                        th { "Phone" }
                                        th { "" }
                                    } }
                                    tbody {
                                        for row in rows {
                                            tr { key: "{row.id}",
                                                td { "{row.name}" }
                                                td { crate::ui::Pill { tone: "neutral".to_string(), label: row.status.clone() } }
                                                td { {or_dash(row.phone.clone())} }
                                                td { class: "action-cell",
                                                    button {
                                                        class: "btn sm",
                                                        onclick: {
                                                            let row = row.clone();
                                                            move |_| {
                                                                start_editing(
                                                                    &mut editing,
                                                                    &mut editing_primary,
                                                                    &mut editing_secondary,
                                                                    RegisterKind::Welders,
                                                                    row.id,
                                                                    row.version,
                                                                    (row.name.clone(), row.phone.clone().unwrap_or_default()),
                                                                )
                                                            }
                                                        },
                                                        "Edit"
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            },
                            RegisterPageItems::Certificates(rows) => rsx! {
                                table { class: "tbl tbl-wide",
                                    thead { tr {
                                        th { "Welder" }
                                        th { "Discipline" }
                                        th { "Process" }
                                        th { "Position" }
                                        th { "Issuer no" }
                                        th { "Expiry" }
                                        th { "Status" }
                                        th { "" }
                                    } }
                                    tbody {
                                        for row in rows {
                                            tr { key: "{row.id}",
                                                td { class: "num", "{row.welder_id}" }
                                                td { "{row.discipline}" }
                                                td { "{row.process}" }
                                                td { "{row.position}" }
                                                td { class: "mono", {or_dash(row.issuer_cert_no.clone())} }
                                                td { class: "num",
                                                    {row.expiry_date.map(|d| d.to_string()).unwrap_or_else(|| "—".into())}
                                                }
                                                td { crate::ui::Pill { tone: "neutral".to_string(), label: row.status.clone() } }
                                                td { class: "action-cell",
                                                    button {
                                                        class: "btn sm",
                                                        onclick: {
                                                            let row = row.clone();
                                                            move |_| {
                                                                start_editing(
                                                                    &mut editing,
                                                                    &mut editing_primary,
                                                                    &mut editing_secondary,
                                                                    RegisterKind::Certificates,
                                                                    row.id,
                                                                    row.version,
                                                                    (row.code.clone(), row.issuer_cert_no.clone().unwrap_or_default()),
                                                                )
                                                            }
                                                        },
                                                        "Edit"
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            },
                        }
                    }
                    // Paging is stated, never implied: the table holds at most
                    // PAGE_SIZE rows, so the total and the position are the only
                    // honest answer to "is this everything?".
                    PagerBar {
                        page: page.page_no(),
                        total: page.total(),
                        page_size: page.page_size(),
                        on_go: move |wanted: i32| page_no.set(wanted),
                    }
                }
            } else if let Some(message) = load_error() {
                div { class: "card",
                    crate::ui::EmptyState {
                        title: "This register could not be loaded".to_string(),
                        detail: Some(message),
                    }
                }
            } else if loaded() {
                div { class: "card",
                    crate::ui::EmptyState {
                        title: format!("No {} yet", current.label().to_lowercase()),
                        detail: Some(
                            "Add one above, or import a workbook — the file is all-or-nothing, and a refusal names every broken row.".to_string()
                        ),
                    }
                }
            } else {
                div { class: "card", crate::ui::SkeletonRows { rows: 6 } }
            }
        }
    }
}

/// The paging strip under the table.
///
/// <para>It only exists when the server says there is more than one page. Stating
/// "1 of 1" under a complete register is noise; stating nothing under the first
/// 200 of 4,000 is a lie. The sidebar total comes from `PagedResult.total`, never
/// from `items.len()`.</para>
#[component]
fn PagerBar(
    page: i32,
    total: i32,
    page_size: i32,
    #[props(!default)] on_go: EventHandler<i32>,
) -> Element {
    let pages = page_count(total, page_size);
    if pages <= 1 {
        return rsx! {};
    }
    rsx! {
        div { class: "filters", style: "padding:10px 14px;border-top:1px solid var(--border)",
            span { class: "page-sub",
                "Page {page} of {pages} · "
                {crate::ui::counted(total.max(0) as usize, "row")}
                " on the server"
            }
            span { class: "spacer", style: "flex:1" }
            button {
                class: "btn sm",
                disabled: page <= 1,
                onclick: move |_| on_go.call(page - 1),
                "Previous"
            }
            button {
                class: "btn sm",
                disabled: page >= pages,
                onclick: move |_| on_go.call(page + 1),
                "Next"
            }
        }
    }
}

/// The import address of a register, or `None` when the register has no workbook
/// import at all.
///
/// <para>Two shapes differ from the collection and both are written out rather
/// than derived: certificates import company-wide at
/// `/api/v1/certificates:import` (the server declares that route on the app, not
/// under the group), and the welder roster has no import endpoint — a welder is
/// created one at a time, so `None` is the honest answer and the caller says so
/// instead of posting to a 404.</para>
fn import_path(kind: RegisterKind, project_code: &str) -> Option<String> {
    let code = urlencoding::encode(project_code);
    match kind {
        RegisterKind::Materials => Some(format!("/api/v1/projects/{code}/materials:import")),
        RegisterKind::Drawings => Some(format!("/api/v1/projects/{code}/drawings:import")),
        RegisterKind::Welders => None,
        RegisterKind::Certificates => Some("/api/v1/certificates:import".into()),
    }
}

/// Builds the PATCH for the row being edited.
///
/// <para>Only the fields this form actually shows are sent. The server treats an
/// absent field as "not mentioned", so a form that edits the phone number cannot
/// wipe the notes — the same presence rule the Excel import follows.</para>
fn build_update(
    edit: &Editing,
    primary: &str,
    secondary: Option<String>,
    project_code: Option<&str>,
) -> Option<PendingRegisterWrite> {
    let result = match edit.kind {
        RegisterKind::Materials => PendingRegisterWrite::update(
            RegisterTarget::Material,
            project_code,
            edit.id,
            &wms_contract::registers::UpdateMaterialRequest {
                version: edit.version,
                heat_no: nonempty(primary),
                mtc_no: secondary,
                description: None,
                grade: None,
                spec: None,
                size: None,
                qty: None,
                unit: None,
                received_date: None,
                location: None,
            },
        ),
        RegisterKind::Drawings => PendingRegisterWrite::update(
            RegisterTarget::Drawing,
            project_code,
            edit.id,
            &wms_contract::registers::UpdateDrawingRequest {
                version: edit.version,
                number: None,
                // The revision is the second half of the upsert key: clearing it
                // would move the row to a different row, so a blank field means
                // "leave it".
                revision: secondary,
                title: nonempty(primary),
                discipline: None,
                status: None,
                issue_date: None,
                received_date: None,
                supersedes_id: None,
                notes: None,
            },
        ),
        RegisterKind::Welders => PendingRegisterWrite::update(
            RegisterTarget::Welder,
            project_code,
            edit.id,
            &UpdateWelderRequest {
                version: edit.version,
                name: nonempty(primary),
                dob: None,
                id_number: None,
                phone: secondary,
                notes: None,
                status: None,
            },
        ),
        RegisterKind::Certificates => PendingRegisterWrite::update(
            RegisterTarget::Certificate,
            project_code,
            edit.id,
            &wms_contract::registers::UpdateCertificateRequest {
                version: edit.version,
                discipline: None,
                process: None,
                position: None,
                code: nonempty(primary),
                date_of_test: None,
                valid_until: None,
                base_metal: None,
                od_range: None,
                thickness_range: None,
                backing: None,
                consumable_range: None,
                expiry_date: None,
                issuer_cert_no: secondary,
                wqt_ref: None,
                issued_in_project: None,
                origin: None,
                qualified_position: None,
                note: None,
            },
        ),
    };
    result.ok()
}

/// Puts a row's current values into the edit form. The text lives in its own
/// signals rather than in `Editing`, so the form edits exactly what it shows and
/// builds its request from the same values the person is looking at.
fn start_editing(
    editing: &mut Signal<Option<Editing>>,
    primary: &mut Signal<String>,
    secondary: &mut Signal<String>,
    kind: RegisterKind,
    id: i64,
    version: i32,
    values: (String, String),
) {
    primary.set(values.0);
    secondary.set(values.1);
    editing.set(Some(Editing { kind, id, version }));
}

/// Enqueues a write, drains the queue, then asks the screen to reload.
///
/// <para>The drain is attempted immediately because most of the time the server IS
/// reachable and the person should see their row. When it is not, the entry stays
/// queued and the header's queue counter is the honest answer.</para>
fn enqueue(
    client: Arc<WmsApi>,
    local: Arc<SqliteStore>,
    write: Result<PendingRegisterWrite, serde_json::Error>,
    on_error: EventHandler<String>,
    mut reload: Signal<u32>,
) {
    spawn(async move {
        match write {
            Ok(write) => {
                if let Err(error) = local.enqueue(client.stamp_entry(write.to_entry())).await {
                    on_error.call(error.to_string());
                }
                if let Err(error) = client.drain_outbox(local.as_ref()).await {
                    on_error.call(error.to_string());
                }
            }
            Err(error) => on_error.call(error.to_string()),
        }
        reload += 1;
    });
}

/// Load one register page. A free function rather than a closure because BOTH
/// Refresh and the initial effect call it, and a `move` closure can only be consumed once.
struct RegisterLoadUi {
    pages: Signal<Option<RegisterPage>>,
    notice: Signal<Option<String>>,
    loaded: Signal<bool>,
    load_error: Signal<Option<String>>,
    page_no: Signal<i32>,
}

fn load_register(
    which: RegisterKind,
    code: String,
    page: i32,
    client: Arc<WmsApi>,
    local: Arc<SqliteStore>,
    ui: RegisterLoadUi,
    on_error: EventHandler<String>,
) {
    let RegisterLoadUi {
        mut pages,
        mut notice,
        mut loaded,
        mut load_error,
        mut page_no,
    } = ui;
    spawn(async move {
        load_error.set(None);
        // The cache key is derived from the SAME path and query the request uses,
        // through the shared `cache_keys::key_for`: the outbox invalidation drops
        // prefixes of that shape, so a hand-written key like
        // "register:materials:CODE" could never be dropped and the screen would
        // serve the pre-edit list forever.
        let (path, query) = list_request(which, &code, page);
        let key = wms_sync::cache_keys::key_for(&path, Some(&query));

        let fetched: Result<RegisterPage, ApiFailure> = match which {
            RegisterKind::Materials => client
                .materials(&code, page, PAGE_SIZE)
                .await
                .map(RegisterPage::Materials),
            RegisterKind::Drawings => client
                .drawings(&code, page, PAGE_SIZE)
                .await
                .map(RegisterPage::Drawings),
            RegisterKind::Welders => client
                .welders(page, PAGE_SIZE)
                .await
                .map(RegisterPage::Welders),
            RegisterKind::Certificates => client
                .certificates(page, PAGE_SIZE)
                .await
                .map(RegisterPage::Certificates),
        };

        match fetched {
            Ok(fresh) => {
                load_error.set(None);
                let total = fresh.total();
                let empty_page = fresh.items_len() == 0;
                let last_page = page_count(total, fresh.page_size());
                // The cached body is the server's own PagedResult shape (items and
                // total together), not a bare `items` array: an offline reader then
                // still knows whether what they see is the whole register or only
                // its first page.
                if let Some(bytes) = fresh.to_cached_bytes() {
                    let _ = local
                        .cache_put(wms_sync::CachedResponse {
                            resource_key: key,
                            body: bytes,
                            fetched_at: chrono::Utc::now(),
                        })
                        .await;
                }
                pages.set(Some(fresh));
                notice.set(None);
                // The page the reader asked for may no longer exist after a delete
                // or a shrinking register: the server answered with no rows and a
                // total that ends before this page. Going back to the last real
                // page is honest; an empty table under the register's name is not.
                if empty_page && page > last_page {
                    page_no.set(last_page);
                } else if empty_page {
                    // The register is genuinely empty. `None` is what the render
                    // reads as "nothing to tabulate", which draws the empty state
                    // instead of a header over no rows.
                    pages.set(None);
                }
            }
            // Only a transport failure falls back to cache: a 403 means access was
            // withdrawn, and showing yesterday's list would hide that.
            Err(failure) if failure.is_offline() => match local.cache_get(&key).await {
                Ok(Some(cached)) => {
                    match RegisterPage::from_cached_bytes(which, &cached.body) {
                        Some(cached_page) => pages.set(Some(cached_page)),
                        None => pages.set(None),
                    }
                    notice.set(Some(format!(
                        "Offline — showing the last cached page. {failure}"
                    )));
                }
                Ok(None) => {
                    pages.set(None);
                    notice.set(Some(format!("Offline and nothing cached yet. {failure}")));
                }
                Err(_) => {
                    pages.set(None);
                    notice.set(Some(format!(
                        "Offline and the cache could not be read. {failure}"
                    )));
                }
            },
            Err(failure) => {
                let message = failure.to_string();
                pages.set(None);
                load_error.set(Some(message.clone()));
                on_error.call(message);
            }
        }
        loaded.set(true);
    });
}

/// The list path and query of a register, kept as two halves because the cache key
/// needs them separate (`key_for` sorts the query). They must match what
/// `WmsApi` actually sends, or the cached entry never lines up with the
/// invalidation prefix.
fn list_request(kind: RegisterKind, project_code: &str, page: i32) -> (String, String) {
    let path = match kind {
        RegisterKind::Materials => format!(
            "/api/v1/projects/{}/materials",
            urlencoding::encode(project_code)
        ),
        RegisterKind::Drawings => format!(
            "/api/v1/projects/{}/drawings",
            urlencoding::encode(project_code)
        ),
        RegisterKind::Welders => "/api/v1/welders".to_string(),
        RegisterKind::Certificates => "/api/v1/certificates".to_string(),
    };
    (path, format!("page={page}&pageSize={PAGE_SIZE}"))
}

/// The line under the register's name. It states what is on screen AND, when the
/// server's total is larger than one page, says so in the same sentence — a screen
/// that showed "200 rows" for a 4,000-row register would be lying by omission.
fn rows_summary(page: &RegisterPage) -> String {
    let shown = page.items_len();
    let total = page.total();
    if total > shown as i32 {
        format!(
            "showing {shown} of {total} rows · page {} of {}",
            page.page_no(),
            page_count(total, page.page_size())
        )
    } else {
        crate::ui::counted(shown, "row")
    }
}

/// Pages a register needs at a given page size. `pageSize = 0` means "everything"
/// on the export path, which never reaches this screen, but a zero must not divide
/// by zero if it ever does.
fn page_count(total: i32, page_size: i32) -> i32 {
    if page_size <= 0 {
        return 1;
    }
    ((total + page_size - 1) / page_size).max(1)
}

/// A cell the workbook or the server left blank reads as "—", never as an
/// invisible nothing: an empty cell is indistinguishable from a drawing bug.
fn or_dash(value: Option<String>) -> String {
    match value {
        Some(text) if !text.trim().is_empty() => text,
        _ => "—".to_string(),
    }
}

/// Empty text means "not supplied", not "the empty string": the server treats a
/// blank phone as no phone, and sending "" would store one.
fn nonempty(value: &str) -> Option<String> {
    let trimmed = value.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

/// The export address of a register.
///
/// <para>Four addresses, four different shapes, and the server declares each one
/// separately: the three project registers export at `…:export` under their
/// collection, while the roster exports company-wide at `/api/v1/welders:export`
/// — a route with no query parameters, so appending `?template=false` would be a
/// parameter the handler does not declare. Certificates likewise export at
/// `/api/v1/certificates:export`.</para>
///
/// <para>The `?template=false` suffix IS explicit on the three registers that
/// accept it, because a template would silently download one example row in place
/// of the register.</para>
fn export_path(kind: RegisterKind, project_code: &str) -> String {
    let code = urlencoding::encode(project_code);
    match kind {
        RegisterKind::Materials => {
            format!("/api/v1/projects/{code}/materials:export?template=false")
        }
        RegisterKind::Drawings => {
            format!("/api/v1/projects/{code}/drawings:export?template=false")
        }
        RegisterKind::Welders => "/api/v1/welders:export".into(),
        RegisterKind::Certificates => "/api/v1/certificates:export?template=false".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The key the screen writes a read under must be the prefix the outbox drops
    /// after a write, or the register serves the pre-edit rows forever. The shared
    /// `cache_keys::key_for` and `invalidate_for` are the two halves of that rule.
    #[test]
    fn a_cached_register_key_sits_under_the_prefix_a_write_drops() {
        for kind in [
            RegisterKind::Materials,
            RegisterKind::Drawings,
            RegisterKind::Welders,
            RegisterKind::Certificates,
        ] {
            let (path, query) = list_request(kind, "P-1", 1);
            let key = wms_sync::cache_keys::key_for(&path, Some(&query));

            // Read is stored under the path+query the request actually uses.
            assert!(
                key.starts_with(&path),
                "{kind:?}: {key} does not start with {path}"
            );

            // A write to the same collection must drop it.
            let prefixes = wms_sync::cache_keys::invalidate_for("POST", &path, Some("P-1"));
            assert!(
                prefixes.iter().any(|prefix| key.starts_with(prefix)),
                "{kind:?}: no invalidation prefix covers {key}; got {prefixes:?}"
            );
        }
    }

    /// The old key was `register:{label}:{code}` — nothing in `invalidate_for`
    /// could ever produce that prefix, which is why a queued edit left the screen
    /// reading yesterday's rows.
    #[test]
    fn the_key_is_not_the_old_hand_written_register_shape() {
        let (path, query) = list_request(RegisterKind::Materials, "P-1", 2);
        let key = wms_sync::cache_keys::key_for(&path, Some(&query));
        assert!(!key.starts_with("register:"));
        assert_eq!(key, "/api/v1/projects/P-1/materials?page=2&pageSize=200");
    }

    #[test]
    fn materials_and_drawings_name_the_project_while_the_company_registers_do_not() {
        assert_eq!(
            list_request(RegisterKind::Materials, "W2M", 1).0,
            "/api/v1/projects/W2M/materials"
        );
        assert_eq!(
            list_request(RegisterKind::Drawings, "W2M", 1).0,
            "/api/v1/projects/W2M/drawings"
        );
        assert_eq!(
            list_request(RegisterKind::Welders, "W2M", 1).0,
            "/api/v1/welders"
        );
        assert_eq!(
            list_request(RegisterKind::Certificates, "W2M", 1).0,
            "/api/v1/certificates"
        );
    }

    /// `page` is part of the key: page 1 must not be served for page 2.
    #[test]
    fn each_page_gets_its_own_cache_key() {
        let first = list_request(RegisterKind::Welders, "P", 1);
        let second = list_request(RegisterKind::Welders, "P", 2);
        assert_ne!(
            wms_sync::cache_keys::key_for(&first.0, Some(&first.1)),
            wms_sync::cache_keys::key_for(&second.0, Some(&second.1))
        );
    }

    /// The roster has an export but no import, and that export route declares no
    /// `template` parameter — appending one would be an unfamiliar query string
    /// the handler never asked for. The three project registers DO take
    /// `template=false`, and must say so explicitly so a template does not
    /// download in place of the data.
    #[test]
    fn each_register_exports_at_its_own_address() {
        assert_eq!(
            export_path(RegisterKind::Materials, "P-1"),
            "/api/v1/projects/P-1/materials:export?template=false"
        );
        assert_eq!(
            export_path(RegisterKind::Drawings, "P-1"),
            "/api/v1/projects/P-1/drawings:export?template=false"
        );
        assert_eq!(
            export_path(RegisterKind::Certificates, "P-1"),
            "/api/v1/certificates:export?template=false"
        );

        let roster = export_path(RegisterKind::Welders, "P-1");
        assert_eq!(roster, "/api/v1/welders:export");
        assert!(
            !roster.contains('?'),
            "the roster export declares no query parameters"
        );
    }

    /// Welders and certificates export company-wide, so the project code must not
    /// leak into the path: a project-scoped address there would be a 404.
    #[test]
    fn a_company_wide_export_does_not_name_a_project() {
        for kind in [RegisterKind::Welders, RegisterKind::Certificates] {
            assert!(!export_path(kind, "P-1").contains("P-1"), "{kind:?}");
        }
    }

    #[test]
    fn a_project_code_is_url_encoded_in_both_paths() {
        assert!(
            list_request(RegisterKind::Materials, "A B/C", 1)
                .0
                .contains("A%20B%2FC")
        );
        assert!(export_path(RegisterKind::Drawings, "A B/C").contains("A%20B%2FC"));
    }

    #[test]
    fn pages_needed_is_a_ceiling_division() {
        assert_eq!(page_count(0, 200), 1);
        assert_eq!(page_count(1, 200), 1);
        assert_eq!(page_count(200, 200), 1);
        assert_eq!(page_count(201, 200), 2);
        assert_eq!(page_count(4000, 200), 20);
        // pageSize=0 means "everything" on the export path; it must not divide by
        // zero if it ever reaches this screen.
        assert_eq!(page_count(10, 0), 1);
    }

    /// The PageHead must never present one page as the whole register.
    #[test]
    fn the_summary_says_how_many_rows_are_hidden() {
        let page = RegisterPage::Welders(PagedResult::new(Vec::new(), 4000, 1, 200));
        let summary = rows_summary(&page);
        assert!(summary.contains("of 4000"), "{summary}");
        assert!(summary.contains("page 1 of 20"), "{summary}");
    }

    #[test]
    fn a_complete_register_just_states_its_row_count() {
        let page = RegisterPage::Certificates(PagedResult::new(Vec::new(), 0, 1, 200));
        assert_eq!(rows_summary(&page), "0 rows");
    }

    /// The cache body is the server's `PagedResult`, so an offline read keeps the
    /// total — the offline screen can still say "200 of 4,000", not "4,000 rows".
    #[test]
    fn the_cached_body_round_trips_the_page_total() {
        let page = RegisterPage::Welders(PagedResult::new(Vec::new(), 4000, 3, 200));
        let bytes = page.to_cached_bytes().expect("serializes");
        // The wire shape is the server's own: snake_case Rust fields would mean the
        // cache and the response could never be read by the same code.
        let raw: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(raw["total"], 4000);
        assert_eq!(raw["page"], 3);
        assert_eq!(raw["pageSize"], 200);

        let restored =
            RegisterPage::from_cached_bytes(RegisterKind::Welders, &bytes).expect("deserializes");
        assert_eq!(restored.total(), 4000);
        assert_eq!(restored.page_no(), 3);
        assert_eq!(restored.page_size(), 200);
    }

    /// A body cached for another register must not be rendered under these
    /// columns; the typed enum makes that a parse failure rather than a misread.
    #[test]
    fn a_welder_body_does_not_parse_as_a_certificate_page() {
        // A welder row is missing the certificate fields, so the certificate
        // variant cannot claim it — the parse fails and the screen shows nothing
        // rather than a certificate table full of blanks.
        let body = serde_json::json!({
            "items": [{
                "id": 1, "name": "A", "status": "Active", "version": 1,
                "createdAt": "2026-01-01T00:00:00Z", "updatedAt": "2026-01-01T00:00:00Z"
            }],
            "total": 1, "page": 1, "pageSize": 200,
            "pageCount": 1, "hasMore": false, "isEmpty": false
        });
        let bytes = serde_json::to_vec(&body).unwrap();
        assert!(RegisterPage::from_cached_bytes(RegisterKind::Welders, &bytes).is_some());
        assert!(RegisterPage::from_cached_bytes(RegisterKind::Certificates, &bytes).is_none());
    }
}
