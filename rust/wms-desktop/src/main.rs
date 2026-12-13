//! WMS desktop — the Rust client.
//!
//! <para>Three rules shape this file, and they are the same three the .NET client
//! follows:</para>
//!
//! 1. **Every write goes through the outbox.** A row typed during a network drop
//!    must reach the server later, exactly once. QC and stage writes therefore
//!    enqueue, drain, then reload — never call `create_*` straight from a button.
//! 2. **Every read that the screens show comes with a fallback to the local
//!    cache**, but ONLY on a transport failure. A 403, a 404 or a 500 is the
//!    server answering; serving yesterday's rows over an answer would hide the
//!    fact that access was withdrawn.
//! 3. **The shell does not render until there is a project.** Which project is
//!    open belongs to the session, not to the window: signing out forgets it, and
//!    the next sign-in goes through the gate again.

// Workshop machines get one window and no console. A `console`-subsystem build
// opens a black terminal beside the app (the flashing windows the user
// complained about), so release builds use the `windows` subsystem and all
// diagnostics go to `%LOCALAPPDATA%\WMS\logs\desktop.log` — see `logging.rs`.
// Debug builds, and the test harness built from this target, keep the console:
// a developer running from a terminal needs to read the panic live, and a test
// binary with no console would swallow its own results.
#![cfg_attr(all(not(debug_assertions), not(test)), windows_subsystem = "windows")]

use std::sync::Arc;

use dioxus::prelude::*;
use wms_storage::SqliteStore;
use wms_sync::SyncStore;

mod app;
mod clipboard;
mod dashboard;
mod data_control;
mod files;
mod fit_up_report;
mod grid;
mod logging;
mod ndt;
mod ndt_report;
mod pending;
#[allow(dead_code)]
mod pending_writes;
mod production;
mod production_sheet;
mod qa_profile;
mod qc;
mod qc_grid;
mod qc_pending;
mod registers;
mod session;
#[cfg(test)]
mod style_contract;
mod today;
mod ui;
mod visual_report;
mod weld_map_filter;
mod weld_summary;
mod window;
mod wps;

use app::App;
pub(crate) use app::{ScreenProps, screen};
use ui::Route;

/// The stylesheets are compiled INTO the binary, not read from disk at run time:
/// the app is shipped as one executable on machines where nobody will remember to
/// keep two files beside it.
///
/// <para>The TOKENS come from the shared `wms-ui` crate — the single source the
/// manager also builds on, so the two clients cannot drift apart on colour,
/// spacing or shell widths (the desktop's own copy was deleted; its values were
/// verified identical before the move, and `style_contract` pins them).</para>
///
/// <para>The component sheet stays local for now, deliberately: it carries the
/// desktop's 36px control metrics and the widgets only this client has (the
/// date grid, the weld-map filters, the project gate, the segmented control).
/// `wms_ui::all_css()` is therefore NOT the desktop's stylesheet — loading the
/// shared sheet here would either lose those widgets or fight it rule by rule
/// in the cascade. The shared pieces (tokens, icon set, plain feedback
/// components) migrate first; the sheet can follow the same incremental way
/// later.</para>
const APP_CSS: &str = include_str!("../assets/app.css");

fn api_base_url() -> String {
    std::env::var("WMS_API_URL")
        .ok()
        .filter(|url| !url.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_API.to_string())
}

const DEFAULT_API: &str = "http://127.0.0.1:5233";

/// Reads the local queue so the sidebar's badge is honest on the very first frame,
/// before anything has been sent. Both counters live together because a blocked
/// write is a different problem from a waiting one and the sidebar paints them
/// differently.
pub async fn refresh_counts(
    local: Arc<SqliteStore>,
    mut pending: Signal<usize>,
    mut blocked: Signal<usize>,
) {
    match local.pending().await {
        Ok(entries) => {
            let counts = pending_writes::QueueCounts::from_entries(&entries);
            pending.set(counts.pending);
            blocked.set(counts.blocked);
        }
        Err(_) => {
            // A store that cannot be read shows an empty queue rather than a stale
            // one: claiming "nothing is waiting" is recoverable, showing entries
            // that are no longer there is not.
            pending.set(0);
            blocked.set(0);
        }
    }
}

/// The stage label a person reads. The domain's names are PascalCase identifiers
/// ("FitUp"), which is not what anybody writes on a weld map.
pub fn stage_label(stage: wms_contract::JointStage) -> &'static str {
    match stage {
        wms_contract::JointStage::Cutting => "Cutting",
        wms_contract::JointStage::Dimension => "Dim before welding",
        wms_contract::JointStage::FitUp => "Fit up",
        wms_contract::JointStage::Welding => "Welding",
        wms_contract::JointStage::Visual => "Visual",
        wms_contract::JointStage::NDT => "NDT",
        wms_contract::JointStage::DimensionAfterWelding => "Dim after welding",
    }
}

