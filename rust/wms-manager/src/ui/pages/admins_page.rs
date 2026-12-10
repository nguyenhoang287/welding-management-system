use super::super::*;

#[component]
pub(crate) fn AdminsPage(
    admins: Vec<core::AdminUser>,
    loaded: bool,
    can_manage: bool,
    self_user_id: i64,
    busy: Option<&'static str>,
    on_reload: EventHandler<()>,
    on_create: EventHandler<(String, String, String, bool)>,
    on_set_active: EventHandler<(i64, String, bool, bool)>,
    on_set_super: EventHandler<(i64, String, bool, bool)>,
    on_edit_display: EventHandler<(i64, String, bool, bool)>,
    on_reset_password: EventHandler<(i64, String)>,
    on_unlock: EventHandler<i64>,
    roles: Vec<AdminRoleRecord>,
    grants_editor: Option<(i64, Vec<i64>, Vec<String>)>,
    on_open_grants: EventHandler<i64>,
    on_save_grants: EventHandler<(i64, Vec<i64>, Vec<String>)>,
    on_close_grants: EventHandler<()>,
) -> Element {
    let mut create_open = use_signal(|| false);
    let mut edit_for = use_signal(|| None::<core::AdminUser>);
    let mut edit_display = use_signal(String::new);
    let mut reset_for = use_signal(|| None::<core::AdminUser>);
    let mut reset_password = use_signal(String::new);
    let mut grant_role_ids = use_signal(std::collections::BTreeSet::<i64>::new);
    let mut grant_permissions = use_signal(std::collections::BTreeSet::<String>::new);
    let mut new_username = use_signal(String::new);
    let mut new_display = use_signal(String::new);
    let mut new_password = use_signal(String::new);
    let mut new_super = use_signal(|| false);
    let mut create_error = use_signal(|| None::<String>);
    let mut grant_editor = use_signal(|| grants_editor.clone());
    let role_list: Vec<(i64, String)> = roles
        .iter()
        .map(|role| {
            (
                role.id,
                format!("{} — {} holder(s)", role.name, role.member_count),
            )
        })
        .collect();
    let mut pending = use_signal(|| None::<AdminConfirm>);

    if !can_manage {
        return rsx! {
            PageHead {
                title: "Admin accounts",
                sub: Some("Who may open this manager".into()),
            }
            Forbidden {
                title: "This screen needs the admins.manage permission.",
                detail: Some(
                    "Your manager roles do not grant it; ask a SuperAdmin to assign it.".into(),
                ),
            }
        };
    }

    let now = Utc::now();
    let grants_editor_ref = grants_editor.clone();
    let _roles_for_dialog = roles.clone();
    let rows: Vec<Row> = admins
        .iter()
        .map(|user| {
            let is_self = user.id == self_user_id;
            // A locked-but-active account is neither Active nor Disabled: it
            // exists and cannot sign in for a while. The pill says which.
            let state = if !user.is_active {
                (PillTone::Neutral, "Disabled")
            } else if user.locked_until.is_some_and(|until| until > now) {
                (PillTone::Warn, "Locked")
            } else {
                (PillTone::Ok, "Active")
            };
            let mut cells = vec![
                Cell::text(user.username.clone()),
                Cell::text(user.display_name.clone()),
                Cell::pill(
                    if user.is_superadmin {
                        PillTone::Info
                    } else {
                        PillTone::Neutral
                    },
                    if user.is_superadmin {
                        "SuperAdmin"
                    } else {
                        "Admin"
                    },
                ),
                Cell::pill(state.0, state.1),
                Cell::text(
                    user.last_login_at
                        .map(fmt_utc)
                        .unwrap_or_else(|| "Never".into()),
                ),
                Cell::text(fmt_utc(user.created_at)),
            ];
            if user.failed_attempts > 0 {
                cells.push(Cell::num(user.failed_attempts.to_string()));
            }

            let action = if is_self {
                // The database guard refuses self-changes anyway ("cannot
                // disable yourself"); showing dead buttons would be worse
                // than saying why the row has none.
                let for_self = user.clone();
                rsx! {
                    div { class: "card-actions",
                        button {
                            class: "btn ghost sm",
                            disabled: busy.is_some(),
                            onclick: move |_| {
                                edit_display.set(for_self.display_name.clone());
                                edit_for.set(Some(for_self.clone()));
                            },
                            "Sửa tên…"
                        }
                        span { class: "pill neutral", "This is you" }
                    }
                }
            } else {
                let for_deactivate = user.clone();
                let for_unlock = user.clone();
                let for_edit = user.clone();
                let for_reset = user.clone();
                let for_activate = user.clone();
                let for_super = user.clone();
                let value = grants_editor_ref.clone();
                let for_grants = user.clone();
                rsx! {
                    div { class: "card-actions",
                        button {
                            class: "btn ghost sm",
                            disabled: busy.is_some(),
                            onclick: move |_| {
                                let existing = value.clone().unwrap_or((
                                    for_grants.id, Vec::new(), Vec::new()
                                ));
                                grant_role_ids.set(existing.1.into_iter().collect());
                                grant_permissions.set(existing.2.into_iter().collect());
                                on_open_grants.call(for_grants.id);
                            },
                            "Grants…"
                        }
                        button {
                            class: "btn ghost sm",
                            disabled: busy.is_some(),
                            onclick: move |_| {
                                edit_display.set(for_edit.display_name.clone());
                                edit_for.set(Some(for_edit.clone()));
                            },
                            "Sửa tên…"
                        }
                        button {
                            class: "btn ghost sm",
                            disabled: busy.is_some(),
                            onclick: move |_| {
                                reset_password.set(String::new());
                                reset_for.set(Some(for_reset.clone()));
                            },
                            "Đặt mật khẩu…"
                        }
                        if user.failed_attempts > 0 || user.locked_until.is_some() {
                            button {
                                class: "btn ghost sm",
                                disabled: busy.is_some(),
                                onclick: move |_| on_unlock.call(for_unlock.id),
                                "Mở khoá"
                            }
                        }
                        if user.is_active {
                            button {
                                class: "btn ghost sm",
                                disabled: busy.is_some(),
                                onclick: move |_| {
                                    pending.set(Some(AdminConfirm::Deactivate {
                                        user: for_deactivate.clone(),
                                    }));
                                },
                                "Deactivate…"
                            }
                        } else {
                            // Activation is not destructive: one press, no dialog.
                            button {
                                class: "btn ghost sm",
                                disabled: busy.is_some(),
                                onclick: move |_| {
                                    on_set_active.call((
                                        for_activate.id,
                                        for_activate.display_name.clone(),
                                        true,
                                        for_activate.is_superadmin,
                                    ));
                                },
                                "Activate"
                            }
                        }
                        if user.is_superadmin {
                            button {
                                class: "btn ghost sm",
                                disabled: busy.is_some(),
                                onclick: move |_| {
                                    pending.set(Some(AdminConfirm::RevokeSuper {
                                        user: for_super.clone(),
                                    }));
                                },
                                "Revoke SuperAdmin…"
                            }
                        } else {
                            button {
                                class: "btn ghost sm",
                                disabled: busy.is_some(),
                                onclick: move |_| {
                                    pending.set(Some(AdminConfirm::GrantSuper {
                                        user: for_super.clone(),
                                    }));
                                },
                                "Grant SuperAdmin…"
                            }
                        }
                    }
                }
            };

            Row::new(user.id.to_string(), cells).with_action(action)
        })
        .collect();

    let confirm_open = pending().is_some();
    let (confirm_title, confirm_message, confirm_label) = match pending() {
        Some(AdminConfirm::Deactivate { user }) => (
            format!("Deactivate {}", user.username),
            "The account can no longer sign in, and every manager session it holds is revoked immediately. You cannot deactivate yourself, and the manager refuses to weaken the last active SuperAdmin.".to_string(),
            "Deactivate".to_string(),
        ),
        Some(AdminConfirm::RevokeSuper { user }) => (
            format!("Revoke SuperAdmin from {}", user.username),
            "The account keeps signing in but loses the bypass-everything role. Make sure another active SuperAdmin remains — the manager refuses to weaken the last one.".to_string(),
            "Revoke SuperAdmin".to_string(),
        ),
        Some(AdminConfirm::GrantSuper { user }) => (
            format!("Grant SuperAdmin to {}", user.username),
            "SuperAdmin bypasses every permission check in this manager, including account changes and production backups.".to_string(),
            "Grant SuperAdmin".to_string(),
        ),
        None => (String::new(), String::new(), String::new()),
    };

    let submit_create = move |_| {
        create_error.set(None);
        let name = new_username().trim().to_string();
        let display = new_display().trim().to_string();
        let pass = new_password();
        if name.is_empty() || pass.chars().count() < 8 {
            create_error.set(Some(
                "A username is required and the password needs at least 8 characters.".into(),
            ));
            return;
        }
        on_create.call((name, pass, display, new_super()));
        // The dialog closes now and the password is dropped: the toast
        // reports the outcome, and a duplicate-name failure is re-openable
        // without the secret sitting in a box.
        new_password.set(String::new());
        new_super.set(false);
        create_open.set(false);
    };

    rsx! {
        PageHead {
            title: "Admin accounts",
            sub: Some("Who may open this manager. Separate from the app's own accounts (app_user) — the two are never mixed.".into()),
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
                    create_error.set(None);
                    create_open.set(true);
                },
                "Create admin"
            }
        }

        Card {
            title: "Accounts",
            hint: Some("Deactivating revokes sessions immediately; the last active SuperAdmin cannot be weakened.".into()),
            flush: true,
            if !loaded {
                Skeleton { rows: 4 }
            } else if admins.is_empty() {
                EmptyState {
                    title: "No admin accounts".to_string(),
                    detail: Some("Create one with the button above.".into()),
                }
            } else {
                Table {
                    columns: vec![
                        "Username".into(),
                        "Display name".into(),
                        "Role".into(),
                        "State".into(),
                        "Last sign-in".into(),
                        "Created".into(),
                        "Failed".into(),
                    ],
                    rows,
                    wide: true,
                }
            }
        }

        if create_open() {
            Dialog {
                title: "Create an admin account".to_string(),
                detail: Some("Separate from the app's own accounts.".into()),
                on_close: move |_| create_open.set(false),
                children: rsx! {
                    if let Some(error) = create_error() {
                        div { class: "banner bad", role: "alert",
                            span { class: "dot", "aria-hidden": "true" }
                            span { class: "banner-text", "{error}" }
                        }
                    }
                    Field {
                        label: "Username".to_string(),
                        TextInput {
                            value: "{new_username}",
                            aria_label: Some("Username".into()),
                            oninput: move |value| new_username.set(value),
                        }
                    }
                    Field {
                        label: "Display name",
                        hint: Some("Empty means the username.".into()),
                        TextInput {
                            value: "{new_display}",
                            aria_label: Some("Display name".into()),
                            oninput: move |value| new_display.set(value),
                        }
                    }
                    Field {
                        label: "Password",
                        hint: Some("8–256 characters.".into()),
                        TextInput {
                            value: "{new_password}",
                            password: true,
                            aria_label: Some("Password".into()),
                            oninput: move |value| new_password.set(value),
                        }
                    }
                    Checkbox {
                        label: "SuperAdmin (bypasses every permission check)".to_string(),
                        checked: new_super(),
                        onchange: move |checked| new_super.set(checked),
                    }
                },
                footer: Some(rsx! {
                    button {
                        class: "btn",
                        r#type: "button",
                        disabled: busy.is_some(),
                        onclick: move |_| create_open.set(false),
                        "Cancel"
                    }
                    button {
                        class: "btn primary",
                        r#type: "button",
                        disabled: busy.is_some(),
                        onclick: submit_create,
                        if busy == Some("admins.create") { "Creating…" } else { "Create admin" }
                    }
                }),
            }
        }

        if grants_editor.is_some() {
            Dialog {
                title: "Panel roles and direct permissions".to_string(),
                detail: Some("Changing access revokes every manager session of this account. SuperAdmin already has the whole catalogue; the pickers apply to non-SuperAdmin accounts.".into()),
                on_close: move |_| grant_editor.set(None),
                children: rsx! {
                    for (role_id, role_label) in role_list.clone() {
                        Checkbox {
                            label: role_label,
                            checked: grant_editor().as_ref().is_some_and(|entry| entry.1.contains(&role_id)),
                            onchange: move |checked| {
                                let Some((id, mut roles, permissions)) = grant_editor() else { return };
                                if checked { roles.push(role_id); } else { roles.retain(|value| *value != role_id); }
                                grant_editor.set(Some((id, roles, permissions)));
                            },
                        }
                    }
                    for key in access::ALL_PERMISSIONS.iter() {
                        Checkbox {
                            label: format!("{} — {}", panel_permission_label(key), key),
                            checked: grant_editor().as_ref().is_some_and(|entry| entry.2.contains(&key.to_string())),
                            onchange: move |checked| {
                                let Some((id, roles, mut permissions)) = grant_editor() else { return };
                                if checked { permissions.push(key.to_string()); } else { permissions.retain(|value| value != *key); }
                                grant_editor.set(Some((id, roles, permissions)));
                            },
                        }
                    }
                },
                footer: Some(rsx! {
                    button {
                        class: "btn primary",
                        disabled: busy.is_some(),
                        onclick: move |_| {
                            if let Some((id, roles, permissions)) = grant_editor() {
                                on_save_grants.call((id, roles, permissions));
                            }
                            grant_editor.set(None);
                            on_close_grants.call(());
                        },
                        "Save grants"
                    }
                }),
            }
        }


        if edit_for().is_some() {
            Dialog {
                title: "Sửa tên hiển thị".to_string(),
                detail: Some("Thay đổi được áp dụng ngay và thu hồi phiên của tài khoản này.".into()),
                on_close: move |_| edit_for.set(None),
                children: rsx! {
                    Field {
                        label: "Tên hiển thị".to_string(),
                        TextInput {
                            value: "{edit_display}",
                            aria_label: Some("Display name".into()),
                            oninput: move |value| edit_display.set(value),
                        }
                    }
                },
                footer: Some(rsx! {
                    button { class: "btn", r#type: "button", onclick: move |_| edit_for.set(None), "Cancel" }
                    button {
                        class: "btn primary",
                        disabled: busy.is_some(),
                        onclick: move |_| {
                            if let Some(user) = edit_for() {
                                on_edit_display.call((
                                    user.id,
                                    edit_display(),
                                    user.is_active,
                                    user.is_superadmin,
                                ));
                            }
                            edit_for.set(None);
                        },
                        "Lưu"
                    }
                }),
            }
        }

        if reset_for().is_some() {
            Dialog {
                title: "Đặt mật khẩu mới".to_string(),
                detail: Some("Mọi phiên của tài khoản này sẽ bị thu hồi ngay.".into()),
                on_close: move |_| reset_for.set(None),
                children: rsx! {
                    Field {
                        label: "Mật khẩu mới (tối thiểu 8 ký tự)".to_string(),
                        TextInput {
                            value: "{reset_password}",
                            password: true,
                            aria_label: Some("New password".into()),
                            oninput: move |value| reset_password.set(value),
                        }
                    }
                },
                footer: Some(rsx! {
                    button { class: "btn", r#type: "button", onclick: move |_| reset_for.set(None), "Cancel" }
                    button {
                        class: "btn primary",
                        disabled: busy.is_some(),
                        onclick: move |_| {
                            if let Some(user) = reset_for() {
                                on_reset_password.call((user.id, reset_password()));
                            }
                            reset_for.set(None);
                        },
                        "Đặt lại"
                    }
                }),
            }
        }


        ConfirmDialog {
            open: confirm_open,
            title: confirm_title,
            message: confirm_message,
            confirm_label,
            danger: true,
            busy: busy.is_some(),
            on_confirm: move |_| {
                let which = pending();
                pending.set(None);
                match which {
                    Some(AdminConfirm::Deactivate { user }) => on_set_active.call((
                        user.id,
                        user.display_name.clone(),
                        false,
                        user.is_superadmin,
                    )),
                    Some(AdminConfirm::RevokeSuper { user }) => on_set_super.call((
                        user.id,
                        user.display_name.clone(),
                        false,
                        user.is_active,
                    )),
                    Some(AdminConfirm::GrantSuper { user }) => on_set_super.call((
                        user.id,
                        user.display_name.clone(),
                        true,
                        user.is_active,
                    )),
                    None => {}
                }
            },
            on_cancel: move |_| pending.set(None),
        }
    }
}
