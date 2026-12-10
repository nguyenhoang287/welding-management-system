use std::collections::BTreeSet;

use dioxus::prelude::*;
use wms_core::manager::config::ManagerConfig;
use wms_ui::{NavSpec, PillTone, ServerBanner, ShellGroup};

use crate::core;
use crate::service::ManagerService;

// ---------------------------------------------------------------------------
// Navigation.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Route {
    Dashboard,
    Settings,
    Backups,
    Audit,
    Admins,
    Members,
    Roles,
    Sessions,
    Accounts,
    MyAccount,
}

impl Route {
    const ALL: [Route; 10] = [
        Route::Dashboard,
        Route::Settings,
        Route::Backups,
        Route::Audit,
        Route::Admins,
        Route::Members,
        Route::Roles,
        Route::Sessions,
        Route::Accounts,
        Route::MyAccount,
    ];

    pub(super) fn id(self) -> &'static str {
        match self {
            Route::Dashboard => "dashboard",
            Route::Settings => "settings",
            Route::Backups => "backups",
            Route::Audit => "audit",
            Route::Admins => "admins",
            Route::Members => "members",
            Route::Roles => "roles",
            Route::Sessions => "sessions",
            Route::Accounts => "accounts",
            Route::MyAccount => "my-account",
        }
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Route::Dashboard => "Dashboard",
            Route::Settings => "Settings",
            Route::Backups => "Backups",
            Route::Audit => "Audit log",
            Route::Admins => "Admin accounts",
            Route::Members => "Members",
            Route::Roles => "Roles",
            Route::Sessions => "Sessions",
            // "App accounts" on purpose: this page manages the application's
            // own accounts (app_user), NOT the manager admins above it.
            Route::Accounts => "App accounts",
            Route::MyAccount => "My account",
        }
    }

    pub(super) fn icon(self) -> &'static str {
        match self {
            Route::Dashboard => "layout-dashboard",
            Route::Settings => "sliders",
            Route::Backups => "archive",
            Route::Audit => "file-text",
            Route::Admins => "shield-check",
            Route::Members => "users",
            Route::Roles => "shield",
            Route::Sessions => "key-round",
            Route::Accounts => "user-plus",
            Route::MyAccount => "info",
        }
    }

    pub(super) fn from_id(id: &str) -> Option<Route> {
        Route::ALL.into_iter().find(|route| route.id() == id)
    }
}

/// The sidebar contents. Every page stays reachable from the nav even when the
/// signed-in account lacks its permission — the page then renders the shared
/// refusal panel, which is the honest branch, rather than a nav that hides
/// what exists (the .NET panel behaves the same way).
pub(super) fn nav_groups() -> Vec<ShellGroup> {
    vec![
        ShellGroup {
            label: String::new(),
            items: vec![NavSpec::new(
                Route::Dashboard.id(),
                Route::Dashboard.label(),
                Route::Dashboard.icon(),
            )],
        },
        ShellGroup {
            label: "Configuration".to_string(),
            items: vec![NavSpec::new(
                Route::Settings.id(),
                Route::Settings.label(),
                Route::Settings.icon(),
            )],
        },
        ShellGroup {
            label: "Operations".to_string(),
            items: vec![NavSpec::new(
                Route::Backups.id(),
                Route::Backups.label(),
                Route::Backups.icon(),
            )],
        },
        ShellGroup {
            label: "Governance".to_string(),
            items: Route::ALL
                .into_iter()
                .filter(|route| {
                    matches!(
                        route,
                        Route::Audit
                            | Route::Admins
                            | Route::Members
                            | Route::Roles
                            | Route::Sessions
                            | Route::Accounts
                            | Route::MyAccount
                    )
                })
                .map(|route| NavSpec::new(route.id(), route.label(), route.icon()))
                .collect(),
        },
    ]
}

/// The destructive server actions confirmed at App level.
#[derive(Clone, PartialEq)]
pub(super) enum AppConfirm {
    StopServer,
    RestartServer,
}

/// Everything the signed-in shell needs, computed BEFORE rsx: rsx bodies
/// cannot hold `let` statements, so the shell's inputs are assembled here.
pub(super) struct ShellView {
    pub(super) manager: ManagerService,
    pub(super) granted: BTreeSet<String>,
    pub(super) banner: Option<Element>,
}

/// The page-wide banner for the dashboard facts. Absence IS the good news: a
/// green "all fine" banner is noise the operator stops reading. `route` comes
/// in as a plain signal because a free function receives no automatic
/// closure→EventHandler conversion — that happens at component props.
pub(super) fn status_banner(
    status: &core::StatusOutput,
    config: &ManagerConfig,
    health: Option<(bool, Option<u128>)>,
    mut route: Signal<Route>,
) -> Option<Element> {
    if !status.config_valid {
        Some(rsx! {
            ServerBanner {
                tone: PillTone::Bad,
                text: "The configuration is invalid — start/stop and backups are refused until it is fixed.",
                action_label: Some("Open Settings".into()),
                on_action: move |_| route.set(Route::Settings),
            }
        })
    } else if !status.executable_found {
        Some(rsx! {
            ServerBanner {
                tone: PillTone::Warn,
                text: format!(
                    "The server executable was not found: {}",
                    config.server.executable.display()
                ),
                action_label: Some("Open Settings".into()),
                on_action: move |_| route.set(Route::Settings),
            }
        })
    } else if !status.postgres.running {
        Some(rsx! {
            ServerBanner {
                tone: PillTone::Warn,
                text: format!(
                    "PostgreSQL service \"{}\" is not running — the server cannot reach its database.",
                    status.postgres.name
                ),
            }
        })
    } else if status.process_alive && matches!(health, Some((false, _))) {
        Some(rsx! {
            ServerBanner {
                tone: PillTone::Info,
                text: "The API is not answering health checks yet — the server may still be starting.",
            }
        })
    } else {
        None
    }
}
