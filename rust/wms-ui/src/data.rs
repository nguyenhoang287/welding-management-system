//! The reading surfaces: status pill, page head, card, stat tile, table.
//!
//! <para>Everything here renders DATA that arrived as plain values. No
//! component in this file fetches, formats a domain type, or decides what a
//! state means — the caller says which tone a pill is, because the meaning of
//! "Running" belongs to the app, not to the design system.</para>

use dioxus::prelude::*;

/// The five tones a status may take. The SAME five the .NET app ships, under
/// the same words, so a screenshot of either client reads the same.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PillTone {
    #[default]
    Neutral,
    Ok,
    Warn,
    Bad,
    Info,
}

impl PillTone {
    /// The CSS modifier (`PillTone::Ok` paints as `pill ok`).
    pub fn as_str(self) -> &'static str {
        match self {
            PillTone::Ok => "ok",
            PillTone::Warn => "warn",
            PillTone::Bad => "bad",
            PillTone::Info => "info",
            PillTone::Neutral => "neutral",
        }
    }
}

/// A status chip: soft background + dark ink, the words always inside.
#[component]
pub fn Pill(tone: PillTone, label: String) -> Element {
    rsx! {
        span { class: "pill {tone.as_str()}", "{label}" }
    }
}

/// A page title block: what this is, what it is about, and the actions that
/// belong to the screen as a whole (passed as `children`).
#[component]
pub fn PageHead(
    title: String,
    #[props(default)] sub: Option<String>,
    #[props(default)] children: Option<Element>,
) -> Element {
    rsx! {
        div { class: "page-head",
            div {
                h1 { "{title}" }
                if let Some(sub) = sub {
                    p { class: "page-sub", "{sub}" }
                }
            }
            if let Some(actions) = children {
                div { class: "head-actions", {actions} }
            }
        }
    }
}

/// A card: hairline border, a header with an optional hint and action row, and
/// a body. `flush` removes the body padding for content that carries its own
/// rhythm (tables).
#[component]
pub fn Card(
    title: String,
    #[props(default)] hint: Option<String>,
    #[props(default)] actions: Option<Element>,
    #[props(default = false)] flush: bool,
    children: Element,
) -> Element {
    let body_class = if flush {
        "card-body flush"
    } else {
        "card-body"
    };
    rsx! {
        section { class: "card",
            header {
                div { class: "card-head-text",
                    h2 { "{title}" }
                    if let Some(hint) = hint {
                        span { class: "hint", "{hint}" }
                    }
                }
                if let Some(actions) = actions {
                    div { class: "card-actions", {actions} }
                }
            }
            div { class: "{body_class}", {children} }
        }
    }
}

/// One figure on its own tile.
///
/// <para>The number is NEVER coloured by state (red is reserved for a real
/// failure, and a healthy zero is not one); what the state is lives in the
/// optional pill, which carries words. Without a pill, the note line is
/// ordinary muted ink.</para>
#[component]
pub fn StatCard(
    label: String,
    value: String,
    #[props(default)] note: Option<String>,
    #[props(default)] pill: Option<(PillTone, String)>,
) -> Element {
    rsx! {
        div { class: "stat",
            div { class: "stat-k", "{label}" }
            div { class: "stat-v num", "{value}" }
            if let Some((tone, text)) = pill {
                div { class: "stat-n", Pill { tone, label: text } }
            } else if let Some(note) = note {
                div { class: "stat-n", "{note}" }
            }
        }
    }
}

/// One table cell. Build with the helpers — the shape mirrors what the row
/// needs, so a caller cannot accidentally make a mono cell non-mono by
/// forgetting a flag.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Cell {
    pub text: String,
    pub mono: bool,
    /// Right-aligned tabular figures: a column of numbers must be scannable.
    pub right: bool,
    /// Long text wraps instead of clipping (paths, audit details).
    pub wrap: bool,
    pub pill: Option<(PillTone, String)>,
}

impl Cell {
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            ..Default::default()
        }
    }

    pub fn mono(text: impl Into<String>) -> Self {
        Self {
            mono: true,
            ..Self::text(text)
        }
    }

    pub fn num(text: impl Into<String>) -> Self {
        Self {
            right: true,
            mono: true,
            ..Self::text(text)
        }
    }

    pub fn wrapped(text: impl Into<String>) -> Self {
        Self {
            wrap: true,
            ..Self::text(text)
        }
    }

    pub fn pill(tone: PillTone, label: impl Into<String>) -> Self {
        Self {
            pill: Some((tone, label.into())),
            ..Default::default()
        }
    }
}

/// One table row: its cells plus the optional trailing action cell. `key`
/// drives list reconciliation and must be stable (an id, not an index).
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub key: String,
    pub cells: Vec<Cell>,
    pub action: Option<Element>,
}

impl Row {
    pub fn new(key: impl Into<String>, cells: Vec<Cell>) -> Self {
        Self {
            key: key.into(),
            cells,
            action: None,
        }
    }

    pub fn with_action(mut self, element: Element) -> Self {
        self.action = Some(element);
        self
    }
}

/// ONE class attribute, assembled here: Dioxus rejects a second `class` on
/// the same element, and rsx bodies cannot hold `let`, so the per-cell flags
/// merge in a plain function instead.
fn cell_class(cell: &Cell) -> String {
    let mut class = String::new();
    if cell.mono {
        class.push_str("mono");
    }
    if cell.right {
        if !class.is_empty() {
            class.push(' ');
        }
        class.push('r');
    }
    if cell.wrap {
        if !class.is_empty() {
            class.push(' ');
        }
        class.push_str("wrap");
    }
    class
}

/// A ledger table: sticky header, hairline rows, optional trailing action
/// column. `wide` lets the table scroll horizontally instead of crushing its
/// columns when the window is narrow.
#[component]
pub fn Table(
    columns: Vec<String>,
    rows: Vec<Row>,
    #[props(default = false)] wide: bool,
) -> Element {
    let table_class = if wide { "tbl tbl-wide" } else { "tbl" };
    rsx! {
        div { class: "tbl-wrap",
            table { class: "{table_class}",
                thead {
                    tr {
                        for column in columns.iter() {
                            th { key: "{column}", "{column}" }
                        }
                    }
                }
                tbody {
                    for row in rows.into_iter() {
                        tr { key: "{row.key}",
                            for cell in row.cells.into_iter() {
                                td {
                                    class: "{cell_class(&cell)}",
                                    // Borrowed, not moved: the else branch still
                                    // reads `cell.text` after this.
                                    if let Some((tone, label)) = cell.pill.as_ref() {
                                        Pill { tone: *tone, label: label.clone() }
                                    } else {
                                        "{cell.text}"
                                    }
                                }
                            }
                            if let Some(action) = row.action {
                                td { class: "action-cell", {action} }
                            }
                        }
                    }
                }
            }
        }
    }
}
