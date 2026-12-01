//! Form controls: field wrapper, text/password input, checkbox.
//!
//! <para>Labels sit ABOVE the field, never inside it as a placeholder that
//! disappears, and every input also carries an `aria-label` because the
//! visual label element is not programmatically associated (no per-instance
//! id machinery lives in this crate — the caller passes the same word it
//! renders).</para>

use dioxus::prelude::*;

/// A labelled control slot: the label, the control itself, then the hint and
/// the error. The error line appears only when there is one, so a form does
/// not reserve blank red space for mistakes that have not happened.
#[component]
pub fn Field(
    label: String,
    #[props(default)] hint: Option<String>,
    #[props(default)] error: Option<String>,
    children: Element,
) -> Element {
    rsx! {
        div { class: "field",
            span { class: "field-label", "{label}" }
            {children}
            if let Some(hint) = hint {
                p { class: "field-hint", "{hint}" }
            }
            if let Some(error) = error {
                p { class: "field-error", role: "alert", "{error}" }
            }
        }
    }
}

/// The one text input. `password` switches the type; `mono` is for paths,
/// URLs and numbers an operator may retype elsewhere.
///
/// <para>Controlled binding: `value` comes from the caller's signal and every
/// keystroke reports back through `oninput`, so the field can never drift
/// from the state the save button will read.</para>
#[component]
pub fn TextInput(
    value: String,
    oninput: EventHandler<String>,
    #[props(default = false)] disabled: bool,
    #[props(default = false)] mono: bool,
    #[props(default = false)] password: bool,
    #[props(default)] placeholder: Option<String>,
    #[props(default)] aria_label: Option<String>,
    #[props(default)] autocomplete: Option<String>,
    #[props(default)] onkeydown: Option<EventHandler<KeyboardEvent>>,
) -> Element {
    let mut class = String::from("inp");
    if mono {
        class.push_str(" mono");
    }
    rsx! {
        input {
            class: "{class}",
            r#type: if password { "password" } else { "text" },
            value: "{value}",
            disabled,
            placeholder: if let Some(text) = placeholder { text } else { "".to_string() },
            "aria-label": if let Some(label) = aria_label { label } else { "".to_string() },
            autocomplete: if let Some(kind) = autocomplete { kind } else { "off".to_string() },
            oninput: move |event| oninput.call(event.value()),
            onkeydown: move |event| {
                if let Some(handler) = onkeydown {
                    handler.call(event);
                }
            },
        }
    }
}

/// A two-way choice with its words visible next to the platform checkbox, so
/// keyboard behaviour stays the operating system's own.
#[component]
pub fn Checkbox(
    label: String,
    checked: bool,
    onchange: EventHandler<bool>,
    #[props(default = false)] disabled: bool,
) -> Element {
    rsx! {
        label { class: "check",
            input {
                r#type: "checkbox",
                checked,
                disabled,
                onchange: move |event| onchange.call(event.checked()),
            }
            span { class: "check-text", "{label}" }
        }
    }
}
