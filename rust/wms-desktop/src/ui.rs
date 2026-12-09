//! The pieces every screen is assembled from.
//!
//! <para>This is the shell of the design chosen from the wireframes on
//! 2026-11-25 (option A): one sidebar on the left carrying the whole navigation,
//! a page on the right that scrolls inside it. The sidebar stays put, because the
//! ten places this app goes do not fit a bar any more and a column keeps them
//! grouped the way the site talks about them.</para>
//!
//! <para>Everything here is PRESENTATION. Which screen is open is a signal the
//! caller owns; no component in this file makes a request.</para>
//!
//! <para>What the shared `wms-ui` crate already carries is RE-EXPORTED, not
//! re-implemented: the icon set, the plain feedback components and the page
//! head render byte-identical markup to the versions that used to live here,
//! so every `ui::Icon` / `ui::EmptyState` / ... call site keeps working while
//! the manager and this client draw from one source. What stays local is what
//! only this client has (the shell with the project box and queue badge, the
//! sync banner, the select, the date grid, the file zone) and the two
//! components whose API is genuinely different (`Pill` takes the tone as the
//! string the screens already compute; `SkeletonRows` shapes itself after
//! this app's rows, not the shared inline-styled one).</para>

use dioxus::prelude::*;

// Shared design-system pieces. The glyph catalogue lives in `wms_ui::icon`
// now; `style_contract` proves every name this client asks for is on the
// catalogue.
pub use wms_ui::{EmptyState, Forbidden, Icon, PageHead, Toast, ToastItem};

/// Delay applying a search term until typing goes quiet, and only apply it
/// when it is still the newest value. The field keeps showing the raw text;
/// the loader reads the applied signal, so one pause issues one request.
pub fn debounce_search(value: String, input: Signal<String>, mut applied: Signal<String>) {
    spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        if input() == value {
            applied.set(value);
        }
    });
}

/// Every destination the client can reach. The order here is the order the
/// sidebar draws them, grouped below.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    Dashboard,
    Drawings,
    Wps,
    WeldMap,
    Production,
    DataControl,
    FitUpReport,
    VisualReport,
    NdtRequests,
    WeldSummary,
    // Still reachable from the production board, but no longer a nav item.
    Quality,
    // Registers the customer asked to keep on the sidebar.
    Materials,
    Welders,
}

impl Route {
    /// The destinations drawn directly on the sidebar. QC Data Control is not
    /// in this list: it is a group, drawn as a button with children rather than
    /// as another flat row.
    pub const TOP_NAV: [Route; 7] = [
        Route::Dashboard,
        Route::Drawings,
        Route::Wps,
        Route::WeldMap,
        Route::Production,
        Route::Materials,
        Route::Welders,
    ];

    /// Children of QC Data Control. They are a child menu of one link, not a
    /// second flat group, so they are indented and carry no icon of their own.
    pub const QC_NAV: [Route; 5] = [
        Route::DataControl,
        Route::FitUpReport,
        Route::VisualReport,
        Route::NdtRequests,
        Route::WeldSummary,
    ];

    /// A destination kept in the navigation but with no screen behind it yet.
    /// The label says so instead of opening an empty or borrowed screen.
    pub fn is_soon(self) -> bool {
        false
    }

    /// Whether the screen is a full-height work surface (a data grid) rather
    /// than a document page. The frame pads and scrolls the two differently,
    /// in the main window and in a popped-out one.
    pub fn is_grid_page(self) -> bool {
        matches!(
            self,
            Route::DataControl
                | Route::FitUpReport
                | Route::VisualReport
                | Route::NdtRequests
                | Route::WeldSummary
                | Route::Production
        )
    }

