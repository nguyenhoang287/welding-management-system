//! Overlays: the dialog and its two-step confirmation.
//!
//! <para>Focus is moved to the panel when it mounts: Escape has to reach the
//! dialog's own key handler, not whatever held focus on the page underneath.
//! The panel keeps `tabindex="-1"` so it can take focus without joining the
//! Tab order — Tab keeps walking the dialog's real controls.</para>
//!
//! <para>Every destructive action in the product goes through
//! [`ConfirmDialog`] — a second, deliberate press, with the consequence named
//! in a full sentence. No `window.confirm`, no double-click-to-prove-it.</para>

use std::rc::Rc;

use dioxus::prelude::*;

use crate::icon::Icon;

#[component]
pub fn Dialog(
    title: String,
    #[props(default)] detail: Option<String>,
    /// A danger dialog announces itself before its content is read; the
    /// ConfirmDialog sets it so the destructive tone is there from the frame.
    #[props(default = false)]
    danger: bool,
    on_close: EventHandler<()>,
    children: Element,
    #[props(default)] footer: Option<Element>,
) -> Element {
    let mut panel = use_signal(|| None::<Rc<MountedData>>);

    // Focus the panel once it has mounted. Fire-and-forget: a renderer that
    // cannot focus is not worth an error path on the screen.
    use_effect(move || {
        if let Some(element) = panel.read().clone() {
            spawn(async move {
                let _ = element.set_focus(true).await;
            });
        }
    });

    let class = if danger { "dialog danger" } else { "dialog" };

    rsx! {
        div {
            class: "scrim",
            // Escape closes without travelling to whatever is behind the
            // scrim; the panel holds focus, so the key arrives here by
            // bubbling.
            onkeydown: move |event| {
                if event.key() == Key::Escape {
                    event.stop_propagation();
                    on_close.call(());
                }
            },
            div {
                class: "{class}",
                role: "dialog",
                "aria-modal": "true",
                "aria-label": "{title}",
                tabindex: "-1",
                onmounted: move |event| panel.set(Some(event.data())),

                header {
                    div {
                        h2 { "{title}" }
                        if let Some(detail) = detail {
                            span { class: "hint", "{detail}" }
                        }
                    }
                    button {
                        class: "icon-btn",
                        r#type: "button",
                        "aria-label": "Close dialog",
                        onclick: move |_| on_close.call(()),
                        Icon { name: "x".to_string() }
                    }
                }
                div { class: "dialog-body", {children} }
                if let Some(footer) = footer {
                    div { class: "dialog-actions", {footer} }
                }
            }
        }
    }
}

/// The two-step confirmation for destructive or expensive actions.
///
/// <para>Renders nothing while closed, so the caller owns ONE signal
/// (`Option<ConfirmAction>`) and the dialog's existence IS the state. `busy`
/// disables both buttons while the confirmed work runs: a second confirm
/// click must never start a second restore.</para>
#[component]
pub fn ConfirmDialog(
    open: bool,
    title: String,
    message: String,
    #[props(default = "Confirm".to_string())] confirm_label: String,
    #[props(default = false)] danger: bool,
    #[props(default = false)] busy: bool,
    on_confirm: EventHandler<()>,
    on_cancel: EventHandler<()>,
) -> Element {
    if !open {
        return rsx! {};
    }
    let working_label = format!("{confirm_label}…");
    rsx! {
        Dialog {
            title,
            detail: None,
            danger,
            on_close: move |_| on_cancel.call(()),
            children: rsx! {
                p { class: "confirm-message", "{message}" }
            },
            footer: Some(rsx! {
                button {
                    class: "btn",
                    r#type: "button",
                    disabled: busy,
                    onclick: move |_| on_cancel.call(()),
                    "Cancel"
                }
                button {
                    class: if danger { "btn danger-solid" } else { "btn primary" },
                    r#type: "button",
                    disabled: busy,
                    onclick: move |_| on_confirm.call(()),
                    if busy { "{working_label}" } else { "{confirm_label}" }
                }
            }),
        }
    }
}
