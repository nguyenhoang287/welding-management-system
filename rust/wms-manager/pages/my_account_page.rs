use super::super::*;

#[component]
pub(crate) fn MyAccountPage(
    username: String,
    role_label: String,
    expires_at: chrono::DateTime<Utc>,
    display_name: Option<String>,
    last_login: Option<chrono::DateTime<Utc>>,
    perms: BTreeSet<String>,
    busy: Option<&'static str>,
    on_change_password: EventHandler<(String, String)>,
) -> Element {
    let mut change_open = use_signal(|| false);
    let mut current = use_signal(String::new);
    let mut next = use_signal(String::new);
    let mut confirm_pw = use_signal(String::new);
    let mut change_error = use_signal(|| None::<String>);
    let display_text = display_name.clone().unwrap_or_else(|| username.clone());
    let last_login_text = last_login.map(fmt_utc).unwrap_or_else(|| "—".to_string());
    let perm_groups: Vec<(String, String)> = panel_perm_groups()
        .into_iter()
        .map(|(group, keys)| {
            let labels = keys
                .iter()
                .filter(|key| perms.contains(**key))
                .map(|key| panel_permission_label(key))
                .collect::<Vec<_>>()
                .join(", ");
            (group.to_string(), labels)
        })
        .collect();

    let submit_change = move |_| {
        change_error.set(None);
        let next_password = next();
        if next_password.chars().count() < 8 {
            change_error.set(Some("The new password needs at least 8 characters.".into()));
            return;
        }
        if next_password != confirm_pw() {
            change_error.set(Some(
                "The new password and its confirmation do not match.".into(),
            ));
            return;
        }
        on_change_password.call((current(), next_password));
        // Close NOW and drop every secret from the fields: the backend
        // revokes this session either way, so no field here has a future.
        current.set(String::new());
        next.set(String::new());
        confirm_pw.set(String::new());
        change_open.set(false);
    };

    rsx! {
        PageHead {
            title: "My account",
            sub: Some("The manager session this window holds, and its permissions.".into()),
        }

        div { class: "grid2",
            Card {
                title: "Session".to_string(),
                hint: Some("Signing out revokes this session; changing the password revokes every session of this account, this window's included.".into()),
                div { class: "kv",
                    dt { "Signed in as" }
                    dd { "{username}" }
                    dt { "Role" }
                    dd { "{role_label}" }
                    dt { "Session expires" }
                    dd { "{fmt_utc(expires_at)}" }
                    dt { "Tên hiển thị" }
                    dd { "{display_text}" }
                    dt { "Đăng nhập gần nhất" }
                    dd { "{last_login_text}" }
                }
            }

            Card {
                title: "Effective permissions".to_string(),
                hint: Some("Granted by your manager roles. The catalogue is code, so an unknown key can never appear here; app accounts' project permissions live on the Members screen.".into()),
                if perms.is_empty() {
                    EmptyState {
                        title: "No permissions granted".to_string(),
                        detail: Some("This account holds no manager permissions; screens will show refusals until a SuperAdmin grants some.".into()),
                    }
                } else {
                    div { class: "perm-items",
                        for group in perm_groups.iter() {
                            div { class: "perm-group-line", key: "{group.0}",
                                strong { "{group.0}: " }
                                span { class: "muted small", "{group.1}" }
                            }
                        }
                    }
                }
            }
        }

        Card {
            title: "Change password".to_string(),
            hint: Some("After a change every session is revoked and you sign in again. The window stays open so the confirmation can be read; nothing else answers until then.".into()),
            button {
                class: "btn primary",
                disabled: busy.is_some(),
                onclick: move |_| {
                    change_error.set(None);
                    current.set(String::new());
                    next.set(String::new());
                    confirm_pw.set(String::new());
                    change_open.set(true);
                },
                "Change password…"
            }
        }

        if change_open() {
            Dialog {
                title: "Change my password".to_string(),
                detail: Some("Every session of this account — this window's included — is revoked afterwards.".into()),
                on_close: move |_| change_open.set(false),
                children: rsx! {
                    if let Some(error) = change_error() {
                        div { class: "banner bad", role: "alert",
                            span { class: "dot", "aria-hidden": "true" }
                            span { class: "banner-text", "{error}" }
                        }
                    }
                    Field {
                        label: "Current password".to_string(),
                        TextInput {
                            value: "{current}",
                            password: true,
                            aria_label: Some("Current password".into()),
                            oninput: move |value| current.set(value),
                        }
                    }
                    Field {
                        label: "New password".to_string(),
                        hint: Some("8–256 characters.".into()),
                        TextInput {
                            value: "{next}",
                            password: true,
                            aria_label: Some("New password".into()),
                            oninput: move |value| next.set(value),
                        }
                    }
                    Field {
                        label: "Repeat the new password".to_string(),
                        TextInput {
                            value: "{confirm_pw}",
                            password: true,
                            aria_label: Some("Repeat the new password".into()),
                            oninput: move |value| confirm_pw.set(value),
                        }
                    }
                },
                footer: Some(rsx! {
                    button {
                        class: "btn",
                        r#type: "button",
                        disabled: busy.is_some(),
                        onclick: move |_| change_open.set(false),
                        "Cancel"
                    }
                    button {
                        class: "btn primary",
                        r#type: "button",
                        disabled: busy.is_some(),
                        onclick: submit_change,
                        if busy == Some("my.password") { "Changing…" } else { "Change password" }
                    }
                }),
            }
        }
    }
}
