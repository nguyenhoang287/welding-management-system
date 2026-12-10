//! Unified DataSheet renderers, column picker, and pager.
//!
//! All six spreadsheet screens share one pane renderer (`render_split_sheet`
//! for frozen+scrolling sheets and `render_flat_sheet` for the single-table WPS
//! sheet), eliminating duplicated left/right table markup while keeping
//! `ActiveCellInput` as the sole subscriber to the typing `draft` signal.

use std::collections::BTreeSet;

use dioxus::prelude::*;

use super::model::{
    ActiveCell, ActiveCellInput, CellRef, GridColumn, ROW_HEIGHT, SheetRow, row_key,
    selection_bounds,
};
use super::state::SheetState;

pub(crate) type CellToneFn<'a, R, C> = &'a dyn Fn(&R, &C) -> Option<&'static str>;
pub(crate) type HeadRenderFn<'a, C> = &'a dyn Fn(&C, bool, Option<&str>) -> Element;
pub(crate) type CustomCellFn<'a, R, C> = &'a dyn Fn(&R, &C) -> Option<Element>;

/// Configuration for a split-pane virtualized spreadsheet (`.dc-left` frozen +
/// `.dc-right` scrolling).
pub(crate) struct SplitSheetOptions<'a, R, C> {
    pub(crate) rows: &'a [R],
    pub(crate) columns: &'a [C],
    /// Leading columns eligible for Shift+click range selection (excludes any
    /// trailing non-selectable action column like QC Holds' Release button).
    pub(crate) selectable_len: usize,
    pub(crate) state: SheetState,
    pub(crate) window: (usize, usize),
    pub(crate) is_frozen: &'a dyn Fn(&C, usize) -> bool,
    /// When true, frozen columns omit inline widths so CSS width rules
    /// (`.dc-sub`, `.dc-facility`, `.dc-drawing`, `.dc-joint`) govern the seam.
    pub(crate) css_frozen_widths: bool,
    pub(crate) is_editable: &'a dyn Fn(&R, &C) -> bool,
    /// Optional tooltip suffix on read-only cells (e.g. Data Control's
    /// `" — append-only QC evidence"`).
    pub(crate) readonly_tooltip_suffix: Option<&'static str>,
    /// Adds `.dc-readonly-cell` on non-editable `<td>` elements.
    pub(crate) mark_readonly_td: bool,
    /// Adds `.ro` on non-active read-only `.dc-cell` elements.
    pub(crate) mark_ro_cell: bool,
    pub(crate) cell_tone: Option<CellToneFn<'a, R, C>>,
    /// Custom `<th>` renderer (used by Weld Map column filter buttons).
    pub(crate) render_head: Option<HeadRenderFn<'a, C>>,
    /// Custom `<td>` renderer (used by QC Holds' Release button column).
    pub(crate) render_custom_cell: Option<CustomCellFn<'a, R, C>>,
    pub(crate) on_keydown: EventHandler<KeyboardEvent>,
    pub(crate) on_row_double_click: Option<EventHandler<R>>,
    /// Fired when an active cell input blurs; receives `(row_key, column_key)`.
    pub(crate) on_blur_commit: Option<EventHandler<(String, String)>>,
}

/// Configuration for a single-pane spreadsheet without frozen split (WPS).
#[allow(dead_code)]
pub(crate) struct FlatSheetOptions<'a, R, C> {
    pub(crate) rows: &'a [R],
    pub(crate) columns: &'a [C],
    pub(crate) table_class: &'static str,
    pub(crate) state: SheetState,
    pub(crate) is_editable: &'a dyn Fn(&R, &C) -> bool,
    pub(crate) render_custom_cell: Option<CustomCellFn<'a, R, C>>,
    pub(crate) trailing_head: Option<&'static str>,
    pub(crate) render_trailing_cell: Option<&'a dyn Fn(&R) -> Element>,
    pub(crate) on_keydown: EventHandler<KeyboardEvent>,
    pub(crate) on_blur_commit: Option<EventHandler<(String, String)>>,
}