    pub fn label(self) -> &'static str {
        match self {
            Route::Dashboard => "Dashboard",
            Route::Drawings => "Drawings",
            Route::Wps => "WPS",
            Route::WeldMap => "Weld Map",
            Route::Production => "Production Management",
            Route::DataControl => "Data Control",
            Route::FitUpReport => "Fit-up Report",
            Route::VisualReport => "Visual Report",
            Route::NdtRequests => "NDT Report",
            Route::WeldSummary => "Weld Summary",
            Route::Quality => "QC",
            Route::Materials => "Materials",
            Route::Welders => "Welders",
        }
    }

    /// The Lucide glyph name. Inlined as path data in [`Icon`], never fetched:
    /// these machines run offline.
    pub fn icon(self) -> &'static str {
        match self {
            Route::Dashboard => "layout-dashboard",
            Route::Drawings => "pencil-ruler",
            Route::Wps => "file-text",
            Route::WeldMap => "map",
            Route::Production => "factory",
            Route::DataControl => "table",
            Route::FitUpReport => "file-text",
            Route::VisualReport => "file-text",
            Route::WeldSummary => "file-text",
            Route::NdtRequests => "circle-check",
            Route::Quality => "circle-check",
            Route::Materials => "package",
            Route::Welders => "users",
        }
    }
}

/// The application frame: sidebar, mobile bar, page.
///
/// <para>`route` is the screen currently open and `on_navigate` is the only way
/// out of it. The frame does not know how a screen loads its data, and no screen
/// knows the frame exists.</para>
#[component]
pub fn Shell(
    route: Route,
    #[props(default = 0)] pending_count: usize,
    #[props(default = 0)] blocked_count: usize,
    #[props(default = false)] offline: bool,
    user_name: String,
    user_role: String,
    project_code: String,
    project_name: String,
    on_navigate: EventHandler<Route>,
    on_sign_out: EventHandler<()>,
    /// Pop a screen out into a window of its own, by destination. Optional: a
    /// caller that cannot open windows (a test, a secondary window) leaves it
    /// empty and the per-tab pop-out buttons are not drawn.
    #[props(default)]
    on_open_window: Option<EventHandler<Route>>,
    children: Element,
) -> Element {
    let mut drawer_open = use_signal(|| false);
    // QC Data Control is open on load: a group that hides the page you are on
    // leaves nobody able to tell where they are.
    let mut qc_open = use_signal(|| true);

    let close_drawer = move |_| drawer_open.set(false);
    let open_drawer = move |_| drawer_open.set(true);
    // A grid route is a full-height work surface: its page does not need the
    // generous bottom padding a document screen wants.
    let grid_page = route.is_grid_page();
    let page_class = if grid_page { "page page-grid" } else { "page" };

    rsx! {
        div { class: "shell", "data-drawer": if drawer_open() { "true" } else { "false" },
            if drawer_open() {
                div { class: "scrim drawer", onclick: close_drawer }
            }

            aside { class: "sb",
                div { class: "sb-head",
                    span { class: "logo", "W" }
                    span { class: "brand", "WMS" }
                }

                // Which project is open. It belongs to the session: changing it
                // means signing out, so there is no switcher here.
                div { class: "sb-proj",
                    div { class: "sb-proj-code", "{project_code}" }
                    div { class: "sb-proj-name", "{project_name}" }
                }

                nav { class: "sb-nav", "aria-label": "Main",
                    div { class: "sb-group first",
                        for item in Route::TOP_NAV.iter() {
                            NavItem {
                                key: "{item.label()}",
                                route: *item,
                                current: route,
                                soon: item.is_soon(),
                                on_navigate: move |next| on_navigate.call(next),
                                on_open_window,
                            }
                        }
                    }
                    div { class: "sb-group",
                        button {
                            class: "grp-btn",
                            "aria-expanded": if qc_open() { "true" } else { "false" },
                            "aria-controls": "qc-nav",
                            onclick: move |_| qc_open.set(!qc_open()),
                            Icon { name: "table".to_string() }
                            span { class: "label", "QC Data Control" }
                            span { class: "chev", Icon { name: "chevron-down".to_string() } }
                        }
                        div {
                            id: "qc-nav",
                            class: "grp-panel",
                            "data-open": if qc_open() { "true" } else { "false" },
                            div { class: "submenu",
                                for item in Route::QC_NAV.iter() {
                                    NavItem {
                                        key: "{item.label()}",
                                        route: *item,
                                        current: route,
                                        show_icon: false,
                                        soon: item.is_soon(),
                                        on_navigate: move |next| on_navigate.call(next),
                                        on_open_window,
                                    }
                                }
                            }
                        }
                    }
                }

                div { class: "sb-acc",
                    span { class: "av", "{user_name.chars().next().unwrap_or('?')}" }
                    div { class: "sb-acc-text",
                        div { class: "sb-acc-name", "{user_name}" }
                        div { class: "sb-acc-role", "{user_role}" }
                    }
                }
                div { class: "sb-signout",
                    button {
                        class: "btn danger block",
                        onclick: move |_| on_sign_out.call(()),
                        Icon { name: "log-out".to_string() }
                        "Sign out"
                    }
                }
            }

            div { class: "page-shell",
                div { class: "mobile-bar",
                    button {
                        class: "icon-btn",
                        "aria-label": "Open navigation",
                        onclick: open_drawer,
                        Icon { name: "menu".to_string() }
                    }
                    span { class: "muted", "{project_code}" }
                }
                SyncBanner {
                    offline,
                    pending: pending_count,
                    blocked: blocked_count,
                }
                main { class: "{page_class}", {children} }
            }
        }
    }
}

