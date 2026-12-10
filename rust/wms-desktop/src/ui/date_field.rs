//! Custom desktop `DateField` with three-level keyboard-accessible calendar.

use dioxus::prelude::*;
use wms_ui::Icon;

use super::date_math::{
    CalStep, CalView, add_months, day_cell_id, is_space_key, month_cell_id, month_grid,
    month_start, next_datefield_id, restore_focus, step_cursor, with_year, year_cell_id,
    year_page_start,
};

/// A date field the app draws itself.
///
/// <para>`<input type="date">` opens the browser's own calendar, whose grey
/// chrome and mm/dd/yyyy order belong to the operating system, not to this app —
/// and its displayed order follows the MACHINE's locale, so a shop floor in one
/// region and an office in another read the same value differently. The picker
/// here always writes `yyyy-mm-dd`, which is the one shape the API accepts.</para>
///
/// <para>Typing is kept as well as picking: a QC engineer entering a repair date
/// two weeks back types three characters faster than clicking back through
/// months, and typing is how the rest of the form works.</para>
///
/// <para>The calendar has three levels. The title is a button: Days shows
/// "March 2026", pressing it shows the twelve months of 2026, pressing again
/// shows twelve years, and choosing a year or a month walks back down. That is
/// how a person reaches 2019 in two clicks instead of forty. Keyboard follows
/// the same ladder — arrows move by a day, a month or a year depending on the
/// level on screen, Home/End jump to the edge, Enter/Space choose, Esc closes
/// without the dialog behind it closing too.</para>
#[component]
pub fn DateField(
    value: String,
    #[props(!default)] on_change: EventHandler<String>,
    #[props(default = false)] disabled: bool,
    /// See [`Select::opens_up`].
    #[props(default = false)]
    opens_up: bool,
) -> Element {
    use chrono::Datelike;

    // Stable per instance across re-renders (`use_hook`) and different between
    // instances (atomic counter): two date fields on one screen must not mint
    // the same element ids, or aria-activedescendant points at a stranger's cell.
    let prefix = use_hook(next_datefield_id);
    let input_id = format!("{prefix}-inp");
    let popover_id = format!("{prefix}-pop");
    let root_selector = format!("[data-datefield=\"{prefix}\"]");

    let mut open = use_signal(|| false);
    // The text in the box is OWNED here: `value` seeds it once, typing and
    // picking update it. Re-deriving it from `value` every render would wipe the
    // box the moment one digit of a half-typed date is deleted. Every caller in
    // this app drives the value through this field, so there is no outside
    // writer to reconcile with; `pick_day` writes the text itself so the box is
    // right even before the parent re-renders.
    let mut draft = use_signal(|| value.clone());

    let chosen = chrono::NaiveDate::parse_from_str(&value, "%Y-%m-%d").ok();
    // The calendar opens on the LOCAL day: a picker that opens on yesterday in
    // UTC+7 makes "today" a cell the person has to hunt for every morning.
    let today = crate::today::local_today();
    // ONE date carries the whole calendar: the month the day grid shows, the
    // cell the keyboard has armed, and the year the month grid shows. Two
    // signals would be two things to keep in step for no gain.
    let mut cursor = use_signal(move || chosen.unwrap_or(today));
    let mut view = use_signal(|| CalView::Days);

    // Mounted handles, so the popover can hand focus back instead of dropping
    // it on the body of the page when it disappears.
    let mut trigger = use_signal(|| None::<std::rc::Rc<MountedData>>);
    let mut panel = use_signal(|| None::<std::rc::Rc<MountedData>>);
    let mut grid_mount = use_signal(|| None::<std::rc::Rc<MountedData>>);

    let mut pick_day = move |date: chrono::NaiveDate| {
        // The box is written here as well as reported upward, so the field shows
        // the chosen day even if the parent decides not to re-render.
        let text = date.format("%Y-%m-%d").to_string();
        draft.set(text.clone());
        on_change.call(text);
        open.set(false);
        restore_focus(trigger);
    };
    let mut pick_month = move |month: chrono::NaiveDate| {
        cursor.set(month_start(month));
        view.set(CalView::Days);
        restore_focus(grid_mount);
    };
    let mut pick_year = move |year: i32| {
        let current = cursor();
        cursor.set(with_year(current, year));
        view.set(CalView::Months);
        restore_focus(grid_mount);
    };
    // The arrows follow the grid on screen: a month, a year, or a whole page of
    // twelve years. One gesture, three meanings, always "the same size step".
    let mut step_view = move |delta: i32| {
        let current = cursor();
        let next = match view() {
            CalView::Days => add_months(current, delta),
            CalView::Months => with_year(current, current.year() + delta),
            CalView::Years => with_year(current, current.year() + delta * 12),
        };
        cursor.set(next);
        restore_focus(grid_mount);
    };
    // Days -> Months -> Years, one level coarser per press. The year page is as
    // far as this goes: a fourth level would only be a text field.
    let mut drill_down = move || {
        match view() {
            CalView::Days => view.set(CalView::Months),
            CalView::Months => view.set(CalView::Years),
            CalView::Years => return,
        }
        restore_focus(grid_mount);
    };
    let toggle = move |_| {
        if open() {
            open.set(false);
        } else {
            // Re-seed on every open: text typed since the last look is what the
            // person means by "the date on this field".
            cursor.set(
                chrono::NaiveDate::parse_from_str(&draft(), "%Y-%m-%d")
                    .unwrap_or_else(|_| crate::today::local_today()),
            );
            view.set(CalView::Days);
            open.set(true);
        }
    };
    // Focus left the field, but did it leave the popover too? `focusout` carries
    // no relatedTarget in this renderer, so the question is put to the document
    // one turn later, once the browser has settled where focus actually went. A
    // script that cannot answer leaves the popover OPEN: closing on a guess is
    // the worse bug. A removed root means the whole screen (a dialog) is going
    // away, so there is nothing left to close.
    let focus_out = move |_| {
        let script = format!(
            "await new Promise((resolve) => setTimeout(resolve, 0));\n\
             const root = document.querySelector({root_selector:?});\n\
             return root !== null && !root.contains(document.activeElement);"
        );
        spawn(async move {
            let left = document::eval(&script)
                .await
                .ok()
                .and_then(|value| value.as_bool())
                .unwrap_or(false);
            if left {
                open.set(false);
            }
        });
    };
    let handle_key = move |event: KeyboardEvent| {
        let key = event.key();
        if key == Key::Escape {
            // Closing the calendar must not travel on to a dialog that would
            // close itself on the same key.
            event.prevent_default();
            event.stop_propagation();
            open.set(false);
            restore_focus(trigger);
            return;
        }
        // Tab is the browser's: it is how a person leaves the popover.
        if key == Key::Tab {
            return;
        }
        if key == Key::Enter || is_space_key(&key) {
            // Enter belongs to this handler only when the keyboard is ON the
            // grid. On the header buttons the browser's own activation is the
            // right answer, and those buttons stop the event before it lands
            // here (see `header_key`).
            event.prevent_default();
            match view() {
                CalView::Days => pick_day(cursor()),
                CalView::Months => pick_month(month_start(cursor())),
                CalView::Years => pick_year(cursor().year()),
            }
            return;
        }
        let step = match key {
            Key::ArrowLeft => CalStep::Left,
            Key::ArrowRight => CalStep::Right,
            Key::ArrowUp => CalStep::Up,
            Key::ArrowDown => CalStep::Down,
            Key::Home => CalStep::Home,
            Key::End => CalStep::End,
            _ => return,
        };
        event.prevent_default();
        event.stop_propagation();
        if let Some(next) = step_cursor(cursor(), view(), step) {
            cursor.set(next);
        }
        // An arrow pressed on a header button is a request to drive the grid, so
        // the keyboard moves there instead of staying on the arrow it started
        // from.
        restore_focus(grid_mount);
    };
    // Header buttons keep Enter and Space for themselves: the browser turns them
    // into a click on the focused button, and letting the grid handler swallow
    // them would make the title refuse to drill down from the keyboard.
    let header_key = move |event: KeyboardEvent| {
        let key = event.key();
        if key == Key::Enter || is_space_key(&key) {
            event.stop_propagation();
        }
    };
    // Escape typed in the text box closes the popover when it is open, and is
    // left alone otherwise so it still reaches the dialog behind the field.
    let input_key = move |event: KeyboardEvent| {
        if event.key() == Key::Escape && open() {
            event.prevent_default();
            event.stop_propagation();
            open.set(false);
        }
    };

    let is_open = open();
    let view_now = view();
    let active = cursor();
    let draft_text = draft();

    let active_id = match view_now {
        CalView::Days => day_cell_id(&prefix, active),
        CalView::Months => month_cell_id(&prefix, active.year(), active.month()),
        CalView::Years => year_cell_id(&prefix, active.year()),
    };
    let year_page = year_page_start(active.year());
    let (title, title_hint) = match view_now {
        CalView::Days => (active.format("%B %Y").to_string(), "show months"),
        CalView::Months => (active.format("%Y").to_string(), "show years"),
        CalView::Years => (
            format!("{year_page} – {}", year_page + 11),
            "years on this page",
        ),
    };
    let (prev_label, next_label) = match view_now {
        CalView::Days => ("Previous month", "Next month"),
        CalView::Months => ("Previous year", "Next year"),
        CalView::Years => ("Previous 12 years", "Next 12 years"),
    };
    let grid_label = match view_now {
        CalView::Days => "Days of the month",
        CalView::Months => "Months of the year",
        CalView::Years => "Years on this page",
    };
    let (columns, view_class) = match view_now {
        CalView::Days => (7usize, "days"),
        CalView::Months => (4, "months"),
        CalView::Years => (4, "years"),
    };
    let grid_class = format!("cal-grid cols-{columns}");

    // Six rows always: the day grid must not change height between months.
    let (_, days) = month_grid(active);
    let weekday_labels = ["Mo", "Tu", "We", "Th", "Fr", "Sa", "Su"];

    let cells: Vec<Element> = match view_now {
        CalView::Days => days
            .iter()
            .cloned()
            .map(|(date, in_month)| {
                let is_chosen = chosen == Some(date);
                let is_today = date == today;
                let mut classes = String::from("cal-cell cal-day");
                if !in_month {
                    classes.push_str(" out");
                }
                let cell_id = day_cell_id(&prefix, date);
                let label = date.format("%Y-%m-%d").to_string();
                // The CELL is the gridcell and owns the aria facts; the button
                // inside it stays a real button, because `button` does not permit
                // role=gridcell. The grid in turn owns focus and points at the
                // armed cell with aria-activedescendant.
                rsx! {
                    div {
                        class: "{classes}",
                        id: "{cell_id}",
                        key: "{cell_id}",
                        role: "gridcell",
                        "aria-label": "{label}",
                        "aria-selected": if is_chosen { "true" } else { "false" },
                        "aria-current": if is_today { "date" } else { "false" },
                        "data-active": if date == active { "true" } else { "false" },
                        button {
                            class: "cal-btn",
                            r#type: "button",
                            tabindex: "-1",
                            // The grid holds focus; clicking a cell must not steal
                            // it from the element that reads the arrow keys.
                            onmousedown: move |event| event.prevent_default(),
                            onclick: move |_| pick_day(date),
                            "{date.format(\"%-d\")}"
                        }
                    }
                }
            })
            .collect(),
        CalView::Months => (1..=12u32)
            .map(|month| {
                let date =
                    chrono::NaiveDate::from_ymd_opt(active.year(), month, 1).unwrap_or(active);
                let is_chosen = chosen
                    .map(|picked| picked.year() == date.year() && picked.month() == month)
                    .unwrap_or(false);
                let cell_id = month_cell_id(&prefix, date.year(), month);
                let label = date.format("%B %Y").to_string();
                rsx! {
                    div {
                        class: "cal-cell cal-month",
                        id: "{cell_id}",
                        key: "{cell_id}",
                        role: "gridcell",
                        "aria-label": "{label}",
                        "aria-selected": if is_chosen { "true" } else { "false" },
                        "data-active": if month == active.month() { "true" } else { "false" },
                        button {
                            class: "cal-btn",
                            r#type: "button",
                            tabindex: "-1",
                            onmousedown: move |event| event.prevent_default(),
                            onclick: move |_| pick_month(date),
                            "{date.format(\"%b\")}"
                        }
                    }
                }
            })
            .collect(),
        CalView::Years => (0..12i32)
            .map(|offset| {
                let year = year_page + offset;
                let is_chosen = chosen.map(|picked| picked.year() == year).unwrap_or(false);
                let cell_id = year_cell_id(&prefix, year);
                rsx! {
                    div {
                        class: "cal-cell cal-year",
                        id: "{cell_id}",
                        key: "{cell_id}",
                        role: "gridcell",
                        "aria-label": "{year}",
                        "aria-selected": if is_chosen { "true" } else { "false" },
                        "data-active": if year == active.year() { "true" } else { "false" },
                        button {
                            class: "cal-btn",
                            r#type: "button",
                            tabindex: "-1",
                            onmousedown: move |event| event.prevent_default(),
                            onclick: move |_| pick_year(year),
                            "{year}"
                        }
                    }
                }
            })
            .collect(),
    };
    // Rows are real rows: aria requires gridcell to be owned by a row, and the
    // three levels happen to chunk cleanly (7, 4 and 4 columns). The chunks are
    // built from an owned vector so each row can be handed to rsx! by value.
    let cells = cells;
    let mut rows: Vec<(usize, Vec<Element>)> = Vec::new();
    let mut index = 0usize;
    while index < cells.len() {
        let end = (index + columns).min(cells.len());
        rows.push((index / columns, cells[index..end].to_vec()));
        index = end;
    }

    let mut wrapper = String::from("sel");
    if opens_up {
        wrapper.push_str(" opens-up");
    }

    // Opening, and every level change, puts focus on the GRID: the arrow keys are
    // read there, and a person who opened the calendar with the keyboard should
    // be able to move without reaching for the mouse. The panel is the fallback
    // for the first paint, when the grid has not mounted yet.
    use_effect(move || {
        if open() {
            let _ = view();
            if let Some(grid) = grid_mount.cloned() {
                spawn(async move {
                    let _ = grid.set_focus(true).await;
                });
            } else {
                restore_focus(grid_mount);
            }
        }
    });

    rsx! {
        div { class: "{wrapper}", "data-datefield": "{prefix}", onfocusout: focus_out,
            div { class: "date-field",
                input {
                    id: "{input_id}",
                    class: "inp",
                    r#type: "text",
                    value: "{draft_text}",
                    placeholder: "yyyy-mm-dd",
                    "aria-label": "Date, format yyyy-mm-dd",
                    disabled,
                    oninput: move |event| {
                        draft.set(event.value());
                        on_change.call(event.value());
                    },
                    onkeydown: input_key,
                }
                button {
                    class: "date-open",
                    r#type: "button",
                    disabled,
                    "aria-label": "Choose a date",
                    "aria-expanded": if is_open { "true" } else { "false" },
                    "aria-haspopup": "dialog",
                    "aria-controls": "{popover_id}",
                    onmounted: move |event| trigger.set(Some(event.data())),
                    onclick: toggle,
                    Icon { name: "calendar".to_string() }
                }
            }
            if is_open {
                div {
                    id: "{popover_id}",
                    class: "sel-pop date-pop view-{view_class}",
                    "data-open": "true",
                    role: "dialog",
                    "aria-modal": "false",
                    "aria-label": "Choose a date",
                    // Fallback focus target for the first paint, before the grid
                    // has mounted. -1 keeps it out of the Tab order: Tab belongs
                    // to the header buttons and then out of the popover.
                    tabindex: "-1",
                    onmounted: move |event| panel.set(Some(event.data())),
                    onkeydown: handle_key,

                    div { class: "cal-head",
                        button {
                            class: "cal-nav",
                            r#type: "button",
                            "aria-label": "{prev_label}",
                            onkeydown: header_key,
                            onclick: move |_| step_view(-1),
                            Icon { name: "chevron-left".to_string() }
                        }
                        // Not a caption: this is the way up the ladder.
                        button {
                            class: "cal-title",
                            r#type: "button",
                            "aria-label": "{title}, {title_hint}",
                            onkeydown: header_key,
                            onclick: move |_| drill_down(),
                            "{title}"
                        }
                        button {
                            class: "cal-nav",
                            r#type: "button",
                            "aria-label": "{next_label}",
                            onkeydown: header_key,
                            onclick: move |_| step_view(1),
                            Icon { name: "chevron-right".to_string() }
                        }
                    }
                    div { class: "cal-body",
                        if view_now == CalView::Days {
                            div { class: "cal-week", "aria-hidden": "true",
                                for label in weekday_labels {
                                    span { key: "{label}", "{label}" }
                                }
                            }
                        }
                        // The GRID is the focusable thing, and it is the element
                        // aria-activedescendant describes: one focus ring for the
                        // whole matrix, with the armed cell named once, instead of
                        // forty-two tab stops that nobody wants to walk through.
                        div {
                            class: "{grid_class}",
                            role: "grid",
                            "aria-label": "{grid_label}",
                            tabindex: "-1",
                            "aria-activedescendant": "{active_id}",
                            onmounted: move |event| grid_mount.set(Some(event.data())),
                            for (row_index, row) in rows.into_iter() {
                                div { class: "cal-row", role: "row", key: "{row_index}",
                                    for cell in row {
                                        {cell}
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
