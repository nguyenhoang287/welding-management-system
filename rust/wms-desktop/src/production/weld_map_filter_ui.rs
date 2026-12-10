//! Excel-style column filter draft and modal dialog for the Weld Map sheet.

use std::collections::BTreeSet;

use dioxus::prelude::*;

use crate::ui;
use crate::weld_map_filter::{
    ColumnFilter, ColumnFilters, DisplayColumn, FilterValue, distinct_values, parse_number_bound,
};

/// One open column-filter panel kept separate from applied filters so Cancel
/// never disturbs the active result set.
#[derive(Clone)]
pub(super) struct WeldMapFilterDraft {
    pub(super) column: DisplayColumn,
    pub(super) applied: ColumnFilter,
    pub(super) values: Option<BTreeSet<FilterValue>>,
    pub(super) minimum: String,
    pub(super) maximum: String,
    pub(super) search: String,
    pub(super) error: Option<String>,
    /// The header button that opened this draft so closing returns focus there.
    pub(super) trigger_id: String,
}

impl WeldMapFilterDraft {
    pub(super) fn new(column: DisplayColumn, applied: Option<&ColumnFilter>) -> Self {
        let applied = applied.cloned().unwrap_or_default();
        Self {
            column,
            values: applied.values.clone(),
            minimum: applied
                .minimum
                .map(|value| value.to_string())
                .unwrap_or_default(),
            maximum: applied
                .maximum
                .map(|value| value.to_string())
                .unwrap_or_default(),
            applied,
            search: String::new(),
            error: None,
            trigger_id: String::new(),
        }
    }

    fn focus_panel(&self) {
        let panel_id = self.panel_id();
        spawn(async move {
            let script = format!("document.getElementById({panel_id:?})?.focus();");
            let _ = dioxus::document::eval(&script).await;
        });
    }

    fn panel_id(&self) -> String {
        format!("weld-map-filter-{}", self.column.key)
    }

    fn restore_trigger(&self) {
        let trigger_id = self.trigger_id.clone();
        spawn(async move {
            let script = format!("document.getElementById({trigger_id:?})?.focus();");
            let _ = dioxus::document::eval(&script).await;
        });
    }

    fn toggle_value(&mut self, value: FilterValue, all_values: &[FilterValue]) {
        let values = self
            .values
            .get_or_insert_with(|| all_values.iter().cloned().collect());
        if !values.remove(&value) {
            values.insert(value);
        }
    }

    pub(super) fn select_all(&mut self) {
        self.values = None;
    }

    pub(super) fn clear(&mut self) {
        self.values = Some(BTreeSet::new());
        self.minimum.clear();
        self.maximum.clear();
        self.error = None;
    }

    pub(super) fn apply(&mut self) -> Result<ColumnFilter, String> {
        let result = (|| {
            let minimum = parse_number_bound(&self.minimum)?;
            let maximum = parse_number_bound(&self.maximum)?;
            if let (Some(minimum), Some(maximum)) = (minimum, maximum)
                && minimum > maximum
            {
                return Err("Minimum must be less than or equal to maximum.".to_string());
            }
            Ok(ColumnFilter {
                values: self.values.clone(),
                minimum,
                maximum,
            })
        })();
        match result {
            Ok(filter) => {
                self.applied = filter.clone();
                self.error = None;
                Ok(filter)
            }
            Err(message) => {
                self.error = Some(message.clone());
                Err(message)
            }
        }
    }
}