/// One sidebar row. The screen being viewed is NEUTRAL, never the accent.
///
/// <para>The row is a wrapper, not a button holding a button: navigating is one
/// button, popping this destination out into its own window is a sibling icon
/// button at the row's end, drawn only when the frame can open windows.</para>
#[component]
fn NavItem(
    route: Route,
    current: Route,
    #[props(default = true)] show_icon: bool,
    #[props(default = false)] soon: bool,
    on_navigate: EventHandler<Route>,
    #[props(default)] on_open_window: Option<EventHandler<Route>>,
) -> Element {
    let is_current = route == current;
    let class = if show_icon {
        "nav-item"
    } else {
        "nav-item sub-item"
    };
    let pop_label = format!("Open {} in a new window", route.label());

    rsx! {
        div { class: "nav-row",
            button {
                class: "{class}",
                "aria-current": if is_current { "page" } else { "false" },
                onclick: move |_| on_navigate.call(route),
                if show_icon {
                    Icon { name: route.icon().to_string() }
                }
                span { class: "label", "{route.label()}" }
                if soon {
                    span { class: "soon", "Sắp có" }
                }
            }
            if let Some(open_window) = on_open_window {
                button {
                    class: "nav-pop",
                    "aria-label": "{pop_label}",
                    title: "{pop_label}",
                    onclick: move |event: MouseEvent| {
                        event.stop_propagation();
                        open_window.call(route);
                    },
                    Icon { name: "external-link".to_string() }
                }
            }
        }
    }
}

/// The honest empty screen for a destination kept in the navigation before the
/// screen behind it exists. It says so; it never borrows another screen's data.
#[component]
pub fn ComingSoon(title: String) -> Element {
    rsx! {
        div { class: "coming-soon",
            span { class: "coming-mark", Icon { name: "info".to_string() } }
            h2 { class: "coming-title", "Chức năng cập nhật sau" }
            p { class: "page-sub", "{title} chưa có màn hình. Chức năng sẽ được bổ sung sau." }
        }
    }
}