struct CellRenderCtx<'a, R, C> {
    active_cell: Option<&'a ActiveCell>,
    selection: Option<(usize, usize, usize, usize)>,
    state: SheetState,
    css_frozen_widths: bool,
    is_editable: &'a dyn Fn(&R, &C) -> bool,
    readonly_tooltip_suffix: Option<&'static str>,
    mark_readonly_td: bool,
    mark_ro_cell: bool,
    cell_tone: Option<CellToneFn<'a, R, C>>,
    render_custom_cell: Option<CustomCellFn<'a, R, C>>,
    on_blur_commit: Option<EventHandler<(String, String)>>,
    sync_draft_on_select: bool,
    shift_select: bool,
}

fn default_head_cell<C: GridColumn>(
    column: &C,
    frozen: bool,
    css_frozen_widths: bool,
    active_key: Option<&str>,
) -> Element {
    let key = column.key();
    let mut head_class = column.td_class().to_string();
    if active_key == Some(key) {
        if !head_class.is_empty() {
            head_class.push(' ');
        }
        head_class.push_str("dc-active-col");
    }
    let style = column.width_style(css_frozen_widths, frozen);
    let header = column.header();
    rsx! {
        th {
            key: "{key}",
            scope: "col",
            class: "{head_class}",
            style: "{style}",
            title: "{header}",
            "{header}"
        }
    }
}

fn render_cell<R: SheetRow, C: GridColumn>(
    row: &R,
    column: &C,
    row_index: usize,
    column_index: usize,
    frozen: bool,
    ctx: &CellRenderCtx<'_, R, C>,
) -> Element {
    if let Some(custom) = ctx.render_custom_cell
        && let Some(element) = custom(row, column)
    {
        return element;
    }

    let row_id = row_key(row);
    let key = column.key().to_string();
    let value = row.text(&key);
    let can_edit = (ctx.is_editable)(row, column);
    let is_active = ctx
        .active_cell
        .is_some_and(|cell| cell.row == row_id && cell.key == key);
    let is_editing = is_active && ctx.active_cell.is_some_and(|cell| cell.editing);
    let input_value = if is_editing {
        ctx.active_cell
            .map(|cell| cell.draft.clone())
            .unwrap_or_default()
    } else {
        value.clone()
    };

    let in_range = ctx
        .selection
        .is_some_and(|(first_row, last_row, first_column, last_column)| {
            row_index >= first_row
                && row_index <= last_row
                && column_index >= first_column
                && column_index <= last_column
        });

    let mut td_class = column.td_class().to_string();
    if in_range {
        if !td_class.is_empty() {
            td_class.push(' ');
        }
        td_class.push_str("dc-selected");
    }
    if ctx.mark_readonly_td && !can_edit {
        if !td_class.is_empty() {
            td_class.push(' ');
        }
        td_class.push_str("dc-readonly-cell");
    }

    let tooltip = match (can_edit, ctx.readonly_tooltip_suffix) {
        (false, Some(suffix)) => format!("{value}{suffix}"),
        _ => value.clone(),
    };
    let style = column.width_style(ctx.css_frozen_widths, frozen);

    let mut active_sig = ctx.state.active;
    let mut anchor_sig = ctx.state.anchor;
    let mut draft_sig = ctx.state.draft;
    let on_blur_commit = ctx.on_blur_commit;

    rsx! {
        td {
            key: "{key}",
            class: "{td_class}",
            style: "{style}",
            if is_active {
                ActiveCellInput {
                    value: input_value,
                    can_edit,
                    editing: is_editing,
                    title: tooltip,
                    draft: draft_sig,
                    on_click: {
                        let row_for_click = row_id.clone();
                        let key_for_click = key.clone();
                        move |_| {
                            if can_edit
                                && !is_editing
                                && let Some(current) = active_sig.write().as_mut()
                                && current.row == row_for_click
                                && current.key == key_for_click
                            {
                                current.editing = true;
                                draft_sig.set(current.draft.clone());
                            }
                        }
                    },
                    on_input: {
                        let row_for_input = row_id.clone();
                        let key_for_input = key.clone();
                        move |typed: String| {
                            if !can_edit {
                                return;
                            }
                            if active_sig().as_ref().is_some_and(|current| {
                                current.row == row_for_input && current.key == key_for_input
                            }) {
                                draft_sig.set(typed);
                                if let Some(current) = active_sig.write().as_mut() {
                                    current.editing = true;
                                }
                            }
                        }
                    },
                    on_blur: {
                        let row_for_blur = row_id.clone();
                        let key_for_blur = key.clone();
                        move |_| {
                            if let Some(handler) = on_blur_commit {
                                handler.call((row_for_blur.clone(), key_for_blur.clone()));
                            }
                        }
                    },
                }
            } else {
                {
                    let mut inner_class = if can_edit {
                        "dc-cell editable".to_string()
                    } else if ctx.mark_ro_cell {
                        "dc-cell ro".to_string()
                    } else {
                        "dc-cell".to_string()
                    };
                    if column.numeric() {
                        inner_class.push_str(" r num");
                    }
                    if let Some(tone_fn) = ctx.cell_tone
                        && let Some(tone) = tone_fn(row, column)
                    {
                        inner_class.push_str(&format!(" tone-{tone}"));
                    }
                    let row_for_click = row_id.clone();
                    let key_for_click = key.clone();
                    let value_for_click = value.clone();
                    let shift_select = ctx.shift_select;
                    let sync_draft = ctx.sync_draft_on_select;
                    rsx! {
                        div {
                            class: "{inner_class}",
                            role: "gridcell",
                            tabindex: "-1",
                            title: "{tooltip}",
                            onclick: move |event: MouseEvent| {
                                if shift_select && (!event.modifiers().shift() || anchor_sig().is_none()) {
                                    anchor_sig.set(Some(CellRef {
                                        row: row_for_click.clone(),
                                        key: key_for_click.clone(),
                                    }));
                                }
                                active_sig.set(Some(ActiveCell {
                                    row: row_for_click.clone(),
                                    key: key_for_click.clone(),
                                    draft: value_for_click.clone(),
                                    original: value_for_click.clone(),
                                    editing: false,
                                }));
                                if sync_draft {
                                    draft_sig.set(value_for_click.clone());
                                }
                            },
                            "{value}"
                        }
                    }
                }
            }
        }
    }
}

