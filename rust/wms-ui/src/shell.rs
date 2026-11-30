//! The application frame: sidebar (or 64px rail), narrow-window drawer, page.
//!
//! <para>Which screen is open is a signal the caller owns; the frame never
//! makes a request and never routes by itself — it only forwards the id of the
//! item the person pressed. Ids are plain strings so the frame stays
//! app-agnostic: the manager routes "dashboard", the desktop client can route
//! whatever it wants.</para>
//!
//! <para>The rail (64px) and the drawer (below 1024px) are mutually exclusive
//! by construction: rail rules are written inside a `min-width` media query,
//! so the drawer never inherits a squeezed column.</para>

use dioxus::prelude::*;

use crate::icon::Icon;

/// One destination in the sidebar.
#[derive(Clone, Debug, PartialEq)]
pub struct NavSpec {
    /// The stable string the app routes on. Never displayed.
    pub id: String,
    /// The word a person reads. It is also what the label truncates last.
    pub label: String,
    /// An [`Icon`] name from the fixed catalogue; unknown names render nothing.
    pub icon: String,
}

impl NavSpec {
    pub fn new(id: &str, label: &str, icon: &str) -> Self {
        Self {
            id: id.to_string(),
            label: label.to_string(),
            icon: icon.to_string(),
        }
    }
}

/// A labelled group of destinations, drawn in the order given.
///
/// <para>Groups are how the app talks about its work ("Operations",
/// "Governance"), not how the code is organised. An empty label renders a
/// group with no heading.</para>
#[derive(Clone, Debug, PartialEq)]
pub struct ShellGroup {
    pub label: String,
    pub items: Vec<NavSpec>,
}

#[component]
pub fn Shell(
    brand: String,
    #[props(default)] brand_sub: Option<String>,
    groups: Vec<ShellGroup>,
    current: String,
    on_navigate: EventHandler<String>,
    user_name: String,
    user_role: String,
    /// Whether the logo toggles the 64px rail. A frame with fewer than four
    /// destinations gains nothing from collapsing.
    #[props(default = false)]
    collapsible: bool,
    /// A page-wide fact shown above the page (a [`ServerBanner`], usually).
    /// The frame decides only WHERE it sits, never WHAT it says.
    #[props(default)]
    banner: Option<Element>,
    on_sign_out: EventHandler<()>,
    children: Element,
) -> Element {
    let mut rail = use_signal(|| false);
    let mut drawer = use_signal(|| false);

    let open_drawer = move |_| drawer.set(true);
    let close_drawer = move |_| drawer.set(false);
    let toggle_rail = move |_| {
        // Not `collapsible()` — the guard reads the PROP, which is constant per
        // mount; the drawer below 1024 ignores rail entirely by media query.
        if collapsible {
            rail.toggle();
        }
    };

    rsx! {
        div {
            class: if rail() { "shell rail" } else { "shell" },
            "data-drawer": if drawer() { "true" } else { "false" },

            if drawer() {
                div { class: "scrim drawer", onclick: close_drawer }
            }

            aside { class: "sb",
                div { class: "sb-head",
                    button {
                        class: "logo",
                        r#type: "button",
                        // A hidden title still reads to a screen reader; the
                        // label says what pressing does, not what the shape is.
                        title: if collapsible && rail() { "Expand sidebar" } else { "Collapse sidebar" },
                        "aria-label": if collapsible && rail() { "Expand sidebar" } else { "Collapse sidebar" },
                        "aria-expanded": if collapsible { if rail() { "false" } else { "true" } } else { "false" },
                        onclick: toggle_rail,
                        "W"
                    }
                    span { class: "brand", "{brand}" }
                    if let Some(sub) = brand_sub {
                        span { class: "sb-brand-sub", "{sub}" }
                    }
                }

                nav { class: "sb-nav", "aria-label": "Main",
                    for (group_index, group) in groups.iter().enumerate() {
                        // ONE class attribute, assembled: Dioxus rejects a
                        // second `class` on the same element, and rsx bodies
                        // cannot hold `let`, so the choice is the expression.
                        div {
                            class: if group_index == 0 { "sb-group first" } else { "sb-group" },
                            key: "{group_index}-{group.label}",
                            if !group.label.is_empty() {
                                span { class: "sb-label", "{group.label}" }
                            }
                            // Cloned, not borrowed: the item's press closure
                            // must be 'static, and a reference into the prop
                             // would not outlive the render.
                            for item in group.items.iter().cloned() {
                                button {
                                    class: "nav-item",
                                    key: "{item.id}",
                                    "aria-current": if item.id == current { "page" } else { "false" },
                                    // Choosing a page from the drawer must close
                                    // it; choosing from the rail closes nothing
                                    // that is open.
                                    onclick: move |_| {
                                        drawer.set(false);
                                        on_navigate.call(item.id.clone());
                                    },
                                    Icon { name: item.icon.clone() }
                                    span { class: "label", "{item.label}" }
                                }
                            }
                        }
                    }
                }

                div { class: "sb-acc",
                    span { class: "av", "{user_name.chars().next().unwrap_or('?')}" }
                    div { class: "sb-acc-text",
                        div { class: "sb-acc-name", "{user_name}" }
                        div { class: "sb-acc-role", "{user_role}" }
                    }
                }
                div { class: "sb-signout",
                    button {
                        class: "btn ghost block",
                        onclick: move |_| on_sign_out.call(()),
                        Icon { name: "log-out".to_string() }
                        span { class: "label", "Sign out" }
                    }
                }
            }

            div { class: "page-shell",
                div { class: "mobile-bar",
                    button {
                        class: "icon-btn",
                        "aria-label": "Open navigation",
                        onclick: open_drawer,
                        Icon { name: "menu".to_string() }
                    }
                    span { class: "mobile-brand", "{brand}" }
                }
                if let Some(element) = banner {
                    div { class: "page-banner", {element} }
                }
                main { class: "page", {children} }
            }
        }
    }
}
