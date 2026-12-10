//! Custom desktop input controls (`Select` dropdown and `FileZone` picker).

use dioxus::prelude::*;
use wms_ui::Icon;

/// A dropdown the app draws itself.
///
/// <para>The operating system's own menu is grey, tall and outside this
/// product's language, and inside a 520px dialog it can land anywhere on the
/// screen. This one is a button plus a list, so it inherits the same 36px height
/// and 8px corner as every other field.</para>
///
/// <para>`options` are `(value, label)` pairs because the value that goes to the
/// server (`"InspectionMethod::VT"`) is never the word a person should read
/// (`"Visual"`).</para>
#[component]
pub fn Select(
    value: String,
    options: Vec<(String, String)>,
    #[props(!default)] on_change: EventHandler<String>,
    #[props(default = false)] disabled: bool,
    /// Open the list upward. A field near the bottom of a dialog has no room
    /// below it, and a list spilling over the edge cannot be read.
    #[props(default = false)]
    opens_up: bool,
) -> Element {
    let mut open = use_signal(|| false);
    let current = options
        .iter()
        .find(|(candidate, _)| *candidate == value)
        .map(|(_, label)| label.clone())
        .unwrap_or_default();
    let is_open = open();
    let wrapper = if opens_up { "sel opens-up" } else { "sel" };

    rsx! {
        div { class: "{wrapper}",
            button {
                class: "sel-btn",
                r#type: "button",
                disabled,
                "aria-expanded": if is_open { "true" } else { "false" },
                "aria-haspopup": "listbox",
                onkeydown: move |event| {
                    if event.key() == Key::Escape && open() {
                        event.prevent_default();
                        event.stop_propagation();
                        open.set(false);
                    }
                },
                onclick: move |_| open.toggle(),
                span { "{current}" }
                if is_open {
                    Icon { name: "chevron-up".to_string() }
                } else {
                    Icon { name: "chevron-down".to_string() }
                }
            }
            if is_open {
                div { class: "sel-pop", "data-open": "true",
                    role: "listbox",
                    "aria-label": "Options",
                    for (option_value, option_label) in options.iter().cloned() {
                        button {
                            class: "sel-opt",
                            key: "{option_value}",
                            r#type: "button",
                            role: "option",
                            "aria-selected": if option_value == value { "true" } else { "false" },
                            onclick: move |_| {
                                open.set(false);
                                on_change.call(option_value.clone());
                            },
                            "{option_label}"
                            if option_value == value {
                                Icon { name: "check".to_string() }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// A file chooser that looks like this app.
///
/// <para>`<input type="file">` cannot be replaced — it is the only thing that
/// opens the operating system's picker — but it can be hidden and driven by a
/// `<label>`. What a person sees is a dashed drop zone; what is underneath is
/// still the platform control, so the picker, keyboard access and drag-and-drop
/// all keep working.</para>
#[component]
pub fn FileZone(
    label: String,
    hint: String,
    accept: String,
    #[props(!default)] on_files: EventHandler<Vec<dioxus::html::FileData>>,
    #[props(default = false)] disabled: bool,
) -> Element {
    rsx! {
        label { class: "filezone", "aria-disabled": if disabled { "true" } else { "false" },
            input {
                class: "filezone-input",
                r#type: "file",
                accept,
                disabled,
                onchange: move |event| {
                    if !disabled {
                        on_files.call(event.files());
                    }
                }
            }
            Icon { name: "upload".to_string() }
            span { class: "filezone-text",
                span { class: "filezone-title", "{label}" }
                span { class: "filezone-hint", "{hint}" }
            }
        }
    }
}
