//! Add-row and edit-row form cards for the four registers.

use std::sync::Arc;

use dioxus::prelude::*;
use wms_api::WmsApi;
use wms_contract::registers::CreateWelderRequest;
use wms_storage::SqliteStore;
use wms_sync::register_write::{PendingRegisterWrite, RegisterTarget};

use super::io::{build_update, enqueue};
use super::model::{Editing, RegisterKind, RegisterRow, nonempty};

#[derive(Clone, Copy)]
pub(super) struct AddDrafts {
    pub(super) material_heat: Signal<String>,
    pub(super) material_grade: Signal<String>,
    pub(super) drawing_number: Signal<String>,
    pub(super) drawing_rev: Signal<String>,
    pub(super) welder_name: Signal<String>,
    pub(super) welder_phone: Signal<String>,
}

impl AddDrafts {
    pub(super) fn use_init() -> Self {
        Self {
            material_heat: use_signal(String::new),
            material_grade: use_signal(String::new),
            drawing_number: use_signal(String::new),
            drawing_rev: use_signal(String::new),
            welder_name: use_signal(String::new),
            welder_phone: use_signal(String::new),
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct EditDrafts {
    pub(super) editing: Signal<Option<Editing>>,
    pub(super) primary: Signal<String>,
    pub(super) secondary: Signal<String>,
}

impl EditDrafts {
    pub(super) fn use_init() -> Self {
        Self {
            editing: use_signal(|| None::<Editing>),
            primary: use_signal(String::new),
            secondary: use_signal(String::new),
        }
    }

    pub(super) fn start_row(&mut self, row: &RegisterRow) {
        self.primary.set(row.edit_values.0.clone());
        self.secondary.set(row.edit_values.1.clone());
        self.editing.set(Some(row.edit.clone()));
    }
}

pub(super) fn render_add_card(
    current: RegisterKind,
    project_code: &str,
    api: ReadSignal<Arc<WmsApi>>,
    store: ReadSignal<Arc<SqliteStore>>,
    mut drafts: AddDrafts,
    on_error: EventHandler<String>,
    reload: Signal<u32>,
) -> Element {
    let code = project_code.to_string();
    rsx! {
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
                                value: "{drafts.material_heat}",
                                oninput: move |e| drafts.material_heat.set(e.value()),
                            }
                            input {
                                class: "inp",
                                placeholder: "Grade (optional)",
                                value: "{drafts.material_grade}",
                                oninput: move |e| drafts.material_grade.set(e.value()),
                            }
                            button {
                                class: "btn primary",
                                disabled: (drafts.material_heat)().trim().is_empty(),
                                onclick: move |_| {
                                    let request = wms_contract::registers::CreateMaterialRequest {
                                        heat_no: (drafts.material_heat)().trim().to_string(),
                                        mtc_no: None,
                                        description: None,
                                        grade: nonempty(&(drafts.material_grade)()),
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
                                    drafts.material_heat.set(String::new());
                                    drafts.material_grade.set(String::new());
                                },
                                "Queue material"
                            }
                        },
                        RegisterKind::Drawings => rsx! {
                            input {
                                class: "inp",
                                placeholder: "Drawing number",
                                value: "{drafts.drawing_number}",
                                oninput: move |e| drafts.drawing_number.set(e.value()),
                            }
                            input {
                                class: "inp",
                                placeholder: "Revision",
                                value: "{drafts.drawing_rev}",
                                oninput: move |e| drafts.drawing_rev.set(e.value()),
                            }
                            button {
                                class: "btn primary",
                                disabled: (drafts.drawing_number)().trim().is_empty(),
                                onclick: move |_| {
                                    let request = wms_contract::registers::CreateDrawingRequest {
                                        number: (drafts.drawing_number)().trim().to_string(),
                                        revision: nonempty(&(drafts.drawing_rev)()),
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
                                    drafts.drawing_number.set(String::new());
                                    drafts.drawing_rev.set(String::new());
                                },
                                "Queue drawing"
                            }
                        },
                        RegisterKind::Welders => rsx! {
                            input {
                                class: "inp",
                                placeholder: "Name",
                                value: "{drafts.welder_name}",
                                oninput: move |e| drafts.welder_name.set(e.value()),
                            }
                            input {
                                class: "inp",
                                placeholder: "Phone (optional)",
                                value: "{drafts.welder_phone}",
                                oninput: move |e| drafts.welder_phone.set(e.value()),
                            }
                            button {
                                class: "btn primary",
                                disabled: (drafts.welder_name)().trim().is_empty(),
                                onclick: move |_| {
                                    let request = CreateWelderRequest {
                                        name: (drafts.welder_name)().trim().to_string(),
                                        dob: None,
                                        id_number: None,
                                        phone: nonempty(&(drafts.welder_phone)()),
                                        notes: None,
                                        status: None,
                                    };
                                    enqueue(
                                        api.read().clone(),
                                        store.read().clone(),
                                        PendingRegisterWrite::create(
                                            RegisterTarget::Welder,
                                            Some(&code),
                                            None,
                                            &request,
                                        ),
                                        on_error,
                                        reload,
                                    );
                                    drafts.welder_name.set(String::new());
                                    drafts.welder_phone.set(String::new());
                                },
                                "Queue welder"
                            }
                        },
                        RegisterKind::Certificates => rsx! {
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
    }
}

pub(super) fn render_edit_card(
    edit: Editing,
    project_code: &str,
    api: ReadSignal<Arc<WmsApi>>,
    store: ReadSignal<Arc<SqliteStore>>,
    mut drafts: EditDrafts,
    on_error: EventHandler<String>,
    reload: Signal<u32>,
) -> Element {
    let code_update = project_code.to_string();
    let code_delete = project_code.to_string();
    rsx! {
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
                    value: "{drafts.primary}",
                    oninput: move |e| drafts.primary.set(e.value()),
                }
                input {
                    class: "inp",
                    value: "{drafts.secondary}",
                    oninput: move |e| drafts.secondary.set(e.value()),
                }
                div { class: "filters",
                    button {
                        class: "btn primary",
                        onclick: move |_| {
                            let Some(edit) = (drafts.editing)() else {
                                return;
                            };
                            let primary = (drafts.primary)().trim().to_string();
                            let secondary = nonempty(&(drafts.secondary)());
                            match build_update(&edit, &primary, secondary, Some(&code_update)) {
                                Some(write) => enqueue(
                                    api.read().clone(),
                                    store.read().clone(),
                                    Ok(write),
                                    on_error,
                                    reload,
                                ),
                                None => on_error.call("This change has no field to send.".into()),
                            }
                            drafts.editing.set(None);
                        },
                        "Queue change"
                    }
                    button {
                        class: "btn danger",
                        onclick: move |_| {
                            let Some(edit) = (drafts.editing)() else {
                                return;
                            };
                            match PendingRegisterWrite::delete(
                                edit.kind.target(),
                                Some(&code_delete),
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
                            drafts.editing.set(None);
                        },
                        "Queue delete"
                    }
                    button {
                        class: "btn ghost",
                        onclick: move |_| drafts.editing.set(None),
                        "Cancel"
                    }
                }
            }
        }
    }
}
