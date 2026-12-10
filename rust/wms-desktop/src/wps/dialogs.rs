//! Row action panel and modal dialogs (New WPS, Clone revision) for the WPS sheet.

use dioxus::prelude::*;
use wms_contract::wps::{
    CreateWpsDocumentRequest, CreateWpsRevisionRequest, WpsRevisionActionRequest, WpsRevisionFields,
};
use wms_sync::register_write::{PendingRegisterWrite, RegisterTarget};

use crate::grid::GridWrite;

use super::actions::enqueue_write;
use super::model::WpsRow;

pub(super) fn render_row_menu(
    row: WpsRow,
    write: GridWrite,
    saving: Signal<bool>,
    mut menu_row: Signal<Option<WpsRow>>,
    mut cloning: Signal<Option<WpsRow>>,
    mut new_revision: Signal<String>,
    mut new_title: Signal<String>,
) -> Element {
    let rev = row.values.get("revision").cloned().unwrap_or_default();
    rsx! {
        div { class: "dc-picker-panel",
            div { class: "dc-picker-head",
                strong { "{row.wps_no} · Rev {rev}" }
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
                                            &WpsRevisionActionRequest {
                                                version: row.revision_version,
                                            },
                                        ),
                                        "Approved.",
                                        saving,
                                    );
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
                                            &WpsRevisionActionRequest {
                                                version: row.revision_version,
                                            },
                                        ),
                                        "Obsoleted.",
                                        saving,
                                    );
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
                                    );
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
                                );
                            }
                        },
                        "Delete this WPS"
                    }
                }
            }
        }
    }
}

pub(super) fn render_create_dialog(
    write: GridWrite,
    saving: Signal<bool>,
    mut creating: Signal<bool>,
    mut new_wps_no: Signal<String>,
    mut new_subcontractor: Signal<String>,
) -> Element {
    rsx! {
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
                        onclick: move |_| {
                            let subcontractor = new_subcontractor().trim().to_string();
                            enqueue_write(
                                write.clone(),
                                PendingRegisterWrite::create(
                                    RegisterTarget::Wps,
                                    Some(&write.project_code),
                                    None,
                                    &CreateWpsDocumentRequest {
                                        wps_no: new_wps_no().trim().to_string(),
                                        subcontractor: (!subcontractor.is_empty())
                                            .then_some(subcontractor),
                                    },
                                ),
                                "WPS created.",
                                saving,
                            );
                            creating.set(false);
                        },
                        "Create WPS"
                    }
                }
            }
        }
    }
}

pub(super) fn render_clone_dialog(
    row: WpsRow,
    write: GridWrite,
    saving: Signal<bool>,
    mut cloning: Signal<Option<WpsRow>>,
    mut new_revision: Signal<String>,
    mut new_title: Signal<String>,
) -> Element {
    let source_rev = row.values.get("revision").cloned().unwrap_or_default();
    rsx! {
        div {
            class: "scrim",
            onclick: move |_| cloning.set(None),
            div { class: "dialog", onclick: move |event| event.stop_propagation(),
                header { h2 { "New revision of {row.wps_no}" } }
                div { class: "dialog-body",
                    p { class: "page-sub",
                        if row.has_revision() {
                            "Every field is copied from Rev {source_rev}; the new revision starts as a Draft."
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
                    // Title is required by the server for every revision, so a
                    // head without a revision to copy from must collect it here.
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
                        onclick: move |_| {
                            let Some(row) = cloning() else { return };
                            enqueue_write(
                                write.clone(),
                                PendingRegisterWrite::create(
                                    RegisterTarget::WpsRevision,
                                    Some(&write.project_code),
                                    Some(row.document_id),
                                    &CreateWpsRevisionRequest {
                                        clone_from_revision_id: row
                                            .has_revision()
                                            .then_some(row.revision_id),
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
                        },
                        "Create revision"
                    }
                }
            }
        }
    }
}
