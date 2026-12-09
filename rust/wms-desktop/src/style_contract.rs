//! The contract between this client and the shared `wms-ui` crate, enforced
//! as tests so drift fails a build instead of surfacing as a repaint in the
//! field.
//!
//! <para>Three promises are checked here. First, the tokens the desktop used
//! to define in its own `assets/tokens.css` (deleted when the shared crate
//! became the source) keep their exact values in `wms_ui::TOKENS_CSS` — a
//! token retune upstream must be a conscious desktop decision, never an
//! accident of a version bump. Second, every variable the desktop's component
//! sheet references is defined by those shared tokens — the sheet moved its
//! foundation out of the crate, so a renamed variable must be caught here and
//! not as a rule that silently computes to nothing. Third, the components this
//! client now renders from `wms-ui` (icon, empty state, refusal, page head,
//! toast) emit classes the LOCAL sheet still defines — the shared markup is
//! only correct if the local paint for it exists.</para>

use super::APP_CSS;

/// The desktop's historical token values, transcribed from the deleted
/// `assets/tokens.css` the day it was folded into `wms-ui`. Order and spelling
/// matter: these strings are compared verbatim against the shared sheet.
const DESKTOP_TOKEN_VALUES: &[(&str, &str)] = &[
    ("--bg", "#F8FAFC"),
    ("--surface", "#FFFFFF"),
    ("--border", "#DFE5EA"),
    ("--border-strong", "#C6CFD6"),
    ("--text", "#17212B"),
    ("--muted", "#5A6672"),
    ("--muted-ink", "#4E5A66"),
    ("--hover", "#F1F5F9"),
    ("--button-hover", "#E7ECF2"),
    ("--selected", "#E9EDF1"),
    ("--primary", "#4F46E5"),
    ("--primary-ink", "#3730A3"),
    ("--primary-soft", "#EDEBFC"),
    ("--primary-action", "#4338CA"),
    ("--on-primary", "#FFFFFF"),
    ("--ok", "#148A57"),
    ("--ok-soft", "#E8F6EF"),
    ("--ok-ink", "#0B6B45"),
    ("--warn", "#C77B00"),
    ("--warn-soft", "#FFF4DB"),
    ("--warn-ink", "#8A5500"),
    ("--bad", "#D14343"),
    ("--bad-soft", "#FDECEC"),
    ("--bad-ink", "#A82A2A"),
    ("--info", "#2D6CDF"),
    ("--info-soft", "#EAF2FF"),
    ("--info-ink", "#1D4ED8"),
    ("--neutral", "#596675"),
    ("--neutral-soft", "#EDF0F3"),
    ("--r-sm", "8px"),
    ("--r-lg", "12px"),
    (
        "--font",
        "-apple-system, BlinkMacSystemFont, \"Segoe UI\", Roboto, \"Helvetica Neue\", Arial, sans-serif",
    ),
    (
        "--mono",
        "ui-monospace, \"Cascadia Mono\", Consolas, monospace",
    ),
];

/// The classes the components re-exported from `wms-ui` put on the DOM. The
/// desktop sheet must style every one of them, or the shared component shows
/// up unstyled on this client.
const MIGRATED_COMPONENT_CLASSES: &[&str] = &[
    // Icon
    "ic",
    // EmptyState
    "empty",
    // Forbidden
    "forbidden",
    "forbidden-title",
    "page-sub",
    // PageHead
    "page-head",
    "head-actions",
    // Toast
    "toast",
    "toast-error",
    "toast-success",
    "toast-message",
    "toast-dismiss",
    "icon-btn",
];

/// The glyph names this client asks the shared catalogue for: every
/// `Route::icon()` answer plus every literal passed at a call site
/// (`ui::Icon { name: "menu" ... }`). The wms-ui components this client uses
/// render their own icons from the same catalogue, so this list is the whole
/// surface.
const CLIENT_ICON_NAMES: &[&str] = &[
    "layout-dashboard",
    "factory",
    "map",
    "circle-check",
    "pencil-ruler",
    "package",
    "users",
    "award",
    "upload",
    "download",
    "columns-3",
    "alert-triangle",
    "calendar",
    "check",
    "chevron-down",
    "chevron-left",
    "chevron-right",
    "chevron-up",
    "filter",
    "log-out",
    "menu",
    "search",
    "info",
];

/// Remove `/* ... */` so selectors and declarations, not prose, are scanned.
/// The stylesheets never contain the sequence `/*` inside a value.
fn strip_comments(css: &str) -> String {
    let mut out = String::with_capacity(css.len());
    let mut rest = css;
    while let Some(open) = rest.find("/*") {
        out.push_str(&rest[..open]);
        let after = &rest[open + 2..];
        match after.find("*/") {
            Some(close) => rest = &after[close + 2..],
            // Unterminated: keep what came before and let the tests fail on
            // what they cannot see rather than guessing.
            None => return out,
        }
    }
    out.push_str(rest);
    out
}

