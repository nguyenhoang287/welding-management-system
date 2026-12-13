//! Custom desktop input controls (`Select` dropdown and `FileZone` picker).

use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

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
    static NEXT_SELECT_ID: AtomicU64 = AtomicU64::new(1);
    let id = use_hook(|| NEXT_SELECT_ID.fetch_add(1, Ordering::Relaxed));
    let list_id = format!("desktop-select-{id}");
    let mut open = use_signal(|| false);
    let mut cursor = use_signal(|| 0usize);
    let mut trigger = use_signal(|| None::<Rc<MountedData>>);
    let mut option_nodes = use_signal(BTreeMap::<usize, Rc<MountedData>>::new);
    let current_index = options
        .iter()
        .position(|(candidate, _)| *candidate == value)
        .unwrap_or(0);
    let count = options.len();
    let current = options
        .get(current_index)
        .map(|(_, label)| label.clone())
        .unwrap_or_default();
    let is_open = open();
    let wrapper = if opens_up { "sel opens-up" } else { "sel" };

    use_effect(move || {
        if open()
            && let Some(node) = option_nodes.read().get(&cursor()).cloned()
        {
            spawn(async move {
                let _ = node.set_focus(true).await;
            });
        }
    });
    let mut close_to_trigger = move |_: ()| {
        open.set(false);
        option_nodes.write().clear();
        if let Some(node) = trigger.read().clone() {
            spawn(async move {
                let _ = node.set_focus(true).await;
            });
        }
    };

    let select_option = use_callback(move |value: String| {
        close_to_trigger(());
        on_change.call(value);
    });
    let keyboard_options = options.clone();

    rsx! {
        div { class: "{wrapper}",
            onkeydown: move |event| {
                let key = event.key();
                if open() && !disabled
                    && (key == Key::Enter || matches!(&key, Key::Character(text) if text == " "))
                    && let Some((value, _)) = keyboard_options.get(cursor())
                {
                    event.prevent_default();
                    event.stop_propagation();
                    select_option.call(value.clone());
                    return;
                }
                match key {
                    Key::Escape if open() => {
                        event.prevent_default();
                        event.stop_propagation();
                        close_to_trigger(());
                    }
                    Key::ArrowDown | Key::ArrowUp if count > 0 && !disabled => {
                        event.prevent_default();
                        event.stop_propagation();
                        let next = if !open() {
                            current_index
                        } else if key == Key::ArrowDown {
                            (cursor() + 1).min(count - 1)
                        } else {
                            cursor().saturating_sub(1)
                        };
                        cursor.set(next);
                        open.set(true);
                    }
                    Key::Home | Key::End if open() && count > 0 => {
                        event.prevent_default();
                        event.stop_propagation();
                        cursor.set(if key == Key::Home { 0 } else { count - 1 });
                    }
                    Key::Tab if open() => {
                        // Keep native Tab navigation; unlike Escape it should
                        // not move focus back to the trigger asynchronously.
                        open.set(false);
                        option_nodes.write().clear();
                    }
                    _ => {}
                }
            },
            button {
                class: "sel-btn",
                r#type: "button",
                disabled,
                "aria-expanded": if is_open { "true" } else { "false" },
                "aria-haspopup": "listbox",
                "aria-controls": "{list_id}",
                onmounted: move |event| trigger.set(Some(event.data())),
                onclick: move |_| {
                    if open() { close_to_trigger(()); }
                    else if count > 0 { cursor.set(current_index); open.set(true); }
                },
                span { "{current}" }
                if is_open {
                    Icon { name: "chevron-up".to_string() }
                } else {
                    Icon { name: "chevron-down".to_string() }
                }
            }
            if is_open {
                div { id: "{list_id}", class: "sel-pop", "data-open": "true",
                    role: "listbox",
                    "aria-label": "Options",
                    for (index, (option_value, option_label)) in options.iter().cloned().enumerate() {
                        button {
                            class: "sel-opt",
                            key: "{option_value}",
                            r#type: "button",
                            role: "option",
                            tabindex: "-1",
                            "aria-selected": if option_value == value { "true" } else { "false" },
                            onmounted: move |event| { option_nodes.write().insert(index, event.data()); },
                            onclick: move |_| {
                                select_option.call(option_value.clone());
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