/// Column filter panel rendered outside `.dc-scroll` so overflow never clips it.
#[component]
pub(super) fn WeldMapColumnFilter(
    draft: Signal<Option<WeldMapFilterDraft>>,
    rows: Signal<Vec<wms_contract::WeldMapRowDto>>,
    columns: Vec<DisplayColumn>,
    filters: Signal<ColumnFilters>,
) -> Element {
    let Some(draft_value) = draft() else {
        return rsx! {};
    };
    let rows = rows.read();
    let column = draft_value.column.clone();
    let values = distinct_values(&rows, &columns, &column, &filters(), &draft_value.search);
    let all_values = distinct_values(&rows, &columns, &column, &filters(), "");
    let value_count = draft_value
        .values
        .as_ref()
        .map_or(all_values.len(), BTreeSet::len);
    let close = move |_| {
        let current = draft();
        draft.set(None);
        if let Some(current) = current {
            current.restore_trigger();
        }
    };
    let title = format!("Filter {}", column.label);
    draft_value.focus_panel();

    rsx! {
        div {
            class: "filter-panel-backdrop",
            onmousedown: move |_| {
                let current = draft();
                draft.set(None);
                if let Some(current) = current {
                    current.restore_trigger();
                }
            },
        }
        section {
            id: "{draft_value.panel_id()}",
            class: "filter-panel",
            role: "dialog",
            "aria-modal": "true",
            "aria-label": "{title}",
            tabindex: "-1",
            onmousedown: move |event| event.stop_propagation(),
            onkeydown: move |event| {
                if event.key() == Key::Escape {
                    event.stop_propagation();
                    let current = draft();
                    draft.set(None);
                    if let Some(current) = current {
                        current.restore_trigger();
                    }
                }
            },
            header {
                class: "filter-panel-head",
                div {
                    strong { "{column.label}" }
                    span { "Select values or enter a range" }
                }
                button {
                    class: "btn icon-btn",
                    r#type: "button",
                    "aria-label": "Close column filter",
                    title: "Close",
                    onclick: close,
                    "×"
                }
            }
            if column.is_number() {
                div { class: "filter-range",
                    label { class: "field",
                        span { "Minimum" }
                        input {
                            class: "inp num",
                            r#type: "number",
                            step: "any",
                            placeholder: "Any",
                            value: "{draft().unwrap().minimum}",
                            oninput: move |event| {
                                if let Some(current) = draft.write().as_mut() {
                                    current.minimum = event.value();
                                    current.error = None;
                                }
                            }
                        }
                    }
                    label { class: "field",
                        span { "Maximum" }
                        input {
                            class: "inp num",
                            r#type: "number",
                            step: "any",
                            placeholder: "Any",
                            value: "{draft().unwrap().maximum}",
                            oninput: move |event| {
                                if let Some(current) = draft.write().as_mut() {
                                    current.maximum = event.value();
                                    current.error = None;
                                }
                            }
                        }
                    }
                }
            }
            div { class: "filter-search search-wrap",
                ui::Icon { name: "search".to_string() }
                input {
                    class: "inp",
                    "aria-label": "Search {column.label} values",
                    placeholder: "Find a value",
                    value: "{draft().unwrap().search}",
                    oninput: move |event| {
                        if let Some(current) = draft.write().as_mut() {
                            current.search = event.value();
                        }
                    }
                }
            }
            div { class: "filter-list-actions",
                button {
                    class: "btn",
                    r#type: "button",
                    onclick: move |_| {
                        if let Some(current) = draft.write().as_mut() {
                            current.select_all();
                        }
                    },
                    "Select all"
                }
                button {
                    class: "btn",
                    r#type: "button",
                    onclick: move |_| {
                        if let Some(current) = draft.write().as_mut() {
                            current.clear();
                        }
                    },
                    "Clear"
                }
            }
            div { class: "filter-values", role: "group", "aria-label": "{column.label} values",
                if values.is_empty() {
                    p { class: "filter-no-values", "No values match this search." }
                }
                for value in values {
                    {
                        let selected = draft().unwrap().values.as_ref().is_none_or(|selected| {
                            selected.iter().any(|candidate| candidate.normalized == value.normalized)
                        });
                        let value_for_click = value.clone();
                        let all_for_click = all_values.clone();
                        rsx! {
                            label {
                                class: "filter-value",
                                key: "{value.label()}",
                                input {
                                    r#type: "checkbox",
                                    checked: selected,
                                    onchange: move |_| {
                                        if let Some(current) = draft.write().as_mut() {
                                            current.toggle_value(value_for_click.clone(), &all_for_click);
                                        }
                                    }
                                }
                                span { title: "{value.label()}", "{value.label()}" }
                            }
                        }
                    }
                }
            }
            if let Some(error) = draft().unwrap().error {
                p { class: "field-error", role: "alert", "{error}" }
            }
            footer { class: "filter-panel-actions",
                span { class: "result-note", "{value_count} selected" }
                button {
                    class: "btn primary",
                    r#type: "button",
                    onclick: move |_| {
                        let result = draft.write().as_mut().and_then(|current| current.apply().ok());
                        if let Some(filter) = result {
                            if filter.is_active() {
                                filters.write().insert(column.key.clone(), filter);
                            } else {
                                filters.write().remove(&column.key);
                            }
                            let current = draft();
                            draft.set(None);
                            if let Some(current) = current {
                                current.restore_trigger();
                            }
                        }
                    },
                    "Apply"
                }
            }
        }
    }
}
