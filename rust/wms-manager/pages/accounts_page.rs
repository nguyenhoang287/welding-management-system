use super::super::*;

#[component]
pub(crate) fn AccountsPage(
    is_sqlite: bool,
    can_manage: bool,
    users: Vec<core::AppUser>,
    loaded: bool,
    busy: Option<&'static str>,
    on_reload: EventHandler<()>,
    on_create: EventHandler<(String, String, AppRole, String)>,
    on_update: EventHandler<(i64, String, AppRole, bool)>,
    on_reset_password: EventHandler<(i64, String, String)>,
    on_unlock: EventHandler<i64>,
    on_revoke_all: EventHandler<(i64, String)>,
    on_view_sessions: EventHandler<(i64, String)>,
) -> Element {
    let mut create_open = use_signal(|| false);
    let mut new_username = use_signal(String::new);
    let mut new_display = use_signal(String::new);
    let mut new_password = use_signal(String::new);
    let mut new_role = use_signal(|| AppRole::Operator);
    let mut create_error = use_signal(|| None::<String>);

    let mut edit_for = use_signal(|| None::<core::AppUser>);
    let mut edit_display = use_signal(String::new);
    let mut edit_role = use_signal(|| AppRole::Operator);
    let mut edit_active = use_signal(|| false);
    let mut edit_error = use_signal(|| None::<String>);
    let mut edit_confirm = use_signal(|| None::<UserEditConfirm>);

    let mut reset_for = use_signal(|| None::<core::AppUser>);
    let mut reset_password = use_signal(String::new);
    let mut reset_error = use_signal(|| None::<String>);
    let mut reset_confirm = use_signal(|| None::<UserResetConfirm>);

    let mut revoke_for = use_signal(|| None::<core::AppUser>);

    if !can_manage {
        return rsx! {
            PageHead {
                title: "App accounts",
                sub: Some("Who signs in to the WMS application".into()),
            }
            Forbidden {
                title: "This screen needs the users.manage permission.",
                detail: Some(
                    "Your manager roles do not grant it; ask a SuperAdmin to assign it.".into(),
                ),
            }
        };
    }

    let now = Utc::now();

    let user_rows: Vec<Row> = users
        .iter()
        .map(|user| {
            // Same three-state pill the admin accounts use: a locked-but-active
            // account is neither Active nor Disabled, and the pill says which.
            let state = if !user.is_active {
                (PillTone::Neutral, "Disabled")
            } else if user.locked_until.is_some_and(|until| until > now) {
                (PillTone::Warn, "Locked")
            } else {
                (PillTone::Ok, "Active")
            };
            let for_edit = user.clone();
            let for_reset = user.clone();
            let for_unlock = user.id;
            let for_revoke = user.clone();
            let for_sessions = (user.id, user.username.clone());
            let can_unlock =
                user.locked_until.is_some_and(|until| until > now) || user.failed_attempts > 0;
            Row::new(
                user.id.to_string(),
                vec![
                    Cell::text(user.username.clone()),
                    Cell::text(user.display_name.clone()),
                    Cell::pill(
                        if user.role == AppRole::Admin {
                            PillTone::Info
                        } else {
                            PillTone::Neutral
                        },
                        user.role.as_str(),
                    ),
                    Cell::pill(state.0, state.1),
                    Cell::num(user.failed_attempts.to_string()),
                    Cell::wrapped(if user.project_codes.is_empty() {
                        "—".into()
                    } else {
                        user.project_codes.join(", ")
                    }),
                    Cell::text(
                        user.last_login_at
                            .map(fmt_utc)
                            .unwrap_or_else(|| "Never".into()),
                    ),
                ],
            )
            .with_action(rsx! {
                div { class: "card-actions",
                    button {
                        class: "btn ghost sm",
                        disabled: busy.is_some(),
                        onclick: move |_| {
                            edit_error.set(None);
                            edit_for.set(Some(for_edit.clone()));
                            edit_display.set(for_edit.display_name.clone());
                            edit_role.set(for_edit.role);
                            edit_active.set(for_edit.is_active);
                        },
                        "Edit…"
                    }
                    button {
                        class: "btn ghost sm",
                        disabled: busy.is_some(),
                        onclick: move |_| {
                            reset_error.set(None);
                            reset_password.set(String::new());
                            reset_for.set(Some(for_reset.clone()));
                        },
                        "Reset password…"
                    }
                    if can_unlock {
                        // Unlocking is not destructive: one press, no dialog.
                        button {
                            class: "btn ghost sm",
                            disabled: busy.is_some(),
                            onclick: move |_| on_unlock.call(for_unlock),
                            "Unlock"
                        }
                    }
                    button {
                        class: "btn ghost sm",
                        disabled: busy.is_some(),
                        onclick: move |_| revoke_for.set(Some(for_revoke.clone())),
                        "Revoke sessions…"
                    }
                    button {
                        class: "btn ghost sm",
                        disabled: busy.is_some(),
                        onclick: move |_| on_view_sessions.call(for_sessions.clone()),
                        "View sessions"
                    }
                }
            })
        })
        .collect();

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
        on_create.call((name, display, new_role(), pass));
        // The dialog closes now and the password is dropped: the toast reports
        // the outcome, and a duplicate-name failure is re-openable without the
        // secret sitting in a box (the admin dialog's exact contract).
        new_password.set(String::new());
        new_username.set(String::new());
        new_display.set(String::new());
        new_role.set(AppRole::Operator);
        create_open.set(false);
    };

    let submit_edit = move |_| {
        edit_error.set(None);
        let Some(user) = edit_for() else {
            return;
        };
        let display = edit_display().trim().to_string();
        if display.is_empty() {
            edit_error.set(Some("Enter a display name.".into()));
            return;
        }
        let role = edit_role();
        let active = edit_active();
        let deactivate = user.is_active && !active;
        let demote = user.role == AppRole::Admin && role == AppRole::Operator;
        if deactivate || demote {
            edit_confirm.set(Some(UserEditConfirm {
                id: user.id,
                username: user.username.clone(),
                display_name: display,
                role,
                is_active: active,
                deactivate,
                demote,
            }));
        } else {
            on_update.call((user.id, display, role, active));
            edit_for.set(None);
        }
    };

    let confirm_edit = move |_| {
        let Some(next) = edit_confirm() else {
            return;
        };
        edit_confirm.set(None);
        edit_for.set(None);
        on_update.call((next.id, next.display_name, next.role, next.is_active));
    };

    let submit_reset = move |_| {
        reset_error.set(None);
        let Some(user) = reset_for() else {
            return;
        };
        let pass = reset_password();
        if pass.chars().count() < 8 {
            reset_error.set(Some("The new password needs at least 8 characters.".into()));
            return;
        }
        // Cleared NOW, before the confirm: even a cancelled confirmation
        // leaves no password sitting in the field.
        reset_password.set(String::new());
        reset_confirm.set(Some(UserResetConfirm {
            id: user.id,
            username: user.username.clone(),
            password: pass,
        }));
    };

    let confirm_reset = move |_| {
        let Some(next) = reset_confirm() else {
            return;
        };
        reset_confirm.set(None);
        reset_for.set(None);
        on_reset_password.call((next.id, next.username, next.password));
    };

    // The edit confirm's words are assembled before rsx: two flags joining
    // into one sentence is a let, not markup.
    let edit_pending = edit_confirm();
    let (edit_confirm_title, edit_confirm_message) = match edit_pending {
        Some(ref next) => {
            let mut parts = Vec::new();
            if next.deactivate {
                parts.push("the account can no longer sign in to the application");
            }
            if next.demote {
                parts.push("the account loses every admin-only capability");
            }
            (
                format!("Apply changes to {}?", next.username),
                format!(
                    "Saving takes effect immediately: {}. The backend still refuses to weaken the last active Admin — this dialog cannot override that guard.",
                    parts.join(" and ")
                ),
            )
        }
        None => (String::new(), String::new()),
    };

    let reset_pending = reset_confirm();

    rsx! {
        PageHead {
            title: "App accounts",
            sub: Some("Separate from the manager admins (Admin accounts) — the two stores are never mixed.".into()),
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
                "Create account"
            }
        }

        if is_sqlite {
            ServerBanner { tone: PillTone::Warn, text: SQLITE_MIRROR_TEXT.to_string() }
        }

        Card {
            title: "Accounts".to_string(),
            hint: Some("Failed sign-ins lock an account automatically; Unlock clears the counter. Resetting a password also clears the lockout and signs their devices out.".into()),
            flush: true,
            if !loaded {
                Skeleton { rows: 4 }
            } else if users.is_empty() {
                EmptyState {
                    title: "No application accounts".to_string(),
                    detail: Some("Create one with the button above; the account signs in to the WMS application, not to this manager.".into()),
                }
            } else {
                Table {
                    columns: vec![
                        "Username".into(),
                        "Display name".into(),
                        "Role".into(),
                        "State".into(),
                        "Failed".into(),
                        "Projects".into(),
                        "Last sign-in".into(),
                    ],
                    rows: user_rows,
                    wide: true,
                }
            }
        }

        if create_open() {
            Dialog {
                title: "Create an application account".to_string(),
                detail: Some("Signs in to the WMS application; never grants manager access.".into()),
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
                        label: "Display name".to_string(),
                        hint: Some("Empty means the username.".into()),
                        TextInput {
                            value: "{new_display}",
                            aria_label: Some("Display name".into()),
                            oninput: move |value| new_display.set(value),
                        }
                    }
                    Field {
                        label: "Password".to_string(),
                        hint: Some("8–256 characters.".into()),
                        TextInput {
                            value: "{new_password}",
                            password: true,
                            aria_label: Some("Password".into()),
                            oninput: move |value| new_password.set(value),
                        }
                    }
                    Field {
                        label: "Global role".to_string(),
                        hint: Some("Admin manages accounts and pickers; Operator works within their per-project roles (Members screen).".into()),
                        select {
                            class: "inp",
                            "aria-label": "Global role",
                            value: new_role().as_str().to_string(),
                            onchange: move |event| {
                                if let Ok(role) = event.value().parse::<AppRole>() {
                                    new_role.set(role);
                                }
                            },
                            for role in AppRole::ALL {
                                option {
                                    key: "{role.as_str()}",
                                    value: "{role.as_str()}",
                                    selected: new_role() == role,
                                    "{role.as_str()}"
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
                        onclick: move |_| create_open.set(false),
                        "Cancel"
                    }
                    button {
                        class: "btn primary",
                        r#type: "button",
                        disabled: busy.is_some(),
                        onclick: submit_create,
                        if busy == Some("users.create") { "Creating…" } else { "Create account" }
                    }
                }),
            }
        }

        if let Some(user) = edit_for() {
            Dialog {
                title: format!("Edit {}", user.username),
                detail: Some("Display name, global role and the active flag save together.".into()),
                on_close: move |_| edit_for.set(None),
                children: rsx! {
                    if let Some(error) = edit_error() {
                        div { class: "banner bad", role: "alert",
                            span { class: "dot", "aria-hidden": "true" }
                            span { class: "banner-text", "{error}" }
                        }
                    }
                    Field {
                        label: "Display name".to_string(),
                        TextInput {
                            value: "{edit_display}",
                            aria_label: Some("Display name".into()),
                            oninput: move |value| edit_display.set(value),
                        }
                    }
                    Field {
                        label: "Global role".to_string(),
                        hint: Some("Demoting the last active Admin is refused by the backend.".into()),
                        select {
                            class: "inp",
                            "aria-label": "Global role",
                            value: edit_role().as_str().to_string(),
                            onchange: move |event| {
                                if let Ok(role) = event.value().parse::<AppRole>() {
                                    edit_role.set(role);
                                }
                            },
                            for role in AppRole::ALL {
                                option {
                                    key: "{role.as_str()}",
                                    value: "{role.as_str()}",
                                    selected: edit_role() == role,
                                    "{role.as_str()}"
                                }
                            }
                        }
                    }
                    Checkbox {
                        label: "Active (may sign in)".to_string(),
                        checked: edit_active(),
                        onchange: move |checked| edit_active.set(checked),
                    }
                },
                footer: Some(rsx! {
                    button {
                        class: "btn",
                        r#type: "button",
                        disabled: busy.is_some(),
                        onclick: move |_| edit_for.set(None),
                        "Cancel"
                    }
                    button {
                        class: "btn primary",
                        r#type: "button",
                        disabled: busy.is_some(),
                        onclick: submit_edit,
                        if busy == Some("users.update") { "Saving…" } else { "Save changes" }
                    }
                }),
            }
        }

        if let Some(user) = reset_for() {
            Dialog {
                title: format!("Reset the password of {}", user.username),
                detail: Some("Their current password stops working and their devices are signed out.".into()),
                on_close: move |_| reset_for.set(None),
                children: rsx! {
                    if let Some(error) = reset_error() {
                        div { class: "banner bad", role: "alert",
                            span { class: "dot", "aria-hidden": "true" }
                            span { class: "banner-text", "{error}" }
                        }
                    }
                    Field {
                        label: "New password".to_string(),
                        hint: Some("8–256 characters.".into()),
                        TextInput {
                            value: "{reset_password}",
                            password: true,
                            aria_label: Some("New password".into()),
                            oninput: move |value| reset_password.set(value),
                        }
                    }
                    p { class: "field-hint",
                        "Give the new password to the person through a channel you would trust with a key — this screen never shows it again."
                    }
                },
                footer: Some(rsx! {
                    button {
                        class: "btn",
                        r#type: "button",
                        disabled: busy.is_some(),
                        onclick: move |_| reset_for.set(None),
                        "Cancel"
                    }
                    button {
                        class: "btn primary",
                        r#type: "button",
                        disabled: busy.is_some(),
                        onclick: submit_reset,
                        "Set password…"
                    }
                }),
            }
        }

        ConfirmDialog {
            open: edit_confirm().is_some(),
            title: edit_confirm_title,
            message: edit_confirm_message,
            confirm_label: "Apply changes".to_string(),
            danger: true,
            busy: busy.is_some(),
            on_confirm: confirm_edit,
            on_cancel: move |_| edit_confirm.set(None),
        }

        ConfirmDialog {
            open: reset_confirm().is_some(),
            title: match reset_pending {
                Some(ref next) => format!("Set a new password for {}", next.username),
                None => String::new(),
            },
            message: match reset_pending {
                Some(ref next) => format!(
                    "{}'s current password stops working immediately and every device they are signed in on is signed out. Make sure they expect it.",
                    next.username
                ),
                None => String::new(),
            },
            confirm_label: "Set password".to_string(),
            danger: true,
            busy: busy.is_some(),
            on_confirm: confirm_reset,
            on_cancel: move |_| reset_confirm.set(None),
        }

        ConfirmDialog {
            open: revoke_for().is_some(),
            title: match revoke_for() {
                Some(ref user) => format!("Revoke every session of {}", user.username),
                None => String::new(),
            },
            message: match revoke_for() {
                Some(ref user) => format!(
                    "{} is signed out on every device immediately and must sign in again. Nothing else about the account changes.",
                    user.username
                ),
                None => String::new(),
            },
            confirm_label: "Revoke all sessions".to_string(),
            danger: true,
            busy: busy.is_some(),
            on_confirm: move |_| {
                let which = revoke_for();
                revoke_for.set(None);
                if let Some(user) = which {
                    on_revoke_all.call((user.id, user.username));
                }
            },
            on_cancel: move |_| revoke_for.set(None),
        }
    }
}