/// The connection banner. It appears only when something differs from "live and
/// caught up", and it says which of the two situations it is, because offline
/// with a queue means "keep working" and offline with none means "nothing is at
/// risk".
#[component]
pub fn SyncBanner(
    #[props(default = false)] offline: bool,
    #[props(default = 0)] pending: usize,
    #[props(default = 0)] blocked: usize,
) -> Element {
    if !offline && pending == 0 && blocked == 0 {
        return rsx! {};
    }

    let mut parts: Vec<String> = Vec::new();
    if offline {
        parts.push("No server connection: what you see may be out of date.".into());
    }
    if pending > 0 {
        parts.push(format!(
            "{pending} change{} waiting to be sent.",
            if pending == 1 { "" } else { "s" }
        ));
    }
    if blocked > 0 {
        // One change "needs"; several "need". The old line said "1 change need".
        parts.push(if blocked == 1 {
            "1 change needs your attention.".to_string()
        } else {
            format!("{blocked} changes need your attention.")
        });
    }
    let text = parts.join(" ");
    let tone = if blocked > 0 {
        "banner blocked"
    } else {
        "banner"
    };

    rsx! {
        div { class: "{tone}", role: "status",
            span { class: "dot", "aria-hidden": "true" }
            span { "{text}" }
            span { class: "spacer" }
        }
    }
}

/// A loading frame shaped like the rows that are coming: the frame's job is to
/// hold the layout, not to perform, so there is no shimmer.
#[component]
pub fn SkeletonRows(#[props(default = 3)] rows: usize) -> Element {
    rsx! {
        div { class: "card-body tight", "aria-hidden": "true",
            for index in 0..rows {
                div { class: "row", key: "{index}",
                    div { class: "row-main",
                        span { class: "sk", style: "width: 120px" }
                        span { class: "sk", style: "width: 180px; margin-top: 8px" }
                    }
                    span { class: "sk", style: "width: 64px" }
                }
            }
        }
    }
}

/// A status pill. The colour never travels alone: the words are inside it, so it
/// still reads in black and white and through a screen reader.
#[component]
pub fn Pill(tone: String, label: String) -> Element {
    rsx! { span { class: "pill {tone}", "{label}" } }
}

/// A count beside its noun: "1 row", "5 rows". The screens used to print
/// "5 row(s)", which reads like a form field nobody filled in.
pub fn counted(n: usize, noun: &str) -> String {
    if n == 1 {
        format!("1 {noun}")
    } else {
        format!("{n} {noun}s")
    }
}

/// Pages a paged result needs. A size of 0 is the "everything" request the
/// server reads as no limit, and it is always exactly one page; an unknown
/// total is one page too, never zero.
pub fn page_count_for(total: i32, size: i32) -> i32 {
    if size <= 0 {
        1
    } else {
        ((total + size - 1) / size).max(1)
    }
}

#[cfg(test)]
mod counting_tests {
    use super::{counted, page_count_for};

    #[test]
    fn counts_read_as_words_and_everything_is_one_page() {
        assert_eq!(counted(0, "row"), "0 rows");
        assert_eq!(counted(1, "joint"), "1 joint");
        assert_eq!(counted(20, "joint"), "20 joints");
        assert_eq!(page_count_for(0, 100), 1);
        assert_eq!(page_count_for(32, 100), 1);
        assert_eq!(page_count_for(101, 100), 2);
        assert_eq!(page_count_for(200, 100), 2);
        assert_eq!(page_count_for(1500, 0), 1);
    }
}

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

/// Which grid the popover is showing. The title button walks Days -> Months ->
/// Years; choosing a month or a year walks back down.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CalView {
    Days,
    Months,
    Years,
}

/// One keyboard move, in view-neutral terms. Resolved per view by
/// [`step_cursor`], so the three grids share one keymap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CalStep {
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
}

