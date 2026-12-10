use std::path::PathBuf;

use dioxus::prelude::*;
use wms_ui::{Checkbox, ConfirmDialog, Field, Shell, Spinner, TextInput, ToastItem, ToastStack};

use super::context::{PageContext, route_pages};
use super::navigation::{AppConfirm, Route, ShellView, nav_groups};

// ---------------------------------------------------------------------------
// Auth screen: sign in, or first-run setup when no admin exists yet.
// ---------------------------------------------------------------------------

pub(super) struct AppViewContext<'a> {
    pub(super) css: &'a str,
    pub(super) shell_view: Option<ShellView>,
    pub(super) page_context: Option<PageContext>,
    pub(super) toasts: Signal<Vec<ToastItem>>,
    pub(super) route: Signal<Route>,
    pub(super) confirm: Signal<Option<AppConfirm>>,
    pub(super) busy: Option<&'static str>,
    pub(super) on_sign_out: EventHandler<()>,
    pub(super) on_stop_confirmed: EventHandler<()>,
    pub(super) on_restart_confirmed: EventHandler<()>,
    pub(super) db_path: Signal<PathBuf>,
    pub(super) admin_count: Option<i64>,
    pub(super) probing: bool,
    pub(super) signing_in: bool,
    pub(super) setting_up: bool,
    pub(super) username: Signal<String>,
    pub(super) password: Signal<String>,
    pub(super) remember: Signal<bool>,
    pub(super) auth_error: Option<String>,
    pub(super) auth_notice: Option<String>,
    pub(super) restoring: bool,
    pub(super) setup_name: Signal<String>,
    pub(super) setup_display: Signal<String>,
    pub(super) setup_password: Signal<String>,
    pub(super) context_path: Option<PathBuf>,
    pub(super) on_probe: EventHandler<()>,
    pub(super) on_login: EventHandler<()>,
    pub(super) on_setup: EventHandler<()>,
}

/// The shell/auth frame, split from App's state and effects. The route body
/// itself comes from route_pages; this function only owns the frame around it.
pub(super) fn app_view(view: AppViewContext<'_>) -> Element {
    let css = view.css;
    let shell_view = view.shell_view;
    let page_context = view.page_context;
    let mut toasts = view.toasts;
    let mut route = view.route;
    let mut confirm = view.confirm;
    let busy = view.busy;
    let on_sign_out = view.on_sign_out;
    let on_stop_confirmed = view.on_stop_confirmed;
    let on_restart_confirmed = view.on_restart_confirmed;
    let db_path = view.db_path;
    let admin_count = view.admin_count;
    let probing = view.probing;
    let signing_in = view.signing_in;
    let setting_up = view.setting_up;
    let username = view.username;
    let password = view.password;
    let remember = view.remember;
    let auth_error = view.auth_error;
    let auth_notice = view.auth_notice;
    let restoring = view.restoring;
    let setup_name = view.setup_name;
    let setup_display = view.setup_display;
    let setup_password = view.setup_password;
    let context_path = view.context_path;
    let on_probe = view.on_probe;
    let on_login = view.on_login;
    let on_setup = view.on_setup;
    rsx! {
        // Embedded stylesheet: the manager launcher injects no custom head
        // HTML, so tokens and classes arrive at the root instead.
        style { dangerous_inner_html: "{css}" }

        if let Some(view) = shell_view {
            ToastStack {
                toasts: toasts(),
                on_dismiss: move |id| toasts.write().retain(|toast| toast.id != id),
            }

            Shell {
                brand: "WMS Manager",
                brand_sub: Some("Server administration".into()),
                groups: nav_groups(),
                current: route().id().to_string(),
                on_navigate: move |id: String| {
                    if let Some(next) = Route::from_id(&id) {
                        route.set(next);
                    }
                },
                user_name: view.manager.session().username.clone(),
                user_role: if view.manager.session().is_superadmin {
                    "SuperAdmin".to_string()
                } else {
                    "Admin".to_string()
                },
                collapsible: true,
                banner: view.banner,
                on_sign_out,

                { route_pages(page_context.as_ref().expect("the shell view has a page context")) }
            }

            ConfirmDialog {
                open: confirm().is_some(),
                title: match confirm() {
                    Some(AppConfirm::StopServer) => "Stop the server".into(),
                    Some(AppConfirm::RestartServer) => "Restart the server".into(),
                    None => String::new(),
                },
                message: match confirm() {
                    Some(AppConfirm::StopServer) => "Everyone using the desktop app loses connection until the server is started again. The stop is recorded in the audit log.".into(),
                    Some(AppConfirm::RestartServer) => "The server stops and starts again in the same step. Desktop users see a short outage; the audit log records both halves.".into(),
                    None => String::new(),
                },
                confirm_label: match confirm() {
                    Some(AppConfirm::StopServer) => "Stop server".into(),
                    Some(AppConfirm::RestartServer) => "Restart server".into(),
                    None => String::new(),
                },
                danger: true,
                busy: busy.is_some(),
                on_confirm: move |_| {
                    let which = confirm();
                    confirm.set(None);
                    match which {
                        Some(AppConfirm::StopServer) => on_stop_confirmed.call(()),
                        Some(AppConfirm::RestartServer) => on_restart_confirmed.call(()),
                        None => {}
                    }
                },
                on_cancel: move |_| confirm.set(None),
            }
        } else {
            AuthScreen {
                db_path,
                admin_count,
                probing,
                signing_in,
                setting_up,
                username,
                password,
                remember,
                auth_error,
                auth_notice,
                restoring,
                setup_name,
                setup_display,
                setup_password,
                show_path_card: context_path.is_some(),
                on_probe,
                on_login,
                on_setup,
            }
        }
    }
}

