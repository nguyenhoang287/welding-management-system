//! Feedback surfaces: banners, toasts, empty states, refusals, skeletons.
//!
//! <para>A banner states one fact in one sentence and may offer the one thing
//! worth doing about it. A refusal is not a failure: it is the same panel on
//! every screen that can be refused. A skeleton holds the layout while data
//! travels; it does not perform.</para>

use dioxus::prelude::*;

use crate::data::PillTone;
use crate::icon::Icon;

/// A page-wide fact with an optional way out. The tone picks the colour; the
/// words carry the meaning, so it still reads in black and white.
#[component]
pub fn ServerBanner(
    tone: PillTone,
    text: String,
    #[props(default)] action_label: Option<String>,
    #[props(default)] on_action: EventHandler<()>,
) -> Element {
    rsx! {
        div { class: "banner {tone.as_str()}", role: "status",
            span { class: "dot", "aria-hidden": "true" }
            span { class: "banner-text", "{text}" }
            if let Some(label) = action_label {
                button {
                    class: "btn ghost sm",
                    r#type: "button",
                    onclick: move |_| on_action.call(()),
                    "{label}"
                }
            }
        }
    }
}

/// One notification. Authentication errors deliberately keep their inline
/// presentation instead — this is for the outcomes of ACTIONS.
#[component]
pub fn Toast(item: ToastItem, #[props(!default)] on_dismiss: EventHandler<u64>) -> Element {
    let class = if item.is_error {
        "toast toast-error"
    } else {
        "toast toast-success"
    };
    let icon = if item.is_error {
        "alert-triangle"
    } else {
        "circle-check"
    };
    let live_region = if item.is_error { "assertive" } else { "polite" };

    rsx! {
        div {
            key: "{item.id}",
            class: "{class}",
            role: if item.is_error { "alert" } else { "status" },
            "aria-live": live_region,
            "aria-label": "Notification",
            tabindex: "0",
            Icon { name: icon.to_string() }
            span { class: "toast-message", "{item.message}" }
            button {
                class: "icon-btn toast-dismiss",
                r#type: "button",
                "aria-label": "Dismiss notification",
                onclick: move |_| on_dismiss.call(item.id),
                "×"
            }
        }
    }
}

/// The fixed stack in the corner. The APP owns the Vec and the auto-dismiss
/// timers; this component only draws and forwards dismisses.
#[component]
pub fn ToastStack(
    toasts: Vec<ToastItem>,
    #[props(!default)] on_dismiss: EventHandler<u64>,
) -> Element {
    if toasts.is_empty() {
        return rsx! {};
    }
    rsx! {
        div { class: "toast-stack",
            for item in toasts.into_iter() {
                Toast { key: "{item.id}", item, on_dismiss }
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ToastItem {
    pub id: u64,
    pub message: String,
    pub is_error: bool,
}

/// An empty screen: the fact, the reason, one way out. Never a bare "nothing
/// here" — a person looking at an empty register needs to know what to do
/// next.
#[component]
pub fn EmptyState(
    title: String,
    #[props(default)] detail: Option<String>,
    #[props(default)] action: Option<Element>,
) -> Element {
    rsx! {
        div { class: "empty",
            strong { "{title}" }
            if let Some(detail) = detail {
                p { "{detail}" }
            }
            if let Some(action) = action {
                {action}
            }
        }
    }
}

/// A refusal, not a failure. Same panel wherever a screen can be refused, so
/// a member missing one permission sees one house style rather than a red box.
#[component]
pub fn Forbidden(title: String, #[props(default)] detail: Option<String>) -> Element {
    rsx! {
        div { class: "forbidden", role: "alert",
            p { class: "forbidden-title", "{title}" }
            if let Some(detail) = detail {
                p { class: "page-sub", "{detail}" }
            }
        }
    }
}

/// A loading frame shaped like the rows that are coming. The frame's job is
/// to hold the layout, not to perform, so there is no shimmer.
#[component]
pub fn Skeleton(#[props(default = 3)] rows: usize) -> Element {
    rsx! {
        div { "aria-hidden": "true",
            for index in 0..rows {
                // The two-bar shape is a row's silhouette (a title and its
                // meta) with an action-width stub on the right, sized inline
                // because the widths ARE the design here.
                div {
                    key: "{index}",
                    style: "display:flex; align-items:center; gap:12px; padding:10px 0;",
                    div { style: "min-width:0; flex:1",
                        span { class: "sk", style: "width: 140px" }
                        span { class: "sk", style: "width: 220px; margin-top: 8px" }
                    }
                    span { class: "sk", style: "width: 64px" }
                }
            }
        }
    }
}

/// A small spinning disc for places where a button would lie about progress
/// (the sign-in card, for instance). Slows down, rather than stops, under
/// reduced motion.
#[component]
pub fn Spinner() -> Element {
    rsx! {
        span { class: "spinner", "aria-hidden": "true" }
    }
}