/// Where the keyboard cursor lands after `step`, or `None` at the edge of the
/// representable calendar. Pure: the UI only has to paint the answer.
fn step_cursor(date: chrono::NaiveDate, view: CalView, step: CalStep) -> Option<chrono::NaiveDate> {
    use chrono::{Datelike, NaiveDate};

    match view {
        CalView::Days => match step {
            CalStep::Left => Some(add_days(date, -1)),
            CalStep::Right => Some(add_days(date, 1)),
            // A week is the unit a shop floor thinks in; Home/End are the ends
            // of that same week, not of the month.
            CalStep::Up => Some(add_days(date, -7)),
            CalStep::Down => Some(add_days(date, 7)),
            CalStep::Home => Some(add_days(
                date,
                -(date.weekday().num_days_from_monday() as i64),
            )),
            CalStep::End => Some(add_days(
                date,
                6 - date.weekday().num_days_from_monday() as i64,
            )),
        },
        CalView::Months => {
            let january = NaiveDate::from_ymd_opt(date.year(), 1, 1)?;
            let december = NaiveDate::from_ymd_opt(date.year(), 12, 1)?;
            match step {
                CalStep::Left => Some(add_months(date, -1)),
                CalStep::Right => Some(add_months(date, 1)),
                // Three months is the width of the 4-column grid: up and down
                // move a visual row, not a calendar quarter.
                CalStep::Up => Some(add_months(date, -3)),
                CalStep::Down => Some(add_months(date, 3)),
                CalStep::Home => Some(january),
                CalStep::End => Some(december),
            }
        }
        CalView::Years => {
            let page = year_page_start(date.year());
            let first = with_year(date, page);
            let last = with_year(date, page + 11);
            match step {
                CalStep::Left => Some(with_year(date, date.year() - 1)),
                CalStep::Right => Some(with_year(date, date.year() + 1)),
                CalStep::Up => Some(with_year(date, date.year() - 3)),
                CalStep::Down => Some(with_year(date, date.year() + 3)),
                CalStep::Home => Some(first),
                CalStep::End => Some(last),
            }
        }
    }
}

/// The first day of `date`'s month, which is what a month choice stands for.
fn month_start(date: chrono::NaiveDate) -> chrono::NaiveDate {
    use chrono::Datelike;

    chrono::NaiveDate::from_ymd_opt(date.year(), date.month(), 1).unwrap_or(date)
}

/// The same day in another year, clamped to the last valid day (29 February in
/// a common year becomes the 28th) instead of failing and keeping the old year.
fn with_year(date: chrono::NaiveDate, year: i32) -> chrono::NaiveDate {
    use chrono::Datelike;

    let mut day = date.day();
    loop {
        if let Some(moved) = chrono::NaiveDate::from_ymd_opt(year, date.month(), day) {
            return moved;
        }
        if day <= 1 {
            return date;
        }
        day -= 1;
    }
}

/// Add (or subtract) whole months, keeping the day-of-month where the target
/// month has it.
fn add_months(date: chrono::NaiveDate, delta: i32) -> chrono::NaiveDate {
    use chrono::Months;

    if delta >= 0 {
        date.checked_add_months(Months::new(delta as u32))
            .unwrap_or(date)
    } else {
        date.checked_sub_months(Months::new(delta.unsigned_abs()))
            .unwrap_or(date)
    }
}

fn add_days(date: chrono::NaiveDate, delta: i64) -> chrono::NaiveDate {
    use chrono::Days;

    if delta >= 0 {
        date.checked_add_days(Days::new(delta as u64))
            .unwrap_or(date)
    } else {
        date.checked_sub_days(Days::new(delta.unsigned_abs()))
            .unwrap_or(date)
    }
}

/// The first year of the twelve-year page that contains `year`. Euclidean
/// division keeps the page aligned for years before 1 as well, instead of
/// jumping a page at zero.
fn year_page_start(year: i32) -> i32 {
    year.div_euclid(12) * 12
}

/// Space arrives as a printable character, not a named key, so it needs its own
/// predicate: `<button>` activates on it and the calendar must too.
fn is_space_key(key: &Key) -> bool {
    matches!(key, Key::Character(text) if text == " ")
}

fn next_datefield_id() -> String {
    static SEQ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    format!(
        "df{}",
        SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    )
}