/// The `--name: value` pairs of a stylesheet's `:root` block. Declarations
/// share lines in the token files, so this scans, not splits, lines.
fn parse_tokens(css: &str) -> Vec<(String, String)> {
    let stripped = strip_comments(css);
    let body = match stripped.split_once(":root") {
        Some((_, rest)) => rest,
        None => return Vec::new(),
    };
    let mut out = Vec::new();
    let mut rest = body;
    while let Some(dash) = rest.find("--") {
        let after = &rest[dash + 2..];
        let Some(colon) = after.find(':') else { break };
        let Some(semi) = after[colon + 1..].find(';') else {
            break;
        };
        let name = format!("--{}", after[..colon].trim());
        let value = after[colon + 1..colon + 1 + semi].trim().to_string();
        out.push((name, value));
        rest = &after[colon + 1 + semi + 1..];
    }
    out
}

/// Every `var(--name)` a stylesheet references, deduplicated.
fn referenced_vars(css: &str) -> Vec<String> {
    let mut out = Vec::new();
    let body = strip_comments(css);
    let mut rest = body.as_str();
    while let Some(open) = rest.find("var(--") {
        let after = &rest[open + 4..]; // skip "var("
        let raw: String = after[2..]
            .chars()
            .take_while(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '-')
            .collect();
        let name = format!("--{raw}");
        if !out.contains(&name) {
            out.push(name);
        }
        // Advance past what was consumed: "--" plus the name itself.
        rest = &after[2 + raw.len()..];
    }
    out
}

/// Whether the sheet carries a rule for `.{class}` — a `.` before the name and
/// no name-continuation character after it, so `toast` is not "found" inside
/// `.toast-message`.
fn defines_class(css: &str, class: &str) -> bool {
    let body = strip_comments(css);
    let needle = format!(".{class}");
    let mut from = 0usize;
    while let Some(at) = body[from..].find(&needle) {
        let start = from + at;
        let before_ok = start == 0
            || !body[..start]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
        let after = start + needle.len();
        let after_ok = body[after..]
            .chars()
            .next()
            .is_none_or(|c| !(c.is_ascii_alphanumeric() || c == '-' || c == '_'));
        if before_ok && after_ok {
            return true;
        }
        from = start + 1;
    }
    false
}

#[test]
fn shared_tokens_keep_the_values_the_desktop_was_built_on() {
    let shared = parse_tokens(wms_ui::TOKENS_CSS);
    assert!(
        shared.len() >= DESKTOP_TOKEN_VALUES.len(),
        "the shared token sheet lost declarations ({})",
        shared.len()
    );
    for (name, expected) in DESKTOP_TOKEN_VALUES {
        let actual = shared
            .iter()
            .find(|(candidate, _)| candidate == name)
            .map(|(_, value)| value.as_str())
            .unwrap_or_else(|| panic!("{name} is missing from wms_ui::TOKENS_CSS"));
        assert_eq!(
            actual, *expected,
            "{name} changed value in the shared sheet"
        );
    }
}

#[test]
fn shared_tokens_cover_every_variable_the_desktop_sheet_uses() {
    let defined: Vec<String> = parse_tokens(wms_ui::TOKENS_CSS)
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    let used = referenced_vars(APP_CSS);
    assert!(!used.is_empty(), "the scanner must find references at all");
    let missing: Vec<&String> = used.iter().filter(|name| !defined.contains(name)).collect();
    assert!(
        missing.is_empty(),
        "the desktop sheet references variables the shared tokens do not define: {missing:?}"
    );
}

#[test]
fn migrated_components_have_every_class_in_the_desktop_sheet() {
    for class in MIGRATED_COMPONENT_CLASSES {
        assert!(
            defines_class(APP_CSS, class),
            "the desktop sheet no longer styles .{class}, which the shared component paints"
        );
    }
}

/// The accordion and the "coming soon" state are new paint in this client.
/// Without a paint check a future stylesheet edit can silently leave them as
/// unstyled buttons and raw text while the Rust side still believes they work.
#[test]
fn navigation_accordion_classes_have_paint() {
    for class in [
        "grp-btn",
        "grp-panel",
        "submenu",
        "sub-item",
        "soon",
        "coming-soon",
        "coming-mark",
        "coming-title",
    ] {
        assert!(
            defines_class(APP_CSS, class),
            "the desktop sheet no longer styles .{class}, which the navigation paints"
        );
    }
}

#[test]
fn every_icon_name_this_client_uses_is_on_the_shared_catalogue() {
    // The route icons are read from the real method, so a new route with a
    // mistyped glyph fails here instead of rendering nothing in the sidebar.
    let routes = [
        crate::ui::Route::Dashboard,
        crate::ui::Route::Drawings,
        crate::ui::Route::Wps,
        crate::ui::Route::WeldMap,
        crate::ui::Route::Production,
        crate::ui::Route::DataControl,
        crate::ui::Route::FitUpReport,
        crate::ui::Route::VisualReport,
        crate::ui::Route::NdtRequests,
        crate::ui::Route::WeldSummary,
        crate::ui::Route::Quality,
        crate::ui::Route::Materials,
        crate::ui::Route::Welders,
    ];
    for route in routes {
        let name = route.icon();
        assert!(
            wms_ui::CATALOGUE.contains(&name),
            "Route::{route:?} asks for glyph \"{name}\", which the shared catalogue does not know"
        );
    }
    for name in CLIENT_ICON_NAMES {
        assert!(
            wms_ui::CATALOGUE.contains(name),
            "a call site asks for glyph \"{name}\", which the shared catalogue does not know"
        );
    }
}
