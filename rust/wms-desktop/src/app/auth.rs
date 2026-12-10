//! Sign-in screen, project selection gate, and transient toast queue.

use std::time::{Duration, Instant};

use dioxus::prelude::*;

use crate::ui;

const TOAST_LIFETIME: Duration = Duration::from_secs(10);

/// One transient message. Each immutable deadline lets one effect expire the
/// whole queue without an older timer dismissing a newer message. Authentication
/// failures stay inline instead.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ToastMessage {
    pub(super) id: u64,
    pub(super) message: String,
    pub(super) is_error: bool,
    pub(super) expires_at: Instant,
}

impl ToastMessage {
    fn new(message: String, is_error: bool) -> Self {
        static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        Self {
            id: NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            message,
            is_error,
            expires_at: Instant::now() + TOAST_LIFETIME,
        }
    }
}

pub(super) fn push_toast(mut toast: Signal<Vec<ToastMessage>>, message: String, is_error: bool) {
    let mut pending = toast();
    pending.retain(|current| current.message != message || current.is_error != is_error);
    pending.push(ToastMessage::new(message, is_error));
    // Three visible messages are enough to report rapid failures without turning
    // the register into a notification log. Newest messages remain visible.
    if pending.len() > 3 {
        pending.drain(..pending.len() - 3);
    }
    toast.set(pending);
}

pub(super) fn remove_toast(mut toast: Signal<Vec<ToastMessage>>, id: u64) {
    toast.set(
        toast()
            .into_iter()
            .filter(|message| message.id != id)
            .collect(),
    );
}

/// The sign-in screen. A form standing alone in the window is the one place the
/// app may use a size larger than every other form.
#[component]
pub(super) fn SignIn(
    username: Signal<String>,
    password: Signal<String>,
    error: Signal<Option<String>>,
    #[props(default = false)] disabled: bool,
    #[props(default = false)] busy: bool,
    #[props(!default)] on_submit: EventHandler<()>,
) -> Element {
    let mut user = username;
    let mut pass = password;

    rsx! {
        div { class: "auth",
            div { class: "auth-card",
                div { class: "auth-brand",
                    span { class: "logo", "W" }
                    span { class: "brand", "WMS" }
                }
                h1 { "Sign in" }
                p { class: "auth-sub", "Welding management for this computer's account." }

                if let Some(message) = error() {
                    div { class: "error", role: "alert", "{message}" }
                }

                form {
                    class: "auth-form",
                    onsubmit: move |event| {
                        event.prevent_default();
                        if !disabled && !busy {
                            on_submit.call(());
                        }
                    },
                    div { class: "field",
                        label { r#for: "signin-user", "Username" }
                        input {
                            id: "signin-user",
                            class: "inp",
                            autocomplete: "username",
                            value: "{user}",
                            disabled,
                            autofocus: true,
                            oninput: move |event| user.set(event.value()),
                        }
                    }
                    div { class: "field",
                        label { r#for: "signin-pass", "Password" }
                        input {
                            id: "signin-pass",
                            class: "inp",
                            r#type: "password",
                            autocomplete: "current-password",
                            value: "{pass}",
                            disabled,
                            oninput: move |event| pass.set(event.value()),
                        }
                    }
                    button {
                        class: "btn primary block",
                        r#type: "submit",
                        style: "margin-top: 4px",
                        "aria-busy": if busy { "true" } else { "false" },
                        disabled,
                        if busy { "Signing in…" } else { "Sign in" }
                    }
                }
            }
        }
    }
}

/// The entry gate. Signed in with no project chosen, the shell does not render at
/// all: a register without its project in view is a register about nothing.
///
/// <para>A row only MARKS the choice; the "Enter project" button commits it. That
/// is deliberate — a misclick on a list must not start work in the wrong job —
/// and it keeps the gate readable at a glance instead of flashing the shell.</para>
#[component]
pub(super) fn ProjectGate(
    projects: Vec<wms_contract::ProjectSummary>,
    picked: Signal<Option<i64>>,
    error: Signal<Option<String>>,
    #[props(!default)] on_enter: EventHandler<wms_contract::ProjectSummary>,
    #[props(!default)] on_sign_out: EventHandler<MouseEvent>,
) -> Element {
    let mut choice = picked;
    let selected_row = projects
        .iter()
        .find(|row| Some(row.id) == choice())
        .cloned();

    rsx! {
        div { class: "gate",
            div { class: "gate-card",
                header {
                    h1 { "Choose a project" }
                    p { class: "page-sub",
                        "The dashboard, the registers and the production pipeline all belong to one "
                        "project. Sign out to change it later."
                    }
                }

                if let Some(message) = error() {
                    div { class: "banner blocked", style: "margin: 12px 20px 0", role: "alert",
                        span { "{message}" }
                    }
                }

                if projects.is_empty() {
                    ui::EmptyState {
                        title: "No project is open to this account".to_string(),
                        detail: Some(
                            "An administrator adds members to projects. Nobody has added this account yet.".to_string()
                        ),
                    }
                } else {
                    div { class: "gate-list",
                        for row in projects {
                            button {
                                key: "{row.id}",
                                class: "gate-row",
                                "aria-selected": if Some(row.id) == choice() { "true" } else { "false" },
                                onclick: {
                                    let id = row.id;
                                    move |_| choice.set(Some(id))
                                },
                                div { class: "gate-row-main",
                                    div { class: "gate-code", "{row.code}" }
                                    div { class: "gate-name", "{row.name}" }
                                    div { class: "gate-meta", "{row.client} · {row.location}" }
                                }
                                if Some(row.id) == choice() {
                                    ui::Icon { name: "chevron-right".to_string() }
                                }
                            }
                        }
                    }
                }

                footer {
                    button { class: "btn ghost", onclick: move |event| on_sign_out.call(event), "Sign out" }
                    button {
                        class: "btn primary",
                        disabled: selected_row.is_none(),
                        onclick: move |_| {
                            if let Some(some) = selected_row.clone() {
                                on_enter.call(some);
                            }
                        },
                        "Enter project"
                    }
                }
            }
        }
    }
}