fn main() {
    let qa = match qa_profile::QaProfile::from_env() {
        Ok(qa) => qa,
        Err(message) => {
            use std::io::Write as _;
            let _ = writeln!(std::io::stderr(), "{message}");
            std::process::exit(2);
        }
    };
    // First, before anything can fail: a release build has no console, so a
    // panic during startup would otherwise be a window that never appears with
    // no record anywhere. The hook is installed even when the log file cannot be
    // opened, and `tracing` events follow the same sink afterwards.
    let log_path = logging::install(
        qa.as_ref()
            .map_or_else(logging::log_file_path, qa_profile::QaProfile::log_path),
    );
    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        log = log_path.as_deref().map(|path| path.display().to_string()),
        "WMS desktop starting"
    );
    if let Some(path) = &log_path {
        // `writeln!` and not `println!`: a windows-subsystem process has no
        // console, and `println!` PANICS when stdout is invalid — a startup crash
        // caused by the very line meant to report where the log is. Writing to
        // the handle and ignoring the error is the whole point.
        use std::io::Write as _;
        let _ = writeln!(std::io::stdout(), "WMS desktop log: {}", path.display());
    }

    dioxus::LaunchBuilder::desktop()
        .with_cfg(desktop_config("WMS".to_string(), true, qa.as_ref()))
        .with_context(qa_profile::LaunchMode(qa))
        .launch(App);
}

/// The stylesheet every window loads: tokens first, then this client's sheet.
///
/// <para>Head components created through JavaScript can race the first paint in
/// WebView2. Loading the same embedded CSS before the app mounts cannot race,
/// and there is no stylesheet file to forget beside the executable.</para>
fn head_css() -> String {
    format!("<style>{}\n{APP_CSS}</style>", wms_ui::TOKENS_CSS)
}

/// The devtools port for the CDP-based UI checks, when the operator asks for it.
fn devtools_args() -> String {
    std::env::var("WMS_DEVTOOLS_PORT")
        .ok()
        .map(|port| format!("--remote-debugging-port={port}"))
        .unwrap_or_default()
}

/// The window configuration the main window launches with.
fn desktop_config(
    title: String,
    maximized: bool,
    qa: Option<&qa_profile::QaProfile>,
) -> dioxus::desktop::Config {
    let config = dioxus::desktop::Config::new()
        .with_custom_head(head_css())
        // No native menu bar: the Window/Edit/Help strip is Dioxus's default,
        // and nothing in it is this app's (the grid has its own keyboard
        // handling for copy/paste).
        .with_menu(None)
        .with_windows_browser_args(browser_args(qa))
        .with_window(
            dioxus::desktop::WindowBuilder::new()
                .with_title(qa_title(title, qa))
                // Open maximized, not borderless: the workshop still needs the
                // native close/minimize/restore buttons.
                .with_maximized(maximized)
                .with_min_inner_size(dioxus::desktop::LogicalSize::new(360.0, 480.0)),
        );
    profile_webview(config, qa)
}

fn qa_title(title: String, qa: Option<&qa_profile::QaProfile>) -> String {
    match qa {
        Some(profile) => profile.window_title(title),
        None => title,
    }
}

fn browser_args(qa: Option<&qa_profile::QaProfile>) -> String {
    if qa.is_none() {
        return devtools_args();
    }
    // QA may expose the same opt-in diagnostic capability, but do not allow
    // arbitrary WebView2 flags to replace its data directory.
    std::env::var("WMS_DEVTOOLS_PORT")
        .ok()
        .and_then(|value| value.parse::<u16>().ok())
        .filter(|port| *port > 1024)
        .map(|port| format!("--remote-debugging-port={port}"))
        .unwrap_or_default()
}

fn profile_webview(
    config: dioxus::desktop::Config,
    qa: Option<&qa_profile::QaProfile>,
) -> dioxus::desktop::Config {
    match qa {
        Some(profile) => config.with_data_directory(profile.webview_directory()),
        None => config,
    }
}

/// A popped-out screen: its own window, titled with what it shows and sized so
/// two of them fit side by side on a 1920-wide desk.
pub(crate) fn secondary_config(
    route: Route,
    qa: Option<&qa_profile::QaProfile>,
) -> dioxus::desktop::Config {
    let config = dioxus::desktop::Config::new()
        .with_custom_head(head_css())
        .with_menu(None)
        .with_windows_browser_args(browser_args(qa))
        .with_window(
            dioxus::desktop::WindowBuilder::new()
                .with_title(qa_title(window::window_title(route), qa))
                .with_inner_size(dioxus::desktop::LogicalSize::new(960.0, 900.0))
                .with_min_inner_size(dioxus::desktop::LogicalSize::new(360.0, 480.0)),
        );
    profile_webview(config, qa)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_desktop_defaults_to_the_rust_server() {
        assert_eq!(DEFAULT_API, "http://127.0.0.1:5233");
    }
}
