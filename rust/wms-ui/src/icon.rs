//! One Lucide glyph, drawn from inlined path data.
//!
//! <para>The paths are the same ones the .NET client and the Rust desktop
//! client use, so every client shows the same picture for the same word while
//! they coexist. Nothing is fetched: these machines run offline, and a missing
//! icon must degrade to an empty box rather than to a network error.</para>
//!
//! <para>The icon set is a FIXED catalogue, like the permission catalogue: a
//! name this file does not know renders nothing instead of inventing a shape,
//! which is why [`Icon`] takes a plain `String` rather than an enum — a caller
//! that wants a glyph not on this list must add it here, where it is reviewed
//! once.</para>

use dioxus::prelude::*;

/// The catalogue of glyph names this crate knows, like the permission
/// catalogue: a name outside it renders nothing rather than inventing a shape.
/// Hosts validate their names against this list (the desktop client's
/// `style_contract` tests do exactly that), so a typo surfaces as a test
/// failure instead of a blank box in the field.
///
/// KEEP IN SYNC with the match arms below: adding an arm adds the name here,
/// and adding a name here adds the arm.
pub const CATALOGUE: &[&str] = &[
    // shared with the desktop client (wms-desktop)
    "layout-dashboard",
    "factory",
    "map",
    "pencil-ruler",
    "package",
    "users",
    "award",
    "circle-check",
    "upload",
    "download",
    "search",
    "filter",
    "alert-triangle",
    "menu",
    "log-out",
    "chevron-right",
    "chevron-left",
    "chevron-down",
    "chevron-up",
    "calendar",
    "check",
    // manager additions
    "server",
    "database",
    "activity",
    "sliders",
    "archive",
    "rotate-ccw",
    "rotate-cw",
    "file-text",
    "table",
    "columns-3",
    "shield-check",
    "shield",
    "key-round",
    "play",
    "square",
    "save",
    "refresh-cw",
    "hard-drive",
    "clock",
    "plus",
    "x",
    "external-link",
    "user-plus",
    "lock",
    "info",
];