/// Render ONE side (frozen `.dc-left` or scrolling `.dc-right`) of a split sheet.
fn render_pane<R: SheetRow + Clone + 'static, C: GridColumn>(
    pane_class: &'static str,
    table_class: &'static str,
    frozen_pane: bool,
    options: &SplitSheetOptions<'_, R, C>,
    ctx: &CellRenderCtx<'_, R, C>,
) -> Element {
    let (window_start, window_end) = options.window;
    let active_key = ctx.active_cell.map(|cell| cell.key.as_str());
    let pane_columns: Vec<(usize, &C)> = options
        .columns
        .iter()
        .enumerate()
        .filter(|(idx, col)| (options.is_frozen)(col, *idx) == frozen_pane)
        .collect();
    let colspan = pane_columns.len();
    let on_row_double_click = options.on_row_double_click;

    rsx! {
        div { class: "{pane_class}",
            table { class: "{table_class}",
                thead {
                    tr {
                        for (_, column) in pane_columns.iter() {
                            if let Some(custom_head) = options.render_head {
                                { custom_head(column, frozen_pane, active_key) }
                            } else {
                                { default_head_cell(*column, frozen_pane, options.css_frozen_widths, active_key) }
                            }
                        }
                    }
                }
                tbody {
                    if window_start > 0 {
                        tr {
                            td {
                                class: "dc-spacer",
                                colspan: "{colspan}",
                                style: "height:{window_start as f64 * ROW_HEIGHT}px",
                            }
                        }
                    }
                    for (row_index, row) in options
                        .rows
                        .iter()
                        .enumerate()
                        .skip(window_start)
                        .take(window_end.saturating_sub(window_start))
                    {
                        {
                            let row_id = row_key(row);
                            let row_active = ctx
                                .active_cell
                                .is_some_and(|cell| cell.row == row_id);
                            let row_for_dbl = on_row_double_click.map(|_| row.clone());
                            rsx! {
                                tr {
                                    key: "{row_id}",
                                    class: if row_active { "dc-active-row" } else { "" },
                                    ondoubleclick: move |_| {
                                        if let (Some(handler), Some(row)) =
                                            (on_row_double_click, row_for_dbl.clone())
                                        {
                                            handler.call(row);
                                        }
                                    },
                                    for (column_index, column) in pane_columns.iter() {
                                        { render_cell(row, *column, row_index, *column_index, frozen_pane, ctx) }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Render a full virtualized split-pane spreadsheet (`.dc-scroll` +
/// `.dc-grid-inner` + `.dc-left` + `.dc-right`).
pub(crate) fn render_split_sheet<R: SheetRow + Clone + 'static, C: GridColumn>(
    options: SplitSheetOptions<'_, R, C>,
) -> Element {
    let active_cell = (options.state.active)();
    let anchor_cell = (options.state.anchor)();
    let selectable = &options.columns[..options.selectable_len.min(options.columns.len())];
    let selection = match (&anchor_cell, &active_cell) {
        (Some(anchor), Some(focus)) => selection_bounds(anchor, focus, options.rows, selectable),
        _ => None,
    };
    let trailing =
        ((options.rows.len().saturating_sub(options.window.1)) as f64 * ROW_HEIGHT) as i64;
    let on_keydown = options.on_keydown;
    let mut scroll_top = options.state.scroll_top;
    let mut viewport_h = options.state.viewport_h;

    let ctx = CellRenderCtx {
        active_cell: active_cell.as_ref(),
        selection,
        state: options.state,
        css_frozen_widths: options.css_frozen_widths,
        is_editable: options.is_editable,
        readonly_tooltip_suffix: options.readonly_tooltip_suffix,
        mark_readonly_td: options.mark_readonly_td,
        mark_ro_cell: options.mark_ro_cell,
        cell_tone: options.cell_tone,
        render_custom_cell: options.render_custom_cell,
        on_blur_commit: options.on_blur_commit,
        sync_draft_on_select: false,
        shift_select: true,
    };

    rsx! {
        div {
            class: "dc-scroll",
            tabindex: "0",
            onkeydown: move |event| on_keydown.call(event),
            onmounted: move |event| {
                let mounted = event.data();
                spawn(async move {
                    if let Ok(rect) = mounted.get_client_rect().await {
                        viewport_h.set(rect.height());
                    }
                });
            },
            onscroll: move |event| {
                let data = event.data();
                scroll_top.set(data.scroll_top());
                let height = f64::from(data.client_height());
                if (viewport_h() - height).abs() > 0.5 {
                    viewport_h.set(height);
                }
            },
            div { class: "dc-grid-inner", style: "padding-bottom:{trailing}px",
                { render_pane("dc-left", "tbl data-control-table dc-left-table", true, &options, &ctx) }
                { render_pane("dc-right", "tbl data-control-table dc-right-table", false, &options, &ctx) }
            }
        }
    }
}

/// Render a single-pane spreadsheet (no frozen split, optional trailing action
/// column), used by the WPS register sheet.
#[allow(dead_code)]
pub(crate) fn render_flat_sheet<R: SheetRow + Clone + 'static, C: GridColumn>(
    options: FlatSheetOptions<'_, R, C>,
) -> Element {
    let active_cell = (options.state.active)();
    let active_key = active_cell.as_ref().map(|cell| cell.key.as_str());
    let on_keydown = options.on_keydown;

    let ctx = CellRenderCtx {
        active_cell: active_cell.as_ref(),
        selection: None,
        state: options.state,
        css_frozen_widths: false,
        is_editable: options.is_editable,
        readonly_tooltip_suffix: None,
        mark_readonly_td: false,
        mark_ro_cell: true,
        cell_tone: None,
        render_custom_cell: options.render_custom_cell,
        on_blur_commit: options.on_blur_commit,
        sync_draft_on_select: true,
        shift_select: false,
    };

    rsx! {
        div {
            class: "dc-scroll",
            tabindex: "0",
            onkeydown: move |event| on_keydown.call(event),
            table { class: "{options.table_class}",
                thead {
                    tr {
                        for column in options.columns.iter() {
                            {
                                let key = column.key();
                                let style = column.width_style(false, false);
                                let header = column.header();
                                rsx! {
                                    th {
                                        key: "{key}",
                                        scope: "col",
                                        class: if active_key == Some(key) { "dc-active-col" } else { "" },
                                        style: "{style}",
                                        "{header}"
                                    }
                                }
                            }
                        }
                        if let Some(label) = options.trailing_head {
                            th { class: "action-head", "{label}" }
                        }
                    }
                }
                tbody {
                    for (row_index, row) in options.rows.iter().enumerate() {
                        {
                            let row_id = row_key(row);
                            let row_active = active_cell
                                .as_ref()
                                .is_some_and(|cell| cell.row == row_id);
                            rsx! {
                                tr {
                                    key: "{row_id}",
                                    class: if row_active { "dc-active-row" } else { "" },
                                    for (column_index, column) in options.columns.iter().enumerate() {
                                        { render_cell(row, column, row_index, column_index, false, &ctx) }
                                    }
                                    if let Some(render_trailing) = options.render_trailing_cell {
                                        { render_trailing(row) }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Column visibility chooser shared by every configurable spreadsheet screen.
pub(crate) fn render_column_picker<C: GridColumn>(
    all_columns: &[C],
    is_frozen: impl Fn(&C, usize) -> bool,
    mut hidden: Signal<BTreeSet<String>>,
    mut active: Signal<Option<ActiveCell>>,
) -> Element {
    rsx! {
        div { class: "dc-picker-panel",
            div { class: "dc-picker-head",
                strong { "Columns" }
                button {
                    class: "btn ghost sm",
                    onclick: move |_| hidden.set(BTreeSet::new()),
                    "Show all"
                }
            }
            div { class: "dc-picker-grid",
                for (index, column) in all_columns.iter().enumerate() {
                    {
                        let key = column.key().to_string();
                        let header = column.header().to_string();
                        let fixed = is_frozen(column, index);
                        let checked = fixed || !hidden().contains(&key);
                        let key_for_change = key.clone();
                        rsx! {
                            label { key: "{key}", class: "dc-pick",
                                input {
                                    r#type: "checkbox",
                                    checked,
                                    disabled: fixed,
                                    onchange: move |_| {
                                        if fixed {
                                            return;
                                        }
                                        let mut set = hidden.write();
                                        if !set.remove(&key_for_change) {
                                            set.insert(key_for_change.clone());
                                            if active()
                                                .as_ref()
                                                .is_some_and(|cell| cell.key == key_for_change)
                                            {
                                                active.set(None);
                                            }
                                        }
                                    }
                                }
                                span { "{header}" }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Compact pagination bar rendered below a spreadsheet only when multiple pages
/// exist.
#[component]
pub(crate) fn SheetPager(
    current_page: i32,
    page_count: i32,
    total: i32,
    noun: String,
    on_prev: EventHandler<()>,
    on_next: EventHandler<()>,
) -> Element {
    if page_count <= 1 {
        return rsx! {};
    }
    rsx! {
        div { class: "dc-pager",
            button {
                class: "btn sm",
                disabled: current_page <= 1,
                onclick: move |_| on_prev.call(()),
                "Previous"
            }
            span { class: "muted num", "Page {current_page} of {page_count} · {total} {noun}" }
            button {
                class: "btn sm",
                disabled: current_page >= page_count,
                onclick: move |_| on_next.call(()),
                "Next"
            }
        }
    }
}