fn day_cell_id(prefix: &str, date: chrono::NaiveDate) -> String {
    format!("{prefix}-d{}", date.format("%Y%m%d"))
}

fn month_cell_id(prefix: &str, year: i32, month: u32) -> String {
    format!("{prefix}-m{year}{month:02}")
}

fn year_cell_id(prefix: &str, year: i32) -> String {
    format!("{prefix}-y{year}")
}

/// Put focus back on an element we kept a handle for. Fire-and-forget: a
/// renderer that cannot focus is not worth an error path on the screen.
fn restore_focus(target: Signal<Option<std::rc::Rc<MountedData>>>) {
    let Some(element) = target.read().clone() else {
        return;
    };
    spawn(async move {
        let _ = element.set_focus(true).await;
    });
}

/// The six full weeks that contain `month`, plus the month's own first day.
/// Cells outside the month are drawn muted but still clickable, so a person can
/// reach the 1st of next month without pressing an arrow.
fn month_grid(month: chrono::NaiveDate) -> (chrono::NaiveDate, Vec<(chrono::NaiveDate, bool)>) {
    use chrono::{Datelike, Duration, NaiveDate};

    let first = NaiveDate::from_ymd_opt(month.year(), month.month(), 1).unwrap_or(month);
    // Monday-first, matching the rest of Europe-facing industry calendars; the
    // offset turns chrono's Monday=0..Sunday=6 into a count of leading days.
    let lead = first.weekday().num_days_from_monday() as i64;
    let start = first - Duration::days(lead);

    let mut cells = Vec::with_capacity(42);
    for offset in 0..42 {
        let date = start + Duration::days(offset);
        cells.push((date, date.month() == first.month()));
    }
    (first, cells)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;

    fn date(year: i32, month: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(year, month, day).expect("test date must exist")
    }

    /// A month choice against a 31st must not silently move the field to the
    /// next month, so the day is clamped rather than carried over.
    #[test]
    fn add_months_keeps_the_day_and_clamps_when_the_month_is_shorter() {
        assert_eq!(add_months(date(2026, 1, 31), 1), date(2026, 2, 28));
        assert_eq!(add_months(date(2024, 1, 31), 1), date(2024, 2, 29));
        assert_eq!(add_months(date(2026, 3, 15), -1), date(2026, 2, 15));
    }

    #[test]
    fn add_months_crosses_the_year_in_both_directions() {
        assert_eq!(add_months(date(2026, 12, 10), 1), date(2027, 1, 10));
        assert_eq!(add_months(date(2026, 1, 10), -1), date(2025, 12, 10));
        assert_eq!(add_months(date(2026, 6, 1), -18), date(2024, 12, 1));
    }

    #[test]
    fn with_year_clamps_the_leap_day() {
        assert_eq!(with_year(date(2024, 2, 29), 2025), date(2025, 2, 28));
        assert_eq!(with_year(date(2024, 2, 29), 2028), date(2028, 2, 29));
        assert_eq!(with_year(date(2026, 7, 4), 2019), date(2019, 7, 4));
    }

    #[test]
    fn month_start_is_the_first_of_its_own_month() {
        assert_eq!(month_start(date(2026, 11, 26)), date(2026, 11, 1));
        assert_eq!(month_start(date(2026, 11, 1)), date(2026, 11, 1));
    }

    /// The year page must be twelve wide and aligned, including before year 1
    /// where truncating division would put the page boundary in the wrong place.
    /// Pages start at multiples of 12, so 2026 lives on 2016..2027.
    #[test]
    fn year_pages_are_aligned_twelve_year_blocks() {
        assert_eq!(year_page_start(2026), 2016);
        assert_eq!(year_page_start(2016), 2016);
        assert_eq!(year_page_start(2027), 2016);
        assert_eq!(year_page_start(2028), 2028);
        assert_eq!(year_page_start(-1), -12);
        assert_eq!(year_page_start(0), 0);
        assert_eq!(year_page_start(-12), -12);
    }

    /// Arrows on the day grid move by one and by one week; Home/End are the ends
    /// of the Monday-first week, which is what the header row draws.
    #[test]
    fn day_steps_follow_a_monday_first_week() {
        let wednesday = date(2026, 11, 25);
        assert_eq!(
            step_cursor(wednesday, CalView::Days, CalStep::Left),
            Some(date(2026, 11, 24))
        );
        assert_eq!(
            step_cursor(wednesday, CalView::Days, CalStep::Down),
            Some(date(2026, 12, 2))
        );
        assert_eq!(
            step_cursor(wednesday, CalView::Days, CalStep::Home),
            Some(date(2026, 11, 23))
        );
        assert_eq!(
            step_cursor(wednesday, CalView::Days, CalStep::End),
            Some(date(2026, 11, 29))
        );
        // Sunday is the last day of its week, so End must not jump a week.
        let sunday = date(2026, 11, 29);
        assert_eq!(
            step_cursor(sunday, CalView::Days, CalStep::End),
            Some(date(2026, 11, 29))
        );
    }

    #[test]
    fn month_steps_move_a_year_and_wrap_inside_it() {
        let march = date(2026, 3, 1);
        assert_eq!(
            step_cursor(march, CalView::Months, CalStep::Left),
            Some(date(2026, 2, 1))
        );
        assert_eq!(
            step_cursor(date(2026, 1, 1), CalView::Months, CalStep::Left),
            Some(date(2025, 12, 1))
        );
        assert_eq!(
            step_cursor(march, CalView::Months, CalStep::Down),
            Some(date(2026, 6, 1))
        );
        assert_eq!(
            step_cursor(march, CalView::Months, CalStep::Home),
            Some(date(2026, 1, 1))
        );
        assert_eq!(
            step_cursor(march, CalView::Months, CalStep::End),
            Some(date(2026, 12, 1))
        );
    }

    /// Home/End are the ends of the PAGE on screen (2016..2027 for 2026), not of
    /// the whole calendar, or the grid and the keyboard would disagree.
    #[test]
    fn year_steps_stay_inside_the_twelve_year_page() {
        let year = date(2026, 11, 26);
        assert_eq!(
            step_cursor(year, CalView::Years, CalStep::Right),
            Some(date(2027, 11, 26))
        );
        assert_eq!(
            step_cursor(year, CalView::Years, CalStep::Home),
            Some(date(2016, 11, 26))
        );
        assert_eq!(
            step_cursor(year, CalView::Years, CalStep::End),
            Some(date(2027, 11, 26))
        );
        assert_eq!(
            step_cursor(year, CalView::Years, CalStep::Up),
            Some(date(2023, 11, 26))
        );
        assert_eq!(
            step_cursor(year, CalView::Years, CalStep::Down),
            Some(date(2029, 11, 26))
        );
    }

    /// Ids are the contract between aria-activedescendant and the cells, so two
    /// instances must never mint the same one.
    #[test]
    fn every_instance_gets_a_distinct_id_prefix() {
        let first = next_datefield_id();
        let second = next_datefield_id();
        assert_ne!(first, second);
        assert_ne!(
            day_cell_id(&first, date(2026, 11, 26)),
            day_cell_id(&second, date(2026, 11, 26))
        );
        assert_eq!(
            day_cell_id(&first, date(2026, 1, 5)),
            format!("{first}-d20260105")
        );
        assert_eq!(month_cell_id(&first, 2026, 3), format!("{first}-m202603"));
        assert_eq!(year_cell_id(&first, 2026), format!("{first}-y2026"));
    }

    #[test]
    fn space_is_a_character_key_but_the_named_keys_are_not() {
        assert!(is_space_key(&Key::Character(" ".into())));
        assert!(!is_space_key(&Key::Character("a".into())));
        assert!(!is_space_key(&Key::Enter));
        assert!(!is_space_key(&Key::Escape));
    }
}
