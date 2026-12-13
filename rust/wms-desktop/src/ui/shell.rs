//! Application shell, sidebar navigation, route catalogue, and status banners.

use dioxus::prelude::*;
use wms_ui::Icon;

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
    on_review_sync: EventHandler<()>,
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
                    on_review: on_review_sync,
                }
                main { class: "{page_class}", {children} }
            }
        }
    }
}

/// One sidebar row. The screen being viewed is NEUTRAL, never the accent.
///
/// <para>Popping a screen out into its own window is an action of that SCREEN,
/// so it lives in its page head (one place), never as a second icon on every
/// navigation row.</para>
#[component]
fn NavItem(
    route: Route,
    current: Route,
    #[props(default = true)] show_icon: bool,
    #[props(default = false)] soon: bool,
    on_navigate: EventHandler<Route>,
) -> Element {
    let is_current = route == current;
    let class = if show_icon {
        "nav-item"
    } else {
        "nav-item sub-item"
    };

    rsx! {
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
    }
}

/// The honest empty screen for a destination kept in the navigation before the
/// screen behind it exists. It says so; it never borrows another screen's data.
#[allow(dead_code)]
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
    on_review: EventHandler<()>,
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
            button {
                id: "review-sync-changes",
                class: "btn sm",
                r#type: "button",
                onclick: move |_| on_review.call(()),
                "Review changes"
            }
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