#[component]
fn AuthScreen(
    mut db_path: Signal<PathBuf>,
    admin_count: Option<i64>,
    probing: bool,
    signing_in: bool,
    setting_up: bool,
    mut username: Signal<String>,
    mut password: Signal<String>,
    mut remember: Signal<bool>,
    auth_error: Option<String>,
    auth_notice: Option<String>,
    restoring: bool,
    mut setup_name: Signal<String>,
    mut setup_display: Signal<String>,
    mut setup_password: Signal<String>,
    show_path_card: bool,
    on_probe: EventHandler<()>,
    on_login: EventHandler<()>,
    on_setup: EventHandler<()>,
) -> Element {
    // No admin yet -> the setup card REPLACES the sign-in card: signing in is
    // impossible, and offering a form that can only fail is a lie.
    let needs_setup = admin_count == Some(0);

    rsx! {
        div { class: "auth",
            div { class: "auth-stack",
                if needs_setup {
                    div { class: "auth-card",
                        div { class: "auth-brand",
                            span { class: "logo", style: "cursor: default", "W" }
                            h1 { "First SuperAdmin" }
                        }
                        p { class: "auth-sub",
                            "This manager has no admin account yet. Create the first one; setup locks permanently afterwards."
                        }
                        if let Some(error) = auth_error {
                            div { class: "error", role: "alert", "{error}" }
                        }
                        Field { label: "Username",
                            TextInput {
                                value: "{setup_name}",
                                aria_label: Some("Username".into()),
                                oninput: move |value| setup_name.set(value),
                            }
                        }
                        Field {
                            label: "Display name",
                            hint: Some("Shown in the audit log. Empty means \"Administrator\".".into()),
                            TextInput {
                                value: "{setup_display}",
                                aria_label: Some("Display name".into()),
                                oninput: move |value| setup_display.set(value),
                            }
                        }
                        Field {
                            label: "Password",
                            hint: Some("At least 8 characters.".into()),
                            TextInput {
                                value: "{setup_password}",


                    password: true,
                                aria_label: Some("Password".into()),
                                oninput: move |value| setup_password.set(value),
                            }
                        }
                        button {
                            class: "btn primary block",
                            r#type: "button",
                            disabled: setting_up,
                            onclick: move |_| on_setup.call(()),
                            if setting_up { "Creating…" } else { "Create the first SuperAdmin" }
                        }
                    }
                } else {
                    div { class: "auth-card",
                        div { class: "auth-brand",
                            span { class: "logo", style: "cursor: default", "W" }
                            h1 { "WMS Manager" }
                        }
                        p { class: "auth-sub",
                            "Independent administration for the WMS server: process control, settings, backups and the audit trail."
                        }
                        if let Some(error) = auth_error {
                            div { class: "error", role: "alert", "{error}" }
                        }
                        if let Some(notice) = auth_notice {
                            div { class: "notice", role: "status", "{notice}" }
                        }
                        form {
                            onsubmit: move |event| {
                                event.prevent_default();
                                on_login.call(());
                            },
                            div { class: "field",
                                span { class: "field-label", "Username" }
                                TextInput {
                                    value: "{username}",
                                    aria_label: Some("Username".into()),
                                    autocomplete: Some("username".into()),
                                    oninput: move |value| username.set(value),
                                }
                            }
                            div { class: "field",
                                span { class: "field-label", "Password" }
                                TextInput {
                                    value: "{password}",
                                    password: true,
                                    aria_label: Some("Password".into()),
                                    autocomplete: Some("current-password".into()),
                                    oninput: move |value| password.set(value),
                                }
                            }
                            Checkbox {
                                label: "Remember this device".to_string(),
                                checked: remember(),
                                onchange: move |checked| remember.set(checked),
                            }
                            p { class: "field-hint",
                                "Uses the configured session lifetime (up to 30 days by default) and stores only an opaque token in Windows Credential Manager for this Windows sign-in."
                            }
                            button {
                                class: "btn primary block",
                                r#type: "submit",
                                disabled: signing_in || restoring,
                                if signing_in { "Signing in…" }
                                else if restoring { "Checking remembered session…" }
                                else { "Sign in" }
                            }
                        }
                    }
                }

                if show_path_card {
                    div { class: "auth-card",
                        Field {
                            label: "Manager data directory".to_string(),
                            hint: Some("Holds local manager state, logs, and backups. Accounts live in the shared PostgreSQL admin_* tables.".into()),
                            TextInput {
                                value: "{db_path.read().display()}",
                                mono: true,
                                aria_label: Some("Manager data directory".into()),
                                oninput: move |value| db_path.set(PathBuf::from(value)),
                            }
                        }
                        div { class: "stat-n",
                            if probing {
                                Spinner {}
                                span { "Checking…" }
                            } else {
                                // A `match` inside rsx is parsed as RAW Rust,
                                // so its arms must be whole expressions —
                                // bare elements only work inside if-chains.
                                match admin_count {
                                    Some(count) => rsx! {
                                        span { "{count} admin account(s) registered" }
                                    },
                                    None => rsx! {
                                        span { "Not checked yet" }
                                    },
                                }
                            }
                            button {
                                class: "btn ghost sm",
                                r#type: "button",
                                disabled: probing,
                                onclick: move |_| on_probe.call(()),
                                "Re-check"
                            }
                        }
                    }
                }
            }
        }
    }
}
