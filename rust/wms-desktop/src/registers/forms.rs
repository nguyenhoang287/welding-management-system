//! Add-row and edit-row form cards for the four registers.

use std::sync::Arc;

use dioxus::prelude::*;
use wms_api::WmsApi;
use wms_contract::registers::CreateWelderRequest;
use wms_storage::SqliteStore;
use wms_sync::SyncStore;
use wms_sync::register_write::{PendingRegisterWrite, RegisterTarget};

use super::io::{build_update, enqueue};
use super::model::{Editing, OptionalEdits, RegisterKind, RegisterRow, nonempty};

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
    pub(super) quantity: Signal<String>,
    pub(super) issue_date: Signal<String>,
    pub(super) received_date: Signal<String>,
    pub(super) saving: Signal<bool>,
}

impl EditDrafts {
    pub(super) fn use_init() -> Self {
        Self {
            editing: use_signal(|| None::<Editing>),
            primary: use_signal(String::new),
            secondary: use_signal(String::new),
            quantity: use_signal(String::new),
            issue_date: use_signal(String::new),
            received_date: use_signal(String::new),
            saving: use_signal(|| false),
        }
    }

    pub(super) fn start_row(&mut self, row: &RegisterRow) {
        if (self.saving)() {
            return;
        }
        self.primary.set(row.edit_values.0.clone());
        self.secondary.set(row.edit_values.1.clone());
        self.quantity.set(row.edit.optional.quantity.clone());
        self.issue_date.set(row.edit.optional.issue_date.clone());
        self.received_date
            .set(row.edit.optional.received_date.clone());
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
    mut reload: Signal<u32>,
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
                    value: "{drafts.primary}", disabled: (drafts.saving)(),
                    oninput: move |e| drafts.primary.set(e.value()),
                }
                input {
                    class: "inp",
                    value: "{drafts.secondary}", disabled: (drafts.saving)(),
                    oninput: move |e| drafts.secondary.set(e.value()),
                }
                if edit.kind == RegisterKind::Materials {
                    label {
                        "Quantity"
                        input { class: "inp", inputmode: "decimal", value: "{drafts.quantity}", disabled: (drafts.saving)(),
                            placeholder: "Blank clears the quantity",
                            oninput: move |e| drafts.quantity.set(e.value()),
                        }
                    }
                }
                if edit.kind == RegisterKind::Drawings {
                    label {
                        "Issue date (YYYY-MM-DD)"
                        input { class: "inp", value: "{drafts.issue_date}", disabled: (drafts.saving)(),
                            placeholder: "Blank clears the date",
                            oninput: move |e| drafts.issue_date.set(e.value()),
                        }
                    }
                }
                if matches!(edit.kind, RegisterKind::Materials | RegisterKind::Drawings) {
                    label {
                        "Received date (YYYY-MM-DD)"
                        input { class: "inp", value: "{drafts.received_date}", disabled: (drafts.saving)(),
                            placeholder: "Blank clears the date",
                            oninput: move |e| drafts.received_date.set(e.value()),
                        }
                    }
                }
                div { class: "filters",
                    button {
                        class: "btn primary",
                        disabled: (drafts.saving)(),
                        onclick: move |_| {
                            if (drafts.saving)() { return; }
                            let Some(edit) = (drafts.editing)() else {
                                return;
                            };
                            let primary = (drafts.primary)().trim().to_string();
                            let secondary = nonempty(&(drafts.secondary)());
                            let optional = OptionalEdits {
                                quantity: (drafts.quantity)(),
                                issue_date: (drafts.issue_date)(),
                                received_date: (drafts.received_date)(),
                            };
                            match build_update(&edit, &primary, secondary, &optional, Some(&code_update)) {
                                Ok(write) => {
                                    let client = api.read().clone();
                                    let local = store.read().clone();
                                    drafts.saving.set(true);
                                    spawn(async move {
                                        let queued = local.enqueue(client.stamp_entry(write.to_entry())).await;
                                        drafts.saving.set(false);
                                        if let Err(error) = queued {
                                            on_error.call(format!("Could not save the draft locally: {error}"));
                                            return;
                                        }
                                        drafts.editing.set(None);
                                        if let Err(error) = client.drain_outbox(local.as_ref()).await {
                                            on_error.call(error.to_string());
                                        }
                                        reload += 1;
                                    });
                                }
                                Err(error) => on_error.call(error),
                            }
                        },
                        if (drafts.saving)() { "Saving locally..." } else { "Queue change" }
                    }
                    button {
                        class: "btn danger",
                        disabled: (drafts.saving)(),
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
                        disabled: (drafts.saving)(),
                        onclick: move |_| drafts.editing.set(None),
                        "Cancel"
                    }
                }
            }
        }
    }
}
