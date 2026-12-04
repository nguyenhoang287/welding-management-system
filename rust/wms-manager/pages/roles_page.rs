use super::super::*;

#[component]
pub(crate) fn RolesPage(
    is_sqlite: bool,
    can_manage: bool,
    roles: Vec<core::AppRoleRecord>,
    loaded: bool,
    busy: Option<&'static str>,
    on_reload: EventHandler<()>,
    on_create: EventHandler<(String, String, Vec<String>)>,
    on_update: EventHandler<(i64, String, String, bool, Vec<String>)>,
    on_delete: EventHandler<i64>,
) -> Element {
    let mut dialog = use_signal(|| None::<RoleDraft>);
    let mut dialog_error = use_signal(|| None::<String>);
    let mut pending_delete = use_signal(|| None::<RoleConfirm>);

    if !can_manage {
        return rsx! {
            PageHead {
                title: "Roles",
                sub: Some("The project-role catalogue and its permission set".into()),
            }
            Forbidden {
                title: "This screen needs the roles.manage permission.",
                detail: Some(
                    "Your manager roles do not grant it; ask a SuperAdmin to assign it.".into(),
                ),
            }
        };
    }

    let role_rows: Vec<Row> = roles
        .iter()
        .map(|role| {
            let for_edit = role.clone();
            let for_delete = role.clone();
            Row::new(
                role.id.to_string(),
                vec![
                    Cell::mono(role.key.clone()),
                    Cell::text(role.name.clone()),
                    Cell::pill(
                        if role.is_system {
                            PillTone::Info
                        } else {
                            PillTone::Neutral
                        },
                        if role.is_system { "System" } else { "—" },
                    ),
                    Cell::pill(
                        if role.is_active {
                            PillTone::Ok
                        } else {
                            PillTone::Neutral
                        },
                        if role.is_active { "Active" } else { "Inactive" },
                    ),
                    Cell::num(role.member_count.to_string()),
                    // Counted against the CODE catalogue, the same keys the
                    // dialog offers — never against whatever the row holds.
                    Cell::num(format!(
                        "{}/{}",
                        role.permissions.iter().filter(|key| is_known(key)).count(),
                        ALL_KEYS.len()
                    )),
                ],
            )
            .with_action(rsx! {
                div { class: "card-actions",
                    button {
                        class: "btn ghost sm",
                        disabled: busy.is_some(),
                        onclick: move |_| {
                            dialog_error.set(None);
                            dialog.set(Some(RoleDraft {
                                id: Some(for_edit.id),
                                name: for_edit.name.clone(),
                                description: for_edit.description.clone(),
                                is_active: for_edit.is_active,
                                is_system: for_edit.is_system,
                                // Unknown keys cannot be checked (they are not
                                // in the catalogue) and the backend drops them
                                // on write anyway.
                                keys: for_edit
                                    .permissions
                                    .iter()
                                    .filter(|key| is_known(key))
                                    .cloned()
                                    .collect(),
                            }));
                        },
                        "Edit…"
                    }
                    if role.is_system {
                        span { class: "pill neutral", "System — update only" }
                    } else if role.member_count > 0 {
                        span { class: "pill neutral", "In use" }
                    } else {
                        button {
                            class: "btn ghost sm",
                            disabled: busy.is_some(),
                            onclick: move |_| {
                                pending_delete.set(Some(RoleConfirm {
                                    id: for_delete.id,
                                    name: for_delete.name.clone(),
                                }));
                            },
                            "Delete…"
                        }
                    }
                }
            })
        })
        .collect();

    let mut toggle_key = move |key: &'static str| {
        if let Some(mut draft) = dialog() {
            if draft.keys.contains(key) {
                draft.keys.remove(key);
            } else {
                draft.keys.insert(key.to_string());
            }
            dialog.set(Some(draft));
        }
    };

    let submit_role = move |_| {
        dialog_error.set(None);
        let Some(draft) = dialog() else {
            return;
        };
        let name = draft.name.trim().to_string();
        if name.is_empty() {
            dialog_error.set(Some("Enter a role name.".into()));
            return;
        }
        // The catalogue is code: anything outside ALL_KEYS is dropped here AND
        // at the backend (belt and braces), so a stale table row can never
        // widen a role through this screen.
        let keys: Vec<String> = draft
            .keys
            .iter()
            .filter(|key| is_known(key))
            .cloned()
            .collect();
        let description = draft.description.trim().to_string();
        match draft.id {
            None => on_create.call((name, description, keys)),
            Some(id) => on_update.call((id, name, description, draft.is_active, keys)),
        }
        dialog.set(None);
    };

    let editing = dialog();
    let groups = perm_groups();

    rsx! {
        PageHead {
            title: "Roles",
            sub: Some("A role's permission set applies to every member of every project that uses it, immediately on save.".into()),
            button {
                class: "btn",
                disabled: busy.is_some(),
                onclick: move |_| on_reload.call(()),
                "Refresh"
            }
            button {
                class: "btn primary",
                disabled: busy.is_some(),
                onclick: move |_| {
                    dialog_error.set(None);
                    dialog.set(Some(RoleDraft {
                        id: None,
                        name: String::new(),
                        description: String::new(),
                        is_active: true,
                        is_system: false,
                        keys: BTreeSet::new(),
                    }));
                },
                "Create role…"
            }
        }

        if is_sqlite {
            ServerBanner { tone: PillTone::Warn, text: SQLITE_MIRROR_TEXT.to_string() }
        }

        Card {
            title: "Role catalogue".to_string(),
            hint: Some("System roles come with the schema: they can be updated, never deleted. A role with members cannot be deleted either — remove its members first.".into()),
            flush: true,
            if !loaded {
                Skeleton { rows: 4 }
            } else if roles.is_empty() {
                EmptyState {
                    title: "No project roles yet".to_string(),
                    detail: Some("Create a role, tick the permissions it grants, then assign it on the Members screen.".into()),
                }
            } else {
                Table {
                    columns: vec![
                        "Key".into(),
                        "Name".into(),
                        "System".into(),
                        "Active".into(),
                        "Members".into(),
                        "Permissions".into(),
                    ],
                    rows: role_rows,
                    wide: true,
                }
            }
        }

        if let Some(draft) = editing {
            Dialog {
                title: if draft.id.is_some() {
                    format!("Edit role {}", draft.name)
                } else {
                    "Create a project role".to_string()
                },
                detail: Some("The permission set applies to every member immediately after saving.".into()),
                on_close: move |_| dialog.set(None),
                children: rsx! {
                    if let Some(error) = dialog_error() {
                        div { class: "banner bad", role: "alert",
                            span { class: "dot", "aria-hidden": "true" }
                            span { class: "banner-text", "{error}" }
                        }
                    }
                    Field {
                        label: "Role name".to_string(),
                        TextInput {
                            value: "{draft.name}",
                            aria_label: Some("Role name".into()),
                            oninput: move |value| {
                                if let Some(mut next) = dialog() {
                                    next.name = value;
                                    dialog.set(Some(next));
                                }
                            },
                        }
                    }
                    Field {
                        label: "Description".to_string(),
                        hint: Some("One line on what this role is for.".into()),
                        TextInput {
                            value: "{draft.description}",
                            aria_label: Some("Description".into()),
                            oninput: move |value| {
                                if let Some(mut next) = dialog() {
                                    next.description = value;
                                    dialog.set(Some(next));
                                }
                            },
                        }
                    }
                    Checkbox {
                        label: "Active (assignable to members)".to_string(),
                        checked: draft.is_active,
                        onchange: move |checked| {
                            if let Some(mut next) = dialog() {
                                next.is_active = checked;
                                dialog.set(Some(next));
                            }
                        },
                    }
                    div { style: "display:flex; flex-direction:column; gap:4px; padding-top:8px;",
                        p { class: "field-hint",
                            "Permissions come from the code catalogue ({ALL_KEYS_LEN} keys). Reserved keys stay assignable for migration continuity, but the server does not enforce them yet."
                        }
                        for (group, keys) in groups.into_iter() {
                            div { key: "{group}",
                                span { class: "field-label", "{group}" }
                                div { style: "display:flex; flex-direction:column; gap:2px; padding:4px 0;",
                                    for key in keys.into_iter() {
                                        Checkbox {
                                            key: "{key}",
                                            label: permission_checkbox_label(key),
                                            checked: draft.keys.contains(key),
                                            onchange: move |_| toggle_key(key),
                                        }
                                    }
                                }
                            }
                        }
                    }
                },
                footer: Some(rsx! {
                    button {
                        class: "btn",
                        r#type: "button",
                        disabled: busy.is_some(),
                        onclick: move |_| dialog.set(None),
                        "Cancel"
                    }
                    button {
                        class: "btn primary",
                        r#type: "button",
                        disabled: busy.is_some(),
                        onclick: submit_role,
                        if draft.id.is_some() {
                            if busy == Some("roles.update") { "Saving…" } else { "Save role" }
                        } else if busy == Some("roles.create") {
                            "Creating…"
                        } else {
                            "Create role"
                        }
                    }
                }),
            }
        }

        ConfirmDialog {
            open: pending_delete().is_some(),
            title: match pending_delete() {
                Some(role) => format!("Delete role {}", role.name),
                None => String::new(),
            },
            message: match pending_delete() {
                Some(role) => format!(
                    "The role \"{}\" and its permission set disappear. Only a role with no members can be deleted; this cannot be undone.",
                    role.name
                ),
                None => String::new(),
            },
            confirm_label: "Delete role".to_string(),
            danger: true,
            busy: busy.is_some(),
            on_confirm: move |_| {
                let which = pending_delete();
                pending_delete.set(None);
                if let Some(role) = which {
                    on_delete.call(role.id);
                }
            },
            on_cancel: move |_| pending_delete.set(None),
        }
    }
}
