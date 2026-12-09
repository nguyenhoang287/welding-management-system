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
    /// A dense screen (a data grid) spends less height on the title block.
    #[props(default = false)]
    compact: bool,
    /// Pop this screen out into a window of its own. Drawn as the first tool
    /// button of the action row when the frame can open windows.
    #[props(default)]
    on_pop_out: Option<EventHandler<()>>,
    #[props(default)] children: Option<Element>,
) -> Element {
    let head_class = if compact {
        "page-head compact"
    } else {
        "page-head"
    };
    let has_actions = children.is_some() || on_pop_out.is_some();
    rsx! {
        div { class: "{head_class}",
            div {
                h1 { "{title}" }
                if let Some(sub) = sub {
                    p { class: "page-sub", "{sub}" }
                }
            }
            if has_actions {
                div { class: "head-actions",
                    if let Some(pop_out) = on_pop_out {
                        button {
                            class: "btn",
                            "aria-label": "Open in a new window",
                            title: "Open in a new window",
                            onclick: move |_| pop_out.call(()),
                            crate::icon::Icon { name: "external-link".to_string() }
                        }
                    }
                    if let Some(actions) = children {
                        {actions}
                    }
                }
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

/// One bar, split out so the rsx! loop body stays declarative.
#[component]
fn TrendBar(day: String, count: i64, max: i64, index: usize, bar_width: f64) -> Element {
    let height = 40.0 * count as f64 / max as f64;
    let x = index as f64 * bar_width + bar_width * 0.15;
    let y = 40.0 - height;
    let width = bar_width * 0.7;
    rsx! {
        rect { x: "{x}", y: "{y}", width: "{width}", height: "{height}", rx: "0.8",
            title { "{day}: {count}" }
        }
    }
}

/// A 14-day bar chart with no JavaScript and no chart library. The caller
/// passes plain `(day label, count)` pairs so this crate never learns a domain
/// type; an error is distinct from an empty series (a broken read is not a
/// quiet week). Port of the .NET TrendChart.razor.
#[component]
pub fn TrendChart(label: String, points: Vec<(String, i64)>, error: Option<String>) -> Element {
    if error.is_some() {
        return rsx! { p { class: "chart-empty chart-error", role: "alert", "Không đọc được dữ liệu biểu đồ." } };
    }
    let max = points.iter().map(|(_, count)| *count).max().unwrap_or(0);
    if points.is_empty() || max <= 0 {
        return rsx! { p { class: "chart-empty", "Chưa có dữ liệu" } };
    }
    let bar_width = 100.0 / points.len() as f64;
    let first = points.first().map(|p| p.0.clone()).unwrap_or_default();
    let last = points.last().map(|p| p.0.clone()).unwrap_or_default();
    rsx! {
        div { class: "chart",
            svg { class: "chart-svg", view_box: "0 0 100 42", preserve_aspect_ratio: "none",
                role: "img", "aria-label": "{label}",
                for index in 0..points.len() {
                    TrendBar {
                        day: points[index].0.clone(),
                        count: points[index].1,
                        max,
                        index,
                        bar_width,
                    }
                }
            }
            div { class: "chart-axis",
                span { "{first}" }
                span { class: "chart-max", "{label} · cao nhất {max}" }
                span { "{last}" }
            }
        }
    }
}
/// A labelled meter bar: words and numbers next to the bar, plus ARIA so a
/// screen reader hears the value rather than seeing only a filled rectangle.
#[component]
pub fn MeterBar(label: String, value: Option<f64>, hint: Option<String>) -> Element {
    let pct = value.unwrap_or(0.0).clamp(0.0, 100.0);
    let width = format!("width: {pct:.0}%;");
    let shown = match value {
        Some(number) => format!("{number:.0}%"),
        None => "đang đo…".to_string(),
    };
    rsx! {
        div { class: "meter",
            div { class: "meter-head", label { "{label}" } span { class: "meter-val", "{shown}" } }
            div { class: "meter-bar", role: "progressbar", "aria-label": "{label}",
                "aria-valuemin": "0", "aria-valuemax": "100", "aria-valuenow": "{pct:.0}",
                span { style: "{width}" }
            }
            if let Some(hint) = hint { p { class: "meter-hint muted small", "{hint}" } }
        }
    }
}