#[component]
pub fn Icon(name: String) -> Element {
    let body = match name.as_str() {
        // --- shared with the desktop client (wms-desktop/src/ui.rs) ---------
        "layout-dashboard" => rsx! {
            rect { width: "7", height: "9", x: "3", y: "3", rx: "1" }
            rect { width: "7", height: "5", x: "14", y: "3", rx: "1" }
            rect { width: "7", height: "9", x: "14", y: "12", rx: "1" }
            rect { width: "7", height: "5", x: "3", y: "16", rx: "1" }
        },
        "users" => rsx! {
            path { d: "M16 21v-2a4 4 0 0 0-4-4H6a4 4 0 0 0-4 4v2" }
            circle { cx: "9", cy: "7", r: "4" }
            path { d: "M22 21v-2a4 4 0 0 0-3-3.87" }
        },
        "circle-check" => rsx! {
            circle { cx: "12", cy: "12", r: "10" }
            path { d: "m9 12 2 2 4-4" }
        },
        "alert-triangle" => rsx! {
            path { d: "m21.73 18-8-14a2 2 0 0 0-3.48 0l-8 14A2 2 0 0 0 4 21h16a2 2 0 0 0 1.73-3" }
            path { d: "M12 9v4" }
            path { d: "M12 17h.01" }
        },
        "menu" => rsx! {
            path { d: "M4 5h16" }
            path { d: "M4 12h16" }
            path { d: "M4 19h16" }
        },
        "log-out" => rsx! {
            path { d: "m16 17 5-5-5-5" }
            path { d: "M21 12H9" }
            path { d: "M9 21H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h4" }
        },
        "chevron-right" => rsx! { path { d: "m9 18 6-6-6-6" } },
        "chevron-left" => rsx! { path { d: "m15 18-6-6 6-6" } },
        "chevron-down" => rsx! { path { d: "m6 9 6 6 6-6" } },
        "chevron-up" => rsx! { path { d: "m18 15-6-6-6 6" } },
        "calendar" => rsx! {
            rect { width: "18", height: "18", x: "3", y: "4", rx: "2" }
            path { d: "M16 2v4" }
            path { d: "M8 2v4" }
            path { d: "M3 10h18" }
        },
        "check" => rsx! { path { d: "M20 6 9 17l-5-5" } },
        // The desktop client's remaining glyphs, ported verbatim from
        // wms-desktop/src/ui.rs (paths are byte-identical, so both clients keep
        // drawing the same picture for the same word).
        "factory" => rsx! {
            path { d: "M2 20a2 2 0 0 0 2 2h16a2 2 0 0 0 2-2V8l-7 5V8l-7 5V4a2 2 0 0 0-2-2H4a2 2 0 0 0-2 2Z" }
        },
        "map" => rsx! {
            path { d: "M14.106 5.553a2 2 0 0 0 1.788 0l3.659-1.83A1 1 0 0 1 21 4.619v12.764a1 1 0 0 1-.553.894l-4.553 2.277a2 2 0 0 1-1.788 0l-4.212-2.106a2 2 0 0 0-1.788 0l-3.659 1.83A1 1 0 0 1 3 19.381V6.618a1 1 0 0 1 .553-.894l4.553-2.277a2 2 0 0 1 1.788 0z" }
            path { d: "M15 5.764v15" }
        },
        "pencil-ruler" => rsx! {
            path { d: "M13 7 8.7 2.7a2.41 2.41 0 0 0-3.4 0L2.7 5.3a2.41 2.41 0 0 0 0 3.4L7 13" }
            path { d: "m18 16 2-2" }
            path { d: "m17 11 4.3 4.3c.94.94.94 2.46 0 3.4l-2.6 2.6c-.94.94-2.46.94-3.4 0L11 17" }
        },
        "package" => rsx! {
            path { d: "M11 21.73a2 2 0 0 0 2 0l7-4A2 2 0 0 0 21 16V8a2 2 0 0 0-1-1.73l-7-4a2 2 0 0 0-2 0l-7 4A2 2 0 0 0 3 8v8a2 2 0 0 0 1 1.73z" }
            path { d: "M12 22V12" }
            polyline { points: "3.29 7 12 12 20.71 7" }
        },
        "award" => rsx! {
            circle { cx: "12", cy: "8", r: "6" }
            path { d: "m15.477 12.89 1.515 8.526a.5.5 0 0 1-.81.47l-3.58-2.687a1 1 0 0 0-1.197 0l-3.586 2.686a.5.5 0 0 1-.81-.469l1.514-8.526" }
        },
        "upload" => rsx! {
            path { d: "M12 3v12" }
            path { d: "m17 8-5-5-5 5" }
            path { d: "M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4" }
        },
        "download" => rsx! {
            path { d: "M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4" }
            polyline { points: "7 10 12 15 17 10" }
            line { x1: "12", x2: "12", y1: "15", y2: "3" }
        },
        "search" => rsx! {
            circle { cx: "11", cy: "11", r: "8" }
            path { d: "m21 21-4.3-4.3" }
        },
        "filter" => rsx! {
            path { d: "M4 5h16" }
            path { d: "M7 12h10" }
            path { d: "M10 19h4" }
            // The dots read as "value here" only against the surface they sit
            // on, hence the token and not currentColor.
            circle { cx: "8", cy: "5", r: "2", fill: "var(--surface)" }
            circle { cx: "15", cy: "12", r: "2", fill: "var(--surface)" }
            circle { cx: "12", cy: "19", r: "2", fill: "var(--surface)" }
        },
        // --- manager additions ----------------------------------------------
        "server" => rsx! {
            rect { width: "20", height: "8", x: "2", y: "2", rx: "2", ry: "2" }
            rect { width: "20", height: "8", x: "2", y: "14", rx: "2", ry: "2" }
            line { x1: "6", y1: "6", x2: "6.01", y2: "6" }
            line { x1: "6", y1: "18", x2: "6.01", y2: "18" }
        },
        "database" => rsx! {
            ellipse { cx: "12", cy: "5", rx: "9", ry: "3" }
            path { d: "M3 5v14a9 3 0 0 0 18 0V5" }
            path { d: "M3 12a9 3 0 0 0 18 0" }
        },
        "activity" => rsx! { polyline { points: "22 12 18 12 15 21 9 3 6 12 2 12" } },
        "sliders" => rsx! {
            line { x1: "21", y1: "4", x2: "14", y2: "4" }
            line { x1: "10", y1: "4", x2: "3", y2: "4" }
            line { x1: "21", y1: "12", x2: "12", y2: "12" }
            line { x1: "8", y1: "12", x2: "3", y2: "12" }
            line { x1: "21", y1: "20", x2: "16", y2: "20" }
            line { x1: "12", y1: "20", x2: "3", y2: "20" }
            line { x1: "14", y1: "2", x2: "14", y2: "6" }
            line { x1: "8", y1: "10", x2: "8", y2: "14" }
            line { x1: "16", y1: "18", x2: "16", y2: "22" }
        },
        "archive" => rsx! {
            rect { width: "20", height: "5", x: "2", y: "3", rx: "1" }
            path { d: "M4 8v11a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8" }
            path { d: "M10 12h4" }
        },
        "rotate-ccw" => rsx! {
            path { d: "M3 12a9 9 0 1 0 9-9 9.75 9.75 0 0 0-6.74 2.74L3 8" }
            path { d: "M3 3v5h5" }
        },
        "rotate-cw" => rsx! {
            path { d: "M21 12a9 9 0 1 1-9-9c2.52 0 4.93 1 6.74 2.74L21 8" }
            path { d: "M21 3v5h-5" }
        },
        "file-text" => rsx! {
            path { d: "M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z" }
            polyline { points: "14 2 14 8 20 8" }
            line { x1: "16", y1: "13", x2: "8", y2: "13" }
            line { x1: "16", y1: "17", x2: "8", y2: "17" }
            line { x1: "10", y1: "9", x2: "8", y2: "9" }
        },
        "table" => rsx! {
            path { d: "M12 3v18" }
            rect { width: "18", height: "18", x: "3", y: "3", rx: "2" }
            path { d: "M3 9h18" }
            path { d: "M3 15h18" }
        },
        "columns-3" => rsx! {
            rect { width: "18", height: "18", x: "3", y: "3", rx: "2" }
            path { d: "M9 3v18" }
            path { d: "M15 3v18" }
        },
        "shield-check" => rsx! {
            path { d: "M20 13c0 5-3.5 7.5-7.66 8.95a1 1 0 0 1-.67-.01C7.5 20.5 4 18 4 13V6a1 1 0 0 1 1-1c2 0 4.5-1.2 6.24-2.72a1.17 1.17 0 0 1 1.52 0C14.51 3.81 17 5 19 5a1 1 0 0 1 1 1z" }
            path { d: "m9 12 2 2 4-4" }
        },
        "shield" => rsx! {
            path { d: "M20 13c0 5-3.5 7.5-7.66 8.95a1 1 0 0 1-.67-.01C7.5 20.5 4 18 4 13V6a1 1 0 0 1 1-1c2 0 4.5-1.2 6.24-2.72a1.17 1.17 0 0 1 1.52 0C14.51 3.81 17 5 19 5a1 1 0 0 1 1 1z" }
        },
        "key-round" => rsx! {
            path { d: "M2.586 17.414A2 2 0 0 0 2 18.828V21a1 1 0 0 0 1 1h3a1 1 0 0 0 1-1v-1a1 1 0 0 1 1-1h1a1 1 0 0 0 1-1v-1a1 1 0 0 1 1-1h.172a2 2 0 0 0 1.414-.586l.814-.814a6.5 6.5 0 1 0-4-4z" }
            circle { cx: "16.5", cy: "7.5", r: ".5", fill: "currentColor" }
        },
        "play" => rsx! { polygon { points: "6 3 20 12 6 21 6 3" } },
        "square" => rsx! { rect { width: "18", height: "18", x: "3", y: "3", rx: "2" } },
        "save" => rsx! {
            path { d: "M15.2 3a2 2 0 0 1 1.4.6l3.8 3.8a2 2 0 0 1 .6 1.4V19a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2z" }
            path { d: "M17 21v-7a1 1 0 0 0-1-1H8a1 1 0 0 0-1 1v7" }
            path { d: "M7 3v4a1 1 0 0 0 1 1h7" }
        },
        "refresh-cw" => rsx! {
            path { d: "M3 12a9 9 0 0 1 9-9 9.75 9.75 0 0 1 6.74 2.74L21 8" }
            path { d: "M21 3v5h-5" }
            path { d: "M21 12a9 9 0 0 1-9 9 9.75 9.75 0 0 1-6.74-2.74L3 16" }
            path { d: "M8 16H3v5" }
        },
        "hard-drive" => rsx! {
            line { x1: "22", y1: "12", x2: "2", y2: "12" }
            path { d: "M5.45 5.11 2 12v6a2 2 0 0 0 2 2h16a2 2 0 0 0 2-2v-6l-3.45-6.89A2 2 0 0 0 16.76 4H7.24a2 2 0 0 0-1.79 1.11z" }
            line { x1: "6", y1: "16", x2: "6.01", y2: "16" }
            line { x1: "10", y1: "16", x2: "10.01", y2: "16" }
        },
        "clock" => rsx! {
            circle { cx: "12", cy: "12", r: "10" }
            polyline { points: "12 6 12 12 16 14" }
        },
        "plus" => rsx! {
            path { d: "M5 12h14" }
            path { d: "M12 5v14" }
        },
        "x" => rsx! {
            path { d: "M18 6 6 18" }
            path { d: "m6 6 12 12" }
        },
        "external-link" => rsx! {
            path { d: "M15 3h6v6" }
            path { d: "M10 14 21 3" }
            path { d: "M18 13v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h6" }
        },
        "user-plus" => rsx! {
            path { d: "M2 21a8 8 0 0 1 13.292-6" }
            circle { cx: "10", cy: "8", r: "5" }
            path { d: "M19 16v6" }
            path { d: "M22 19h-6" }
        },
        "lock" => rsx! {
            rect { width: "18", height: "11", x: "3", y: "11", rx: "2", ry: "2" }
            path { d: "M7 11V7a5 5 0 0 1 10 0v4" }
        },
        "info" => rsx! {
            circle { cx: "12", cy: "12", r: "10" }
            path { d: "M12 16v-4" }
            path { d: "M12 8h.01" }
        },
        _ => rsx! {},
    };

    rsx! {
        svg { class: "ic", view_box: "0 0 24 24", "aria-hidden": "true", {body} }
    }
}
