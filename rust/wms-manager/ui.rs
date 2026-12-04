//! WMS Server Manager — the native Dioxus UI.
//!
//! <para>House rules that shape this file:</para>
//!
//! 1. **Every blocking call hops to the blocking pool.** `AdminDb` IO, process
//!    control and pg_dump/pg_restore are synchronous; they run inside
//!    `tokio::task::spawn_blocking` so the window never freezes. Signals are
//!    only written AFTER the await, from the task that owns them — never from
//!    inside the blocking closure.
//! 2. **The UI owns no business rule.** What may start, stop, back up or
//!    restore is decided by `ManagerService`/`AdminDb`; who may do it is
//!    decided by `wms_core::manager::access`. Pages only pre-check the
//!    permission set so a missing permission renders the shared refusal panel
//!    instead of an error toast.
//! 3. **Destructive actions confirm in two steps** — a dialog naming the
//!    consequence, then the same button the person meant to press. Stop,
//!    restart, production backup, clone restore, deactivating an admin and
//!    changing SuperAdmin all go through `ConfirmDialog`.
//! 4. **Everything visual comes from `wms_ui`**, the shared design system, so
//!    this window and the desktop client read as one product.
//!
//! <para>There is no web server here: the window drives the existing service
//! types directly, and the only HTTP client call is the health probe the
//! service already provides.</para>

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use chrono::Utc;
use dioxus::prelude::*;
use wms_core::manager::access;
use wms_core::manager::config::{
    BackupConfig, ManagerConfig, PostgresConfig, SecurityConfig, ServerConfig, default_data_dir,
    describe_extra_args, parse_extra_args, validate_config,
};
// The project-permission catalogue is CODE in wms-core, exactly like the .NET
// panel reads WMS.Domain.Security.ProjectPermissions: the roles screen renders
// checkboxes from ALL_KEYS and never invents a key of its own.
use wms_core::security::AppRole;
use wms_core::security::project_permissions::{ALL_KEYS, group_of, is_known, is_reserved};
use wms_ui::{
    Card, Cell, Checkbox, ConfirmDialog, Dialog, EmptyState, Field, Forbidden, MeterBar, NavSpec,
    PageHead, PillTone, Row, ServerBanner, Shell, ShellGroup, Skeleton, Spinner, StatCard, Table,
    TextInput, ToastItem, ToastStack, TrendChart, all_css,
};

mod pages;
use pages::{
    AccountsPage, AdminsPage, AuditPage, BackupsPage, DashboardPage, MembersPage, MyAccountPage,
    RolesPage, SessionsPage, SettingsPage,
};

use crate::core::{
    self, AdminDb, AdminGrants, AdminRoleRecord, AuthenticatedSession, BackupOptions, SignInRequest,
};
use crate::platform::{self, MachineHealth};
use crate::service::ManagerService;

/// How many audit rows the log page asks for. The CLI default, kept identical
/// so the two surfaces never disagree about "latest".
const AUDIT_LIMIT: u32 = 100;

/// How long a toast lives before it dismisses itself. Long enough to read a
/// file path into, short enough that three quick actions do not bury it.
const TOAST_LIFETIME: Duration = Duration::from_secs(8);

// ---------------------------------------------------------------------------
// Work plumbing: one shape for every action the buttons perform.
// ---------------------------------------------------------------------------

/// One action's blocking half. It receives the service by value and returns it
/// (possibly mutated — `save_config` changes the internal config) together
/// with what the UI should do about the result.
type Work = Box<dyn FnOnce(ManagerService) -> (ManagerService, WorkOutcome) + Send>;

struct WorkOutcome {
    message: String,
    is_error: bool,
    /// Re-read process/service status after the action (start/stop/config do).
    refresh_status: bool,
    /// Re-read the backup history (a backup was created).
    reload_backups: bool,
    /// Re-read the admin list (an admin was created or changed).
    reload_admins: bool,
    /// Re-read the project list (a membership change moves member_count).
    reload_projects: bool,
    /// Re-read the members of the selected project.
    reload_members: bool,
    /// Re-read the project-role catalogue (a role was created/changed/deleted).
    reload_roles: bool,
    /// Re-read the app accounts (an account was created or changed).
    reload_users: bool,
    /// Re-read the live application sessions (one was revoked or a reset
    /// signed devices out).
    reload_sessions: bool,
    /// Re-read the app-audit panel after a governance write. When the audit
    /// page is not open, the loaded flag drops so the next visit re-fetches.
    reload_ws_audit: bool,
}

impl WorkOutcome {
    fn new(message: impl Into<String>, is_error: bool) -> Self {
        Self {
            message: message.into(),
            is_error,
            refresh_status: true,
            reload_backups: false,
            reload_admins: false,
            reload_projects: false,
            reload_members: false,
            reload_roles: false,
            reload_users: false,
            reload_sessions: false,
            reload_ws_audit: false,
        }
    }

    fn ok(message: impl Into<String>) -> Self {
        Self::new(message, false)
    }

    fn error(message: impl Into<String>) -> Self {
        Self::new(message, true)
    }

    fn from_result(result: Result<String, String>) -> Self {
        match result {
            Ok(message) => Self::ok(message),
            Err(message) => Self::error(message),
        }
    }

    /// An outcome for a governance write (members/roles/accounts/sessions).
    /// The server process is untouched, so the status/health follow-up would
    /// be pure overhead — only the written collection re-reads.
    fn governance(result: Result<String, String>) -> Self {
        let mut outcome = Self::from_result(result);
        outcome.refresh_status = false;
        outcome
    }
}

// ---------------------------------------------------------------------------
// Blocking helpers. Each hops to the blocking pool and returns a plain result;
// none touch a signal, so they can be awaited from any task.
// ---------------------------------------------------------------------------

async fn block_status(manager: ManagerService) -> Result<core::StatusOutput, String> {
    tokio::task::spawn_blocking(move || manager.status())
        .await
        .map_err(|join| format!("Status task failed: {join}"))
}

/// The health probe is an HTTP client call the service already provides; it
/// is async and must NOT run on the blocking pool.
async fn block_health(config: ManagerConfig) -> (bool, Option<u128>) {
    ManagerService::probe_health(&config).await
}

/// Machine health reads Windows counters on a blocking thread; the first call
/// only primes the CPU sampler, so refresh takes a second reading 300 ms later
/// exactly like the .NET dashboard does.
async fn block_machine() -> MachineHealth {
    tokio::task::spawn_blocking(platform::machine_health)
        .await
        .unwrap_or_else(|_| platform::machine_health())
}

async fn block_perms(manager: ManagerService) -> Result<BTreeSet<String>, String> {
    tokio::task::spawn_blocking(move || {
        manager
            .db()
            .permissions(manager.session())
            .map_err(|error| error.to_string())
    })
    .await
    .map_err(|join| format!("Permission task failed: {join}"))?
}

async fn block_stats(manager: ManagerService) -> Result<core::DashboardStats, String> {
    tokio::task::spawn_blocking(move || {
        manager
            .db()
            .stats(manager.session(), 14, 8)
            .map_err(|error| error.to_string())
    })
    .await
    .map_err(|join| format!("Stats task failed: {join}"))?
}

async fn block_admin_roles(manager: ManagerService) -> Result<Vec<AdminRoleRecord>, String> {
    tokio::task::spawn_blocking(move || {
        manager
            .db()
            .admin_roles(manager.session())
            .map_err(|error| error.to_string())
    })
    .await
    .map_err(|join| format!("Role task failed: {join}"))?
}

async fn block_admin_grants(
    manager: ManagerService,
    target_id: i64,
) -> Result<AdminGrants, String> {
    tokio::task::spawn_blocking(move || {
        manager
            .db()
            .admin_grants(manager.session(), target_id)
            .map_err(|error| error.to_string())
    })
    .await
    .map_err(|join| format!("Grant task failed: {join}"))?
}

async fn block_audit_page(
    manager: ManagerService,
    query: String,
    page: u32,
) -> Result<core::AdminAuditPage, String> {
    tokio::task::spawn_blocking(move || {
        manager
            .db()
            .admin_audit_page(manager.session(), None, Some(&query), page, 50)
            .map_err(|error| error.to_string())
    })
    .await
    .map_err(|join| format!("Audit task failed: {join}"))?
}

async fn block_my_admin(manager: ManagerService) -> Result<Option<core::AdminUser>, String> {
    let id = manager.session().user_id;
    tokio::task::spawn_blocking(move || {
        manager
            .db()
            .find_user(id)
            .map_err(|error| error.to_string())
    })
    .await
    .map_err(|join| format!("Account task failed: {join}"))?
}

async fn block_admins(manager: ManagerService) -> Result<Vec<core::AdminUser>, String> {
    tokio::task::spawn_blocking(move || {
        manager
            .db()
            .list_admins(manager.session())
            .map_err(|error| error.to_string())
    })
    .await
    .map_err(|join| format!("Admin task failed: {join}"))?
}

async fn block_backups(manager: ManagerService) -> Result<Vec<core::BackupRecord>, String> {
    tokio::task::spawn_blocking(move || {
        manager
            .db()
            .backups(manager.session())
            .map_err(|error| error.to_string())
    })
    .await
    .map_err(|join| format!("Backup task failed: {join}"))?
}

// --- workspace (governance) reads -------------------------------------------
// Same lane as the helpers above: one blocking hop per collection, no signal
// touched inside the closure. The pages gate themselves on permissions first,
// so a refusal arriving here is a real backend answer, not a UI bug.

async fn block_projects(manager: ManagerService) -> Result<Vec<core::ProjectLite>, String> {
    tokio::task::spawn_blocking(move || {
        manager
            .db()
            .list_projects(manager.session())
            .map_err(|error| error.to_string())
    })
    .await
    .map_err(|join| format!("Project task failed: {join}"))?
}

async fn block_members(
    manager: ManagerService,
    project_id: i64,
) -> Result<Vec<core::Membership>, String> {
    tokio::task::spawn_blocking(move || {
        manager
            .db()
            .members_of(manager.session(), project_id)
            .map_err(|error| error.to_string())
    })
    .await
    .map_err(|join| format!("Member task failed: {join}"))?
}

async fn block_projects_of_user(
    manager: ManagerService,
    user_id: i64,
) -> Result<Vec<core::UserProject>, String> {
    tokio::task::spawn_blocking(move || {
        manager
            .db()
            .projects_of_user(manager.session(), user_id)
            .map_err(|error| error.to_string())
    })
    .await
    .map_err(|join| format!("User project task failed: {join}"))?
}

async fn block_pick_users(manager: ManagerService) -> Result<Vec<core::AppUserLite>, String> {
    tokio::task::spawn_blocking(move || {
        manager
            .db()
            .assignable_users(manager.session())
            .map_err(|error| error.to_string())
    })
    .await
    .map_err(|join| format!("Account picker task failed: {join}"))?
}

async fn block_pick_roles(manager: ManagerService) -> Result<Vec<core::AppRoleLite>, String> {
    tokio::task::spawn_blocking(move || {
        manager
            .db()
            .assignable_roles(manager.session())
            .map_err(|error| error.to_string())
    })
    .await
    .map_err(|join| format!("Role picker task failed: {join}"))?
}

/// The role catalogue INCLUDING inactive rows: the Active column must show
/// both halves or a deactivated role would vanish from its screen.
async fn block_roles(manager: ManagerService) -> Result<Vec<core::AppRoleRecord>, String> {
    tokio::task::spawn_blocking(move || {
        manager
            .db()
            .list_app_roles(manager.session(), true)
            .map_err(|error| error.to_string())
    })
    .await
    .map_err(|join| format!("Role task failed: {join}"))?
}

async fn block_users(manager: ManagerService) -> Result<Vec<core::AppUser>, String> {
    tokio::task::spawn_blocking(move || {
        manager
            .db()
            .list_app_users(manager.session())
            .map_err(|error| error.to_string())
    })
    .await
    .map_err(|join| format!("Account task failed: {join}"))?
}

async fn block_sessions(
    manager: ManagerService,
    user_id: Option<i64>,
) -> Result<Vec<core::OperatorSession>, String> {
    tokio::task::spawn_blocking(move || {
        manager
            .db()
            .live_app_sessions(manager.session(), user_id)
            .map_err(|error| error.to_string())
    })
    .await
    .map_err(|join| format!("Session task failed: {join}"))?
}

/// One page (1 x 100) of the application's own audit trail. The entity/query
/// filters stay CLI-only here: the panel needs a page, not a search box.
async fn block_ws_audit(
    manager: ManagerService,
    entity: Option<String>,
    query: Option<String>,
    page: u32,
    page_size: u32,
) -> Result<core::WorkspaceAuditPage, String> {
    tokio::task::spawn_blocking(move || {
        manager
            .db()
            .workspace_audit(
                manager.session(),
                entity.as_deref(),
                query.as_deref(),
                page,
                page_size,
            )
            .map_err(|error| error.to_string())
    })
    .await
    .map_err(|join| format!("App audit task failed: {join}"))?
}

/// Open the admin database: the injected one when the launcher provided it,
/// the data directory's file otherwise. `migrate` runs here because a fresh
/// directory has no schema and every later call needs it; migration is
/// idempotent, so an already-migrated database pays nothing but a checksum
/// scan.
async fn open_db(injected: Option<AdminDb>, data_dir: PathBuf) -> Result<AdminDb, String> {
    tokio::task::spawn_blocking(move || -> Result<AdminDb, String> {
        let mut db = match injected {
            Some(db) => db,
            None => {
                AdminDb::open(&admin_db_file(Some(&data_dir))).map_err(|error| error.to_string())?
            }
        };
        db.migrate().map_err(|error| error.to_string())?;
        Ok(db)
    })
    .await
    .map_err(|join| format!("Database task failed: {join}"))?
}

async fn count_admins(injected: Option<AdminDb>, data_dir: PathBuf) -> Result<i64, String> {
    let db = open_db(injected, data_dir).await?;
    tokio::task::spawn_blocking(move || db.admin_count().map_err(|error| error.to_string()))
        .await
        .map_err(|join| format!("Database task failed: {join}"))?
}

async fn resume_with(
    injected: Option<AdminDb>,
    data_dir: PathBuf,
    credential_target: String,
) -> Result<AuthenticatedSession, String> {
    let db = open_db(injected, data_dir.clone()).await?;
    tokio::task::spawn_blocking(move || {
        crate::resume_ui_session(db, &data_dir, &credential_target)
            .map_err(|error| error.to_string())
    })
    .await
    .map_err(|join| format!("Session task failed: {join}"))?
}

async fn authenticate_with(
    injected: Option<AdminDb>,
    data_dir: PathBuf,
    request: SignInRequest,
) -> Result<(AdminDb, AuthenticatedSession), String> {
    let db = open_db(injected, data_dir).await?;
    // The database comes back out so the session it just created keeps the
    // same handle the service will use afterwards. The opaque token is returned
    // once, for the optional Credential Manager write.
    tokio::task::spawn_blocking(move || -> Result<(AdminDb, AuthenticatedSession), String> {
        let mut db = db;
        let authenticated = db
            .authenticate(&request)
            .map_err(|error| error.to_string())?;
        Ok((db, authenticated))
    })
    .await
    .map_err(|join| format!("Sign-in task failed: {join}"))?
}

// ---------------------------------------------------------------------------
// Formatting helpers (pure, so they live outside the components).
// ---------------------------------------------------------------------------

/// The admin database file for a context path. Two launch contracts meet
/// here: the current one passes the DATA DIRECTORY next to an injected
/// `AdminDb`, the older one passed the admin.db FILE itself — told apart by
/// the file name, not by existence (a fresh directory does not contain the
/// file yet, but is still a directory).
fn admin_db_file(context_path: Option<&Path>) -> PathBuf {
    match context_path {
        Some(path)
            if path
                .file_name()
                .is_some_and(|name| name == std::ffi::OsStr::new(core::ADMIN_DB_FILE)) =>
        {
            path.to_path_buf()
        }
        Some(dir) => dir.join(core::ADMIN_DB_FILE),
        None => default_data_dir().join(core::ADMIN_DB_FILE),
    }
}

/// The data directory a context path stands for: its parent when the older
/// contract handed us the admin.db file, the path itself otherwise.
fn context_data_dir(context_path: Option<&Path>) -> PathBuf {
    match context_path {
        Some(path)
            if path
                .file_name()
                .is_some_and(|name| name == std::ffi::OsStr::new(core::ADMIN_DB_FILE)) =>
        {
            path.parent().unwrap_or(path).to_path_buf()
        }
        Some(dir) => dir.to_path_buf(),
        None => default_data_dir(),
    }
}

fn fmt_utc(time: chrono::DateTime<Utc>) -> String {
    time.format("%Y-%m-%d %H:%M UTC").to_string()
}

/// Instants come back as unix seconds; an unrepresentable one degrades to the
/// raw number instead of hiding the row.
fn fmt_unix(seconds: i64) -> String {
    chrono::DateTime::from_timestamp(seconds, 0)
        .map(fmt_utc)
        .unwrap_or_else(|| format!("{seconds} (unix)"))
}

fn fmt_bytes(size: i64) -> String {
    const KB: f64 = 1024.0;
    let value = size as f64;
    if value >= KB * KB * KB {
        format!("{:.1} GB", value / (KB * KB * KB))
    } else if value >= KB * KB {
        format!("{:.1} MB", value / (KB * KB))
    } else if value >= KB {
        format!("{:.1} KB", value / KB)
    } else {
        format!("{size} B")
    }
}

fn next_toast_id() -> u64 {
    static SEQ: AtomicU64 = AtomicU64::new(1);
    SEQ.fetch_add(1, Ordering::Relaxed)
}

// ---------------------------------------------------------------------------
// Navigation.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Route {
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

    fn id(self) -> &'static str {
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

    fn label(self) -> &'static str {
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

    fn icon(self) -> &'static str {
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

    fn from_id(id: &str) -> Option<Route> {
        Route::ALL.into_iter().find(|route| route.id() == id)
    }
}

/// The sidebar contents. Every page stays reachable from the nav even when the
/// signed-in account lacks its permission — the page then renders the shared
/// refusal panel, which is the honest branch, rather than a nav that hides
/// what exists (the .NET panel behaves the same way).
fn nav_groups() -> Vec<ShellGroup> {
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
enum AppConfirm {
    StopServer,
    RestartServer,
}

/// Everything the signed-in shell needs, computed BEFORE rsx: rsx bodies
/// cannot hold `let` statements, so the shell's inputs are assembled here.
struct ShellView {
    manager: ManagerService,
    granted: BTreeSet<String>,
    banner: Option<Element>,
}

/// The page-wide banner for the dashboard facts. Absence IS the good news: a
/// green "all fine" banner is noise the operator stops reading. `route` comes
/// in as a plain signal because a free function receives no automatic
/// closure→EventHandler conversion — that happens at component props.
fn status_banner(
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

// ---------------------------------------------------------------------------
// The app.
// ---------------------------------------------------------------------------

/// The callbacks the route pages need. Grouping them here keeps App's render
/// tree free of forty closure parameters and gives the page renderer one
/// explicit, typed context.
#[derive(Clone, Copy)]
struct PageActions {
    on_refresh: EventHandler<()>,
    on_start: EventHandler<()>,
    on_stop: EventHandler<()>,
    on_restart: EventHandler<()>,
    on_pg_start: EventHandler<()>,
    on_pg_stop: EventHandler<()>,
    on_save_config: EventHandler<ManagerConfig>,
    on_create_backup: EventHandler<(String, bool)>,
    on_restore_clone: EventHandler<(String, String)>,
    on_verify_backup: EventHandler<String>,
    on_reload_backups: EventHandler<()>,
    on_reload_audit: EventHandler<()>,
    on_search_audit: EventHandler<(String, u32)>,
    on_reload_ws_audit: EventHandler<()>,
    on_search_ws: EventHandler<(String, String)>,
    on_reload_admins: EventHandler<()>,
    on_create_admin: EventHandler<(String, String, String, bool)>,
    on_set_admin_active: EventHandler<(i64, String, bool, bool)>,
    on_set_admin_super: EventHandler<(i64, String, bool, bool)>,
    on_edit_admin_display: EventHandler<(i64, String, bool, bool)>,
    on_reset_admin_password: EventHandler<(i64, String)>,
    on_unlock_admin: EventHandler<i64>,
    on_open_grants: EventHandler<i64>,
    on_save_grants: EventHandler<(i64, Vec<i64>, Vec<String>)>,
    on_close_grants: EventHandler<()>,
    on_select_member_project: EventHandler<i64>,
    on_select_user_projects: EventHandler<i64>,
    on_assign_member: EventHandler<(i64, i64, i64)>,
    on_remove_member: EventHandler<(i64, i64)>,
    on_reload_members: EventHandler<()>,
    on_reload_roles: EventHandler<()>,
    on_create_role: EventHandler<(String, String, Vec<String>)>,
    on_update_role: EventHandler<(i64, String, String, bool, Vec<String>)>,
    on_delete_role: EventHandler<i64>,
    on_reload_sessions: EventHandler<()>,
    on_revoke_app_session: EventHandler<(i64, String)>,
    on_clear_session_filter: EventHandler<()>,
    on_reload_users: EventHandler<()>,
    on_create_app_user: EventHandler<(String, String, AppRole, String)>,
    on_update_app_user: EventHandler<(i64, String, AppRole, bool)>,
    on_reset_app_user_password: EventHandler<(i64, String, String)>,
    on_unlock_app_user: EventHandler<i64>,
    on_revoke_app_user_sessions: EventHandler<(i64, String)>,
    on_view_user_sessions: EventHandler<(i64, String)>,
    on_change_own_password: EventHandler<(String, String)>,
}

/// One render of the signed-in manager: the route plus the data and callbacks
/// that page needs. Built once per render, passed to route_pages.
struct PageContext {
    route: Route,
    manager: ManagerService,
    granted: BTreeSet<String>,
    status: Option<core::StatusOutput>,
    health: Option<(bool, Option<u128>)>,
    machine: Option<MachineHealth>,
    stats: Option<core::DashboardStats>,
    busy: Option<&'static str>,
    backups: Vec<core::BackupRecord>,
    backups_loaded: bool,
    audit_entries: Vec<core::AuditEntry>,
    audit_page: Option<core::AdminAuditPage>,
    audit_loaded: bool,
    ws_audit: Option<core::WorkspaceAuditPage>,
    ws_audit_loaded: bool,
    admins: Vec<core::AdminUser>,
    admins_loaded: bool,
    admin_roles: Vec<AdminRoleRecord>,
    grants_editor: Option<(i64, Vec<i64>, Vec<String>)>,
    projects: Vec<core::ProjectLite>,
    projects_loaded: bool,
    members: Vec<core::Membership>,
    member_user_projects: Vec<core::UserProject>,
    member_user_projects_loaded: bool,
    pick_users: Vec<core::AppUserLite>,
    pick_roles: Vec<core::AppRoleLite>,
    member_project: Option<i64>,
    members_loaded: bool,
    pickers_loaded: bool,
    roles: Vec<core::AppRoleRecord>,
    roles_loaded: bool,
    sessions: Vec<core::OperatorSession>,
    session_user_filter: Option<(i64, String)>,
    sessions_loaded: bool,
    users: Vec<core::AppUser>,
    users_loaded: bool,
    my_admin: Option<core::AdminUser>,
    on_sqlite: bool,
    actions: PageActions,
}

/// Render the signed-in page from one explicit context. The shell keeps the
/// navigation/toasts/confirmation; this function owns only the route body.
fn route_pages(ctx: &PageContext) -> Element {
    let route = ctx.route;
    let manager = &ctx.manager;
    let granted = &ctx.granted;
    let status = ctx.status.clone();
    let health = ctx.health;
    let machine = ctx.machine.clone();
    let stats = ctx.stats.clone();
    let busy = ctx.busy;
    let backups = ctx.backups.clone();
    let backups_loaded = ctx.backups_loaded;
    let audit_entries = ctx.audit_entries.clone();
    let audit_page = ctx.audit_page.clone();
    let audit_loaded = ctx.audit_loaded;
    let ws_audit = ctx.ws_audit.clone();
    let ws_audit_loaded = ctx.ws_audit_loaded;
    let admins = ctx.admins.clone();
    let admins_loaded = ctx.admins_loaded;
    let admin_roles = ctx.admin_roles.clone();
    let grants_editor = ctx.grants_editor.clone();
    let projects = ctx.projects.clone();
    let projects_loaded = ctx.projects_loaded;
    let members = ctx.members.clone();
    let member_user_projects = ctx.member_user_projects.clone();
    let member_user_projects_loaded = ctx.member_user_projects_loaded;
    let pick_users = ctx.pick_users.clone();
    let pick_roles = ctx.pick_roles.clone();
    let member_project = ctx.member_project;
    let members_loaded = ctx.members_loaded;
    let pickers_loaded = ctx.pickers_loaded;
    let roles = ctx.roles.clone();
    let roles_loaded = ctx.roles_loaded;
    let sessions = ctx.sessions.clone();
    let session_user_filter = ctx.session_user_filter.clone();
    let sessions_loaded = ctx.sessions_loaded;
    let users = ctx.users.clone();
    let users_loaded = ctx.users_loaded;
    let my_admin = ctx.my_admin.clone();
    let on_sqlite = ctx.on_sqlite;
    let PageActions {
        on_refresh,
        on_start,
        on_stop,
        on_restart,
        on_pg_start,
        on_pg_stop,
        on_save_config,
        on_create_backup,
        on_restore_clone,
        on_verify_backup,
        on_reload_backups,
        on_reload_audit,
        on_search_audit,
        on_reload_ws_audit,
        on_search_ws,
        on_reload_admins,
        on_create_admin,
        on_set_admin_active,
        on_set_admin_super,
        on_edit_admin_display,
        on_reset_admin_password,
        on_unlock_admin,
        on_open_grants,
        on_save_grants,
        on_close_grants,
        on_select_member_project,
        on_select_user_projects,
        on_assign_member,
        on_remove_member,
        on_reload_members,
        on_reload_roles,
        on_create_role,
        on_update_role,
        on_delete_role,
        on_reload_sessions,
        on_revoke_app_session,
        on_clear_session_filter,
        on_reload_users,
        on_create_app_user,
        on_update_app_user,
        on_reset_app_user_password,
        on_unlock_app_user,
        on_revoke_app_user_sessions,
        on_view_user_sessions,
        on_change_own_password,
    } = ctx.actions;
    match route {
        Route::Dashboard => rsx! {
            DashboardPage {
                status,
                config: manager.config().clone(),
                health,
                machine,
                stats,
                can_view: granted.contains(access::DASHBOARD_VIEW),
                can_control: granted.contains(access::SERVERS_CONTROL),
                busy,
                on_refresh,
                on_start,
                on_stop,
                on_restart,
                on_pg_start,
                on_pg_stop,
            }
        },
        Route::Settings => rsx! {
            SettingsPage {
                config: manager.config().clone(),
                can_update: granted.contains(access::SETTINGS_UPDATE),
                busy,
                on_save: on_save_config,
            }
        },
        Route::Backups => rsx! {
            BackupsPage {
                config: manager.config().clone(),
                history: backups,
                loaded: backups_loaded,
                can_manage: granted.contains(access::BACKUP_MANAGE),
                busy,
                on_create: on_create_backup,
                on_restore: on_restore_clone,
                on_verify: on_verify_backup,
                on_reload: on_reload_backups,
            }
        },
        Route::Audit => rsx! {
            AuditPage {
                entries: audit_entries,
                audit_page,
                loaded: audit_loaded,
                on_search_audit,
                can_view: granted.contains(access::AUDIT_VIEW),
                on_reload: on_reload_audit,
                is_sqlite: on_sqlite,
                ws_page: ws_audit,
                ws_loaded: ws_audit_loaded,
                on_reload_ws: on_reload_ws_audit,
                on_search_ws,
            }
        },
        Route::Admins => rsx! {
            AdminsPage {
                admins,
                loaded: admins_loaded,
                can_manage: granted.contains(access::ADMINS_MANAGE),
                self_user_id: manager.session().user_id,
                busy,
                on_reload: on_reload_admins,
                on_create: on_create_admin,
                on_set_active: on_set_admin_active,
                on_set_super: on_set_admin_super,
                on_edit_display: on_edit_admin_display,
                on_reset_password: on_reset_admin_password,
                on_unlock: on_unlock_admin,
                roles: admin_roles,
                grants_editor,
                on_open_grants,
                on_save_grants,
                on_close_grants,
            }
        },
        Route::Members => rsx! {
            MembersPage {
                is_sqlite: on_sqlite,
                can_manage: granted.contains(access::MEMBERS_MANAGE),
                projects,
                members,
                user_projects: member_user_projects,
                user_projects_loaded: member_user_projects_loaded,
                pick_users,
                pick_roles,
                selected: member_project,
                loaded: projects_loaded,
                members_loaded,
                pickers_loaded,
                busy,
                on_select: on_select_member_project,
                on_select_user: on_select_user_projects,
                on_assign: on_assign_member,
                on_remove: on_remove_member,
                on_reload: on_reload_members,
            }
        },
        Route::Roles => rsx! {
            RolesPage {
                is_sqlite: on_sqlite,
                can_manage: granted.contains(access::ROLES_MANAGE),
                roles,
                loaded: roles_loaded,
                busy,
                on_reload: on_reload_roles,
                on_create: on_create_role,
                on_update: on_update_role,
                on_delete: on_delete_role,
            }
        },
        Route::Sessions => rsx! {
            SessionsPage {
                is_sqlite: on_sqlite,
                has_sessions_view: granted.contains(access::SESSIONS_VIEW),
                has_users_manage: granted.contains(access::USERS_MANAGE),
                sessions,
                filter_name: session_user_filter.map(|(_, name)| name),
                loaded: sessions_loaded,
                busy,
                on_reload: on_reload_sessions,
                on_revoke: on_revoke_app_session,
                on_clear_filter: on_clear_session_filter,
            }
        },
        Route::Accounts => rsx! {
            AccountsPage {
                is_sqlite: on_sqlite,
                can_manage: granted.contains(access::USERS_MANAGE),
                users,
                loaded: users_loaded,
                busy,
                on_reload: on_reload_users,
                on_create: on_create_app_user,
                on_update: on_update_app_user,
                on_reset_password: on_reset_app_user_password,
                on_unlock: on_unlock_app_user,
                on_revoke_all: on_revoke_app_user_sessions,
                on_view_sessions: on_view_user_sessions,
            }
        },
        Route::MyAccount => rsx! {
            MyAccountPage {
                username: manager.session().username.clone(),
                role_label: if manager.session().is_superadmin {
                    "SuperAdmin".to_string()
                } else {
                    "Admin".to_string()
                },
                expires_at: manager.session().expires_at,
                display_name: my_admin.as_ref().map(|user| user.display_name.clone()),
                last_login: my_admin.as_ref().and_then(|user| user.last_login_at),
                perms: granted.clone(),
                busy,
                on_change_password: on_change_own_password,
            }
        },
    }
}

#[component]
pub fn App() -> Element {
    // Context is read once at the component's top level. Putting the context
    // hook inside use_signal's initializer nests one hook borrow inside another
    // and panics before the first paint.
    let injected_db = try_use_context::<AdminDb>();
    let context_path = try_use_context::<PathBuf>();
    let session_key = try_use_context::<String>();
    let injected_db = use_signal(|| injected_db.clone());
    let context_path = use_signal(|| context_path.clone());
    let session_key = use_signal(|| session_key.clone());

    let mut service = use_signal(|| None::<ManagerService>);
    let mut perms = use_signal(BTreeSet::<String>::new);
    let mut admin_count = use_signal(|| None::<i64>);
    let mut route = use_signal(|| Route::Dashboard);
    let mut toasts = use_signal(Vec::<ToastItem>::new);
    // The label of the action currently running, or None. ONE lane, because
    // two server actions racing is exactly what the confirm dialogs exist to
    // prevent.
    let mut busy = use_signal(|| None::<&'static str>);

    // The manager data directory, shown (and editable) on the auth screen.
    // The current launcher passes the DIRECTORY next to an injected AdminDb;
    // the older contract passed the admin.db file, which context_data_dir
    // normalizes back to the directory.
    let db_path = use_signal(|| context_data_dir(context_path().as_deref()));

    // Sign-in / setup state. Errors stay INLINE here: the toast stack only
    // exists inside the signed-in shell, and an authentication failure must be
    // read next to the field that caused it.
    let mut username = use_signal(String::new);
    let mut password = use_signal(String::new);
    let remember = use_signal(|| true);
    let mut auth_error = use_signal(|| None::<String>);
    let mut auth_notice = use_signal(|| None::<String>);
    let mut restoring = use_signal(|| false);
    let mut signing_in = use_signal(|| false);
    let mut setting_up = use_signal(|| false);
    let mut probing = use_signal(|| false);
    let setup_name = use_signal(String::new);
    let setup_display = use_signal(|| "Administrator".to_string());
    let mut setup_password = use_signal(String::new);

    // Signed-in data.
    let mut status = use_signal(|| None::<core::StatusOutput>);
    let mut health = use_signal(|| None::<(bool, Option<u128>)>);
    let mut machine = use_signal(|| None::<MachineHealth>);
    let mut stats = use_signal(|| None::<core::DashboardStats>);
    let mut audit_entries = use_signal(Vec::<core::AuditEntry>::new);
    let mut audit_loaded = use_signal(|| false);
    let mut audit_query = use_signal(String::new);
    let mut audit_page_no = use_signal(|| 1u32);
    let mut audit_page = use_signal(|| None::<core::AdminAuditPage>);
    let mut admins = use_signal(Vec::<core::AdminUser>::new);
    let mut my_admin = use_signal(|| None::<core::AdminUser>);
    let mut admins_loaded = use_signal(|| false);
    let mut admin_roles = use_signal(Vec::<AdminRoleRecord>::new);
    let mut grants_editor = use_signal(|| None::<(i64, Vec<i64>, Vec<String>)>);
    let mut backups = use_signal(Vec::<core::BackupRecord>::new);
    let mut backups_loaded = use_signal(|| false);
    let mut confirm = use_signal(|| None::<AppConfirm>);

    // Governance data (project members, roles, app accounts, live application
    // sessions, app audit). Same lane as the reads above: one fetch site per
    // collection, a loaded flag the route effect honours, and `run` re-reading
    // exactly the collection a write touched.
    let mut projects = use_signal(Vec::<core::ProjectLite>::new);
    let mut projects_loaded = use_signal(|| false);
    // The project the Members screen shows. Owned here (not by the page) so a
    // membership write can re-read exactly the selected project after commit.
    let mut member_project = use_signal(|| None::<i64>);
    let mut members = use_signal(Vec::<core::Membership>::new);
    let mut member_user_projects = use_signal(Vec::<core::UserProject>::new);
    let mut member_user_projects_loaded = use_signal(|| false);
    let mut members_loaded = use_signal(|| false);
    // Pickers for the assign dialog: accounts and roles in one fetch, because
    // the dialog is useless with half a list.
    let mut pick_users = use_signal(Vec::<core::AppUserLite>::new);
    let mut pick_roles = use_signal(Vec::<core::AppRoleLite>::new);
    let mut pickers_loaded = use_signal(|| false);
    let mut roles = use_signal(Vec::<core::AppRoleRecord>::new);
    let mut roles_loaded = use_signal(|| false);
    let mut users = use_signal(Vec::<core::AppUser>::new);
    let mut users_loaded = use_signal(|| false);
    // (user_id, username) — set by the accounts screen's "View sessions"
    // button; None lists every device.
    let mut session_user_filter = use_signal(|| None::<(i64, String)>);
    let mut sessions = use_signal(Vec::<core::OperatorSession>::new);
    let mut sessions_loaded = use_signal(|| false);
    let mut ws_audit = use_signal(|| None::<core::WorkspaceAuditPage>);
    let mut ws_entity = use_signal(String::new);
    let mut ws_query = use_signal(String::new);
    let mut ws_audit_loaded = use_signal(|| false);

    // The stylesheet, built once: tokens first, then the component classes.
    let css = use_hook(all_css);

    // ---- toast plumbing ------------------------------------------------------
    // A closure, not a component: every action site needs to push one, and
    // signals are Copy, so capturing this closure in spawned work is fine.
    let mut push_toast = move |message: String, is_error: bool| {
        let id = next_toast_id();
        toasts.write().push(ToastItem {
            id,
            message: message.clone(),
            is_error,
        });
        // Nested spawn inside a dioxus task is safe: the task is polled with
        // its owning scope on the stack, so this timer joins that scope.
        spawn(async move {
            tokio::time::sleep(TOAST_LIFETIME).await;
            toasts.write().retain(|toast| toast.id != id);
        });
    };

    // ---- read-only refreshes ----------------------------------------------------
    // Defined BEFORE the action runner on purpose: `run` re-reads a written
    // collection by calling the SAME closure the route effect uses, so every
    // collection has exactly one fetch site and two fetches can never race.

    let refresh_now = move || {
        let Some(manager) = service.read().clone() else {
            return;
        };
        let config = manager.config().clone();
        spawn(async move {
            match block_status(manager.clone()).await {
                Ok(value) => status.set(Some(value)),
                Err(message) => push_toast(message, true),
            }
            let for_stats = manager.clone();
            spawn(async move {
                match block_stats(for_stats).await {
                    Ok(value) => stats.set(Some(value)),
                    Err(message) => push_toast(message, true),
                }
            });
            let for_me = manager.clone();
            spawn(async move {
                match block_my_admin(for_me).await {
                    Ok(value) => my_admin.set(value),
                    Err(message) => push_toast(message, true),
                }
            });
            health.set(Some(block_health(config).await));
            let first = block_machine().await;
            tokio::time::sleep(Duration::from_millis(300)).await;
            let second = block_machine().await;
            machine.set(Some(MachineHealth {
                cpu_percent: second.cpu_percent.or(first.cpu_percent),
                ..second
            }));
        });
    };

    // The .NET Servers page refreshes every 15 s. Mirror that here so the
    // operator sees a service that was stopped or restarted elsewhere.
    use_future(move || async move {
        let mut ticker = tokio::time::interval(Duration::from_secs(15));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            ticker.tick().await;
            if service.read().is_some() {
                refresh_now();
            }
        }
    });

    let load_audit_now = move || {
        let Some(manager) = service.read().clone() else {
            return;
        };
        let query = audit_query();
        let page_no = audit_page_no();
        spawn(async move {
            match block_audit_page(manager, query, page_no).await {
                Ok(page) => {
                    audit_entries.set(page.items.clone());
                    audit_page.set(Some(page));
                    audit_loaded.set(true);
                }
                Err(message) => {
                    audit_loaded.set(true);
                    push_toast(message, true);
                }
            }
        });
    };

    let load_admins_now = move || {
        let Some(manager) = service.read().clone() else {
            return;
        };
        spawn(async move {
            match block_admins(manager).await {
                Ok(records) => {
                    admins.set(records);
                    admins_loaded.set(true);
                }
                Err(message) => {
                    admins_loaded.set(true);
                    push_toast(message, true);
                }
            }
        });
        let for_roles = service.read().clone();
        if let Some(manager) = for_roles {
            spawn(async move {
                match block_admin_roles(manager).await {
                    Ok(roles) => admin_roles.set(roles),
                    Err(message) => push_toast(message, true),
                }
            });
        }
    };

    let load_backups_now = move || {
        let Some(manager) = service.read().clone() else {
            return;
        };
        spawn(async move {
            match block_backups(manager).await {
                Ok(records) => {
                    backups.set(records);
                    backups_loaded.set(true);
                }
                Err(message) => {
                    backups_loaded.set(true);
                    push_toast(message, true);
                }
            }
        });
    };

    // Governance collections. A failed fetch still flips the loaded flag so
    // the skeleton does not stick forever — the error toast carries the cause
    // (a refused permission among them) and a retry is one click away.
    let load_projects_now = move || {
        let Some(manager) = service.read().clone() else {
            return;
        };
        spawn(async move {
            match block_projects(manager).await {
                Ok(list) => {
                    // Keep the operator's selection; a first visit picks the
                    // first project so the members table is never waiting on
                    // a click that a fresh viewer would not know to make.
                    if member_project().is_none()
                        && let Some(first) = list.first()
                    {
                        member_project.set(Some(first.id));
                        members.set(Vec::new());
                        members_loaded.set(false);
                    }
                    projects.set(list);
                    projects_loaded.set(true);
                }
                Err(message) => {
                    projects_loaded.set(true);
                    push_toast(message, true);
                }
            }
        });
    };

    let load_user_projects_now = move |user_id: i64| {
        let Some(manager) = service.read().clone() else {
            return;
        };
        spawn(async move {
            match block_projects_of_user(manager, user_id).await {
                Ok(projects) => {
                    member_user_projects.set(projects);
                    member_user_projects_loaded.set(true);
                }
                Err(message) => push_toast(message, true),
            }
        });
    };

    let load_pickers_now = move || {
        let Some(manager) = service.read().clone() else {
            return;
        };
        spawn(async move {
            match block_pick_users(manager.clone()).await {
                Ok(list) => pick_users.set(list),
                Err(message) => push_toast(message, true),
            }
            match block_pick_roles(manager).await {
                Ok(list) => pick_roles.set(list),
                Err(message) => push_toast(message, true),
            }
            pickers_loaded.set(true);
        });
    };

    let load_members_now = move |project_id: i64| {
        let Some(manager) = service.read().clone() else {
            return;
        };
        spawn(async move {
            match block_members(manager, project_id).await {
                Ok(list) => {
                    members.set(list);
                    members_loaded.set(true);
                }
                Err(message) => {
                    members_loaded.set(true);
                    push_toast(message, true);
                }
            }
        });
    };

    let load_roles_now = move || {
        let Some(manager) = service.read().clone() else {
            return;
        };
        spawn(async move {
            match block_roles(manager).await {
                Ok(records) => {
                    roles.set(records);
                    roles_loaded.set(true);
                }
                Err(message) => {
                    roles_loaded.set(true);
                    push_toast(message, true);
                }
            }
        });
    };

    let load_users_now = move || {
        let Some(manager) = service.read().clone() else {
            return;
        };
        spawn(async move {
            match block_users(manager).await {
                Ok(records) => {
                    users.set(records);
                    users_loaded.set(true);
                }
                Err(message) => {
                    users_loaded.set(true);
                    push_toast(message, true);
                }
            }
        });
    };

    let load_sessions_now = move || {
        let Some(manager) = service.read().clone() else {
            return;
        };
        let user_id = session_user_filter().map(|(id, _)| id);
        spawn(async move {
            match block_sessions(manager, user_id).await {
                Ok(records) => {
                    sessions.set(records);
                    sessions_loaded.set(true);
                }
                Err(message) => {
                    sessions_loaded.set(true);
                    push_toast(message, true);
                }
            }
        });
    };

    let load_ws_audit_now = move || {
        let Some(manager) = service.read().clone() else {
            return;
        };
        let entity = ws_entity();
        let query = ws_query();
        spawn(async move {
            match block_ws_audit(manager, Some(entity), Some(query), 1, AUDIT_LIMIT).await {
                Ok(page) => {
                    ws_audit.set(Some(page));
                    ws_audit_loaded.set(true);
                }
                Err(message) => {
                    ws_audit_loaded.set(true);
                    push_toast(message, true);
                }
            }
        });
    };

    // ---- the one action runner ------------------------------------------------
    let mut run = move |label: &'static str, work: Work| {
        if busy().is_some() {
            return;
        }
        let Some(manager) = service.read().clone() else {
            return;
        };
        busy.set(Some(label));
        spawn(async move {
            let mut current = None;
            let outcome = match tokio::task::spawn_blocking(move || work(manager)).await {
                Ok((manager, outcome)) => {
                    // Commit the possibly-mutated service back into the signal
                    // (save_config changes the internal configuration copy).
                    service.set(Some(manager.clone()));
                    current = Some(manager);
                    outcome
                }
                Err(join) => WorkOutcome::error(format!("The {label} task failed: {join}")),
            };
            busy.set(None);
            push_toast(outcome.message, outcome.is_error);

            // Follow-up reads go through the load closures, which spawn their
            // own task: a slow re-read never delays the next button press,
            // and each collection re-reads through its one fetch site.
            let follow_up = current.or_else(|| service.read().clone());
            if outcome.refresh_status
                && let Some(manager) = follow_up.clone()
            {
                match block_status(manager.clone()).await {
                    Ok(value) => status.set(Some(value)),
                    Err(message) => push_toast(message, true),
                }
                health.set(Some(block_health(manager.config().clone()).await));
            }
            if outcome.reload_backups {
                load_backups_now();
            }
            if outcome.reload_admins {
                load_admins_now();
            }
            if outcome.reload_projects {
                load_projects_now();
            }
            if outcome.reload_members
                && let Some(project_id) = member_project()
            {
                load_members_now(project_id);
            }
            if outcome.reload_roles {
                load_roles_now();
            }
            if outcome.reload_users {
                load_users_now();
            }
            if outcome.reload_sessions {
                load_sessions_now();
            }
            if outcome.reload_ws_audit {
                // The app-audit panel is a side panel of the audit page; when
                // it is not open, drop the loaded flag so the NEXT visit
                // re-fetches instead of serving pre-write history.
                if route() == Route::Audit {
                    load_ws_audit_now();
                } else {
                    ws_audit_loaded.set(false);
                }
            }
        });
    };

    // ---- the auth screen --------------------------------------------------------
    // Counting admins migrates the database too, so the auth screen can
    // branch between setup and sign-in. The injected database comes in as a
    // parameter because the probe is captured in several places and must stay
    // Copy.
    let probe_now = move |injected: Option<AdminDb>| {
        let path = db_path();
        spawn(async move {
            probing.set(true);
            let result = count_admins(injected, path).await;
            probing.set(false);
            match result {
                Ok(count) => {
                    admin_count.set(Some(count));
                    auth_error.set(None);
                }
                Err(message) => auth_error.set(Some(message)),
            }
        });
    };

    let mut enter_shell = move |db: AdminDb, session: core::Session| {
        auth_notice.set(None);
        // The context path IS the data directory (the older contract's admin.db
        // file is normalized back to it). The service uses it to resolve a
        // relative log path; configs validate log paths as absolute anyway.
        let data_dir = context_data_dir(context_path().as_deref());
        let manager = match ManagerService::new(db, data_dir, session) {
            Ok(manager) => manager,
            Err(error) => {
                // A corrupt/unreachable admin config must be shown, not replaced
                // by defaults: saving one field on a defaulted form would erase
                // the real executable/log paths on disk.
                auth_error.set(Some(format!(
                    "Could not read the manager configuration: {error}"
                )));
                return;
            }
        };
        service.set(Some(manager.clone()));
        auth_error.set(None);
        route.set(Route::Dashboard);
        spawn(async move {
            // Permissions in THIS task; page data loads through the route
            // effect (one fetch, not two racing ones).
            match block_perms(manager).await {
                Ok(set) => perms.set(set),
                Err(message) => push_toast(message, true),
            }
        });
    };

    let on_login = move |_| {
        if signing_in() || restoring() {
            return;
        }
        auth_error.set(None);
        auth_notice.set(None);
        let request = SignInRequest {
            username: username().trim().to_string(),
            password: password(),
            remember: remember(),
        };
        if request.username.is_empty() || request.password.is_empty() {
            auth_error.set(Some("Enter a username and a password.".into()));
            return;
        }
        let injected = injected_db();
        let path = db_path();
        let key = session_key();
        let save_session = remember();
        signing_in.set(true);
        spawn(async move {
            let result = authenticate_with(injected, path.clone(), request).await;
            match result {
                Ok((db, authenticated)) => {
                    password.set(String::new());
                    let session = authenticated.session.clone();
                    let persistence = tokio::task::spawn_blocking(move || match key {
                        Some(key) if save_session => {
                            crate::remember_ui_session(&path, &authenticated, &key)
                        }
                        Some(key) => crate::forget_ui_session(&key),
                        None => Ok(()),
                    })
                    .await
                    .map_err(|join| format!("Session task failed: {join}"))
                    .and_then(|result| result.map_err(|error| error.to_string()));
                    if let Err(message) = persistence {
                        // The active session remains usable, but a failed Remember
                        // write must not be reported as a successful persistent login.
                        push_toast(format!("Session persistence failed: {message}"), true);
                    }
                    enter_shell(db, session);
                    push_toast("Signed in.".into(), false);
                }
                Err(message) => auth_error.set(Some(message)),
            }
            signing_in.set(false);
        });
    };

    let on_setup = move |_| {
        if setting_up() {
            return;
        }
        auth_error.set(None);
        auth_notice.set(None);
        let name = setup_name().trim().to_string();
        let display = if setup_display().trim().is_empty() {
            "Administrator".to_string()
        } else {
            setup_display().trim().to_string()
        };
        let pass = setup_password();
        if name.is_empty() || pass.chars().count() < 8 {
            auth_error.set(Some(
                "A username is required and the password needs at least 8 characters.".into(),
            ));
            return;
        }
        let injected = injected_db();
        let path = db_path();
        setting_up.set(true);
        spawn(async move {
            let result = async {
                let mut db = open_db(injected, path).await?;
                tokio::task::spawn_blocking(move || {
                    db.create_first_superadmin(&name, &pass, &display)
                        .map_err(|error| error.to_string())
                })
                .await
                .map_err(|join| format!("Setup task failed: {join}"))?
            }
            .await;
            match result {
                Ok(id) => {
                    setup_password.set(String::new());
                    auth_notice.set(Some(format!(
                        "SuperAdmin created (id {id}). Setup is now locked — sign in below."
                    )));
                    // Recount so the sign-in card replaces the setup card; the
                    // setup card only shows while NO admin exists.
                    match count_admins(injected_db(), db_path()).await {
                        Ok(count) => admin_count.set(Some(count)),
                        Err(message) => auth_error.set(Some(message)),
                    }
                }
                Err(message) => auth_error.set(Some(message)),
            }
            setting_up.set(false);
        });
    };

    let sign_out = move |_| {
        let Some(manager) = service.read().clone() else {
            return;
        };
        let injected = injected_db();
        let path = db_path();
        let key = session_key();
        spawn(async move {
            let result = tokio::task::spawn_blocking(move || -> Result<(), String> {
                let db = match injected {
                    Some(db) => db,
                    None => AdminDb::open(&admin_db_file(Some(&path)))
                        .map_err(|error| error.to_string())?,
                };
                db.logout(manager.session())
                    .map_err(|error| error.to_string())
            })
            .await
            .map_err(|join| format!("Sign-out task failed: {join}"))
            .and_then(|inner| inner);
            match result {
                Ok(()) => {
                    service.set(None);
                    perms.set(BTreeSet::new());
                    status.set(None);
                    health.set(None);
                    audit_entries.set(Vec::new());
                    audit_loaded.set(false);
                    admins.set(Vec::new());
                    admins_loaded.set(false);
                    backups.set(Vec::new());
                    backups_loaded.set(false);
                    // Governance data belongs to the signed-in account: the
                    // next sign-in re-reads it through the route effect.
                    projects.set(Vec::new());
                    projects_loaded.set(false);
                    member_project.set(None);
                    members.set(Vec::new());
                    members_loaded.set(false);
                    pick_users.set(Vec::new());
                    pick_roles.set(Vec::new());
                    pickers_loaded.set(false);
                    roles.set(Vec::new());
                    roles_loaded.set(false);
                    users.set(Vec::new());
                    users_loaded.set(false);
                    session_user_filter.set(None);
                    sessions.set(Vec::new());
                    sessions_loaded.set(false);
                    ws_audit.set(None);
                    ws_audit_loaded.set(false);
                    route.set(Route::Dashboard);
                    username.set(String::new());
                    password.set(String::new());
                    // The next sign-in must re-probe the data directory.
                    admin_count.set(None);
                    probe_now(injected_db());
                    if let Some(key) = key {
                        let removal = tokio::task::spawn_blocking(move || {
                            crate::forget_ui_session(&key).map_err(|error| error.to_string())
                        })
                        .await
                        .map_err(|join| format!("Sign-out task failed: {join}"))
                        .and_then(|inner| inner);
                        if let Err(message) = removal {
                            // The database session is already revoked, so leave
                            // the shell even if Windows cannot delete the stale
                            // credential. The next launch discards it on resume.
                            push_toast(
                                format!(
                                    "Signed out, but the remembered token could not be removed: {message}"
                                ),
                                true,
                            );
                        }
                    }
                }
                Err(message) => push_toast(format!("Sign-out failed: {message}"), true),
            }
        });
    };

    // ---- page-bound handlers (all funnel through `run`) --------------------------
    let on_refresh = move |_| refresh_now();

    let on_start = move |_| {
        run(
            "start",
            Box::new(|mut manager: ManagerService| {
                let result = manager.start_server().map_err(|error| error.to_string());
                (manager, WorkOutcome::from_result(result))
            }),
        );
    };

    let on_stop_confirmed = move |_| {
        run(
            "stop",
            Box::new(|mut manager: ManagerService| {
                let result = manager.stop_server().map_err(|error| error.to_string());
                (manager, WorkOutcome::from_result(result))
            }),
        );
    };

    let on_restart_confirmed = move |_| {
        run(
            "restart",
            Box::new(|mut manager: ManagerService| {
                // Restart is stop + a MANAGER-OWNED start (not the CLI's
                // detached start): the window keeps owning the job object, so
                // closing the manager still stops the server it started.
                let stopped = manager.stop_server().map_err(|error| error.to_string());
                match stopped {
                    Err(message) => (
                        manager,
                        WorkOutcome::error(format!("Restart stopped early: {message}")),
                    ),
                    Ok(message) => {
                        match manager.start_server().map_err(|error| error.to_string()) {
                            Ok(started) => {
                                (manager, WorkOutcome::ok(format!("{message} {started}")))
                            }
                            Err(error) => (
                                manager,
                                WorkOutcome::error(format!(
                                    "{message}, but the start failed: {error}"
                                )),
                            ),
                        }
                    }
                }
            }),
        );
    };

    let on_pg_start = move |_| {
        run(
            "pg.control",
            Box::new(move |manager: ManagerService| {
                let result = manager
                    .control_postgres(core::ServiceCommand::Start)
                    .map(|value| value.message);
                let mut outcome =
                    WorkOutcome::from_result(result.map_err(|error| error.to_string()));
                outcome.refresh_status = true;
                (manager, outcome)
            }),
        );
    };
    let on_pg_stop = move |_| {
        run(
            "pg.control",
            Box::new(move |manager: ManagerService| {
                let result = manager
                    .control_postgres(core::ServiceCommand::Stop)
                    .map(|value| value.message);
                let mut outcome =
                    WorkOutcome::from_result(result.map_err(|error| error.to_string()));
                outcome.refresh_status = true;
                (manager, outcome)
            }),
        );
    };
    let on_save_config = move |config: ManagerConfig| {
        run(
            "settings.save",
            Box::new(move |mut manager: ManagerService| {
                let result = manager
                    .save_config(config)
                    .map_err(|error| error.to_string())
                    .map(|()| "Configuration saved.".to_string());
                (manager, WorkOutcome::from_result(result))
            }),
        );
    };

    let on_create_backup = move |(database, production): (String, bool)| {
        run(
            "backup",
            Box::new(move |mut manager: ManagerService| {
                let result = manager
                    .create_backup(&BackupOptions {
                        database_name: database.clone(),
                        production_confirmed: production,
                    })
                    .map(|record| format!("Backup created: {}", record.file_path))
                    .map_err(|error| error.to_string());
                let mut outcome = WorkOutcome::from_result(result);
                if !outcome.is_error {
                    outcome.reload_backups = true;
                }
                (manager, outcome)
            }),
        );
    };

    let on_restore_clone = move |(backup, target): (String, String)| {
        run(
            "restore",
            Box::new(move |mut manager: ManagerService| {
                let result = manager
                    .restore_to_clone(&target, Path::new(&backup))
                    .map_err(|error| error.to_string());
                (manager, WorkOutcome::from_result(result))
            }),
        );
    };

    let on_verify_backup = move |path: String| {
        run(
            "verify",
            Box::new(move |manager: ManagerService| {
                // A hash mismatch is a FINDING, not a success: it gets the red
                // toast even though the command itself "worked".
                let outcome = match manager
                    .verify_backup(Path::new(&path))
                    .map_err(|error| error.to_string())
                {
                    Ok(true) => {
                        WorkOutcome::ok(format!("SHA-256 matches the recorded value for {path}."))
                    }
                    Ok(false) => WorkOutcome::error(format!(
                        "SHA-256 DOES NOT match the recorded value for {path} — the file changed."
                    )),
                    Err(message) => WorkOutcome::error(message),
                };
                (manager, outcome)
            }),
        );
    };

    let on_reload_backups = move |_| load_backups_now();
    let on_search_audit = move |(query, page): (String, u32)| {
        audit_query.set(query);
        audit_page_no.set(page);
        load_audit_now();
    };

    let on_search_ws = move |(entity, query): (String, String)| {
        ws_entity.set(entity);
        ws_query.set(query);
        load_ws_audit_now();
    };
    let on_reload_audit = move |_| load_audit_now();
    let on_reload_admins = move |_| load_admins_now();
    let on_reload_ws_audit = move |_| load_ws_audit_now();
    let on_reload_roles = move |_| load_roles_now();
    let on_reload_users = move |_| load_users_now();
    let on_reload_sessions = move |_| load_sessions_now();

    let on_close_grants_handler = move |_| grants_editor.set(None);

    let on_open_grants = move |target_id: i64| {
        let Some(manager) = service.read().clone() else {
            return;
        };
        spawn(async move {
            match block_admin_grants(manager, target_id).await {
                Ok(grants) => {
                    grants_editor.set(Some((target_id, grants.roles, grants.direct_permissions)))
                }
                Err(message) => push_toast(message, true),
            }
        });
    };

    let on_save_grants = move |(target_id, roles, permissions): (i64, Vec<i64>, Vec<String>)| {
        run(
            "admins.grants",
            Box::new(move |manager: ManagerService| {
                let mut db = manager.db().clone();
                let result = db
                    .set_admin_grants(manager.session(), target_id, &roles, &permissions)
                    .map(|()| format!("Admin #{target_id} grants updated."))
                    .map_err(|error| error.to_string());
                let mut outcome = WorkOutcome::from_result(result);
                if !outcome.is_error {
                    outcome.reload_admins = true;
                }
                (manager, outcome)
            }),
        );
    };

    let on_create_admin =
        move |(name, pass, display, superadmin): (String, String, String, bool)| {
            run(
                "admins.create",
                Box::new(move |manager: ManagerService| {
                    // `create_admin` needs `&mut AdminDb`; the handle is Arc-backed
                    // and Clone, so a clone IS the same database — the service
                    // simply exposes no pass-through for this method.
                    let mut db = manager.db().clone();
                    let result = db
                        .create_admin(manager.session(), &name, &pass, &display, superadmin)
                        .map(|id| format!("Admin #{id} created."))
                        .map_err(|error| error.to_string());
                    let mut outcome = WorkOutcome::from_result(result);
                    if !outcome.is_error {
                        outcome.reload_admins = true;
                    }
                    (manager, outcome)
                }),
            );
        };

    // update_admin sets BOTH flags at once, so each toggle carries the other
    // flag's current value through unchanged.
    let on_set_admin_active =
        move |(id, display, active, superadmin): (i64, String, bool, bool)| {
            run(
                "admins.update",
                Box::new(move |manager: ManagerService| {
                    let mut db = manager.db().clone();
                    let result = db
                        .update_admin(manager.session(), id, &display, active, superadmin)
                        .map(|()| format!("Admin #{id} updated."))
                        .map_err(|error| error.to_string());
                    let mut outcome = WorkOutcome::from_result(result);
                    if !outcome.is_error {
                        outcome.reload_admins = true;
                    }
                    (manager, outcome)
                }),
            );
        };

    let on_set_admin_super = move |(id, display, superadmin, active): (i64, String, bool, bool)| {
        run(
            "admins.update",
            Box::new(move |manager: ManagerService| {
                let mut db = manager.db().clone();
                let result = db
                    .update_admin(manager.session(), id, &display, active, superadmin)
                    .map(|()| format!("Admin #{id} updated."))
                    .map_err(|error| error.to_string());
                let mut outcome = WorkOutcome::from_result(result);
                if !outcome.is_error {
                    outcome.reload_admins = true;
                }
                (manager, outcome)
            }),
        );
    };

    // Display-name edits go through update_admin too, so the same guards,
    // session revocation and single audit fact apply as to a flag change.
    let on_edit_admin_display =
        move |(id, display, active, superadmin): (i64, String, bool, bool)| {
            run(
                "admins.update",
                Box::new(move |manager: ManagerService| {
                    let mut db = manager.db().clone();
                    let result = db
                        .update_admin(manager.session(), id, &display, active, superadmin)
                        .map(|()| format!("Admin #{id} display name updated."))
                        .map_err(|error| error.to_string());
                    let mut outcome = WorkOutcome::governance(result);
                    if !outcome.is_error {
                        outcome.reload_admins = true;
                    }
                    (manager, outcome)
                }),
            );
        };

    let on_reset_admin_password = move |(id, password): (i64, String)| {
        run(
            "admins.reset-password",
            Box::new(move |manager: ManagerService| {
                let mut db = manager.db().clone();
                let result = db
                    .reset_admin_password(manager.session(), id, &password)
                    .map(|()| format!("Admin #{id} password reset; all sessions revoked."))
                    .map_err(|error| error.to_string());
                let mut outcome = WorkOutcome::governance(result);
                if !outcome.is_error {
                    outcome.reload_admins = true;
                    outcome.reload_sessions = true;
                }
                (manager, outcome)
            }),
        );
    };

    let on_unlock_admin = move |id: i64| {
        run(
            "admins.unlock",
            Box::new(move |manager: ManagerService| {
                let db = manager.db().clone();
                let result = db
                    .unlock_admin(manager.session(), id)
                    .map(|()| format!("Admin #{id} unlocked."))
                    .map_err(|error| error.to_string());
                let mut outcome = WorkOutcome::governance(result);
                if !outcome.is_error {
                    outcome.reload_admins = true;
                }
                (manager, outcome)
            }),
        );
    };

    // ---- governance writes (members / roles / app accounts / sessions) --------
    // Every handler follows the same shape as the admin ones above: the AdminDb
    // handle clones out (Arc-backed), the blocking work runs inside `run`, and
    // the outcome re-reads exactly the collections the write moved.

    let on_assign_member = move |(user_id, project_id, role_id): (i64, i64, i64)| {
        run(
            "members.assign",
            Box::new(move |manager: ManagerService| {
                let db = manager.db().clone();
                let result = db
                    .upsert_membership(manager.session(), user_id, project_id, role_id)
                    .map(|()| {
                        "Member assigned — the role applies to their very next request.".to_string()
                    })
                    .map_err(|error| error.to_string());
                let mut outcome = WorkOutcome::governance(result);
                if !outcome.is_error {
                    outcome.reload_projects = true;
                    outcome.reload_members = true;
                    outcome.reload_ws_audit = true;
                }
                (manager, outcome)
            }),
        );
    };

    let on_remove_member = move |(user_id, project_id): (i64, i64)| {
        run(
            "members.remove",
            Box::new(move |manager: ManagerService| {
                let db = manager.db().clone();
                let result = db
                    .remove_membership(manager.session(), user_id, project_id)
                    .map(|()| {
                        "Member removed — their project permissions stop applying immediately."
                            .to_string()
                    })
                    .map_err(|error| error.to_string());
                let mut outcome = WorkOutcome::governance(result);
                if !outcome.is_error {
                    outcome.reload_projects = true;
                    outcome.reload_members = true;
                    outcome.reload_ws_audit = true;
                }
                (manager, outcome)
            }),
        );
    };

    let on_create_role = move |(name, description, permissions): (String, String, Vec<String>)| {
        run(
            "roles.create",
            Box::new(move |manager: ManagerService| {
                let db = manager.db().clone();
                let result = db
                    .create_app_role(manager.session(), &name, &description, &permissions)
                    .map(|id| format!("Role #{id} created."))
                    .map_err(|error| error.to_string());
                let mut outcome = WorkOutcome::governance(result);
                if !outcome.is_error {
                    outcome.reload_roles = true;
                    outcome.reload_ws_audit = true;
                }
                (manager, outcome)
            }),
        );
    };

    let on_update_role = move |(id, name, description, is_active, permissions): (
        i64,
        String,
        String,
        bool,
        Vec<String>,
    )| {
        run(
            "roles.update",
            Box::new(move |manager: ManagerService| {
                let db = manager.db().clone();
                let result = db
                        .update_app_role(manager.session(), id, &name, &description, is_active, &permissions)
                        .map(|()| format!("Role #{id} updated — every member holds the new permission set immediately."))
                        .map_err(|error| error.to_string());
                let mut outcome = WorkOutcome::governance(result);
                if !outcome.is_error {
                    outcome.reload_roles = true;
                    outcome.reload_ws_audit = true;
                }
                (manager, outcome)
            }),
        );
    };

    let on_delete_role = move |id: i64| {
        run(
            "roles.delete",
            Box::new(move |manager: ManagerService| {
                let db = manager.db().clone();
                let result = db
                    .delete_app_role(manager.session(), id)
                    .map(|()| format!("Role #{id} deleted."))
                    .map_err(|error| error.to_string());
                let mut outcome = WorkOutcome::governance(result);
                if !outcome.is_error {
                    outcome.reload_roles = true;
                    outcome.reload_ws_audit = true;
                }
                (manager, outcome)
            }),
        );
    };

    let on_create_app_user =
        move |(username, display, role, password): (String, String, AppRole, String)| {
            run(
                "users.create",
                Box::new(move |manager: ManagerService| {
                    let db = manager.db().clone();
                    let result = db
                        .create_app_user(manager.session(), &username, &display, role, &password)
                        .map(|id| format!("App account #{id} created."))
                        .map_err(|error| error.to_string());
                    let mut outcome = WorkOutcome::governance(result);
                    if !outcome.is_error {
                        outcome.reload_users = true;
                        outcome.reload_ws_audit = true;
                    }
                    (manager, outcome)
                }),
            );
        };

    let on_update_app_user = move |(id, display, role, is_active): (i64, String, AppRole, bool)| {
        run(
            "users.update",
            Box::new(move |manager: ManagerService| {
                let db = manager.db().clone();
                // The backend's guard outcome maps to a distinct refusal: a
                // toast that names the rule beats a bare "update failed".
                let outcome = match db.update_app_user(manager.session(), id, &display, role, is_active)
                {
                    Ok(core::AppUserUpdateOutcome::Updated) => {
                        let mut ok = WorkOutcome::governance(Ok(format!("App account #{id} updated.")));
                        ok.reload_users = true;
                        ok.reload_ws_audit = true;
                        ok
                    }
                    Ok(core::AppUserUpdateOutcome::NotFound) => WorkOutcome::governance(Err(format!(
                        "App account #{id} no longer exists — refresh the list."
                    ))),
                    Ok(core::AppUserUpdateOutcome::WouldLockOutAdmins) => {
                        WorkOutcome::governance(Err(
                            "Refused: an active Admin account cannot be weakened while it is the only one — another active Admin must remain.".to_string(),
                        ))
                    }
                    Err(error) => WorkOutcome::governance(Err(error.to_string())),
                };
                (manager, outcome)
            }),
        );
    };

    // The password travels only through this closure and the blocking call —
    // the dialog clears its field the moment the write fires.
    let on_reset_app_user_password = move |(id, username, password): (i64, String, String)| {
        run(
            "users.reset",
            Box::new(move |manager: ManagerService| {
                let db = manager.db().clone();
                let result = db
                    .set_app_user_password(manager.session(), id, &password)
                    .map(|()| format!("New password set for {username} — their old one stops working and their devices are signed out."))
                    .map_err(|error| error.to_string());
                let mut outcome = WorkOutcome::governance(result);
                if !outcome.is_error {
                    // A reset also clears the lockout and revokes live
                    // sessions, so both lists re-read.
                    outcome.reload_users = true;
                    outcome.reload_sessions = true;
                    outcome.reload_ws_audit = true;
                }
                (manager, outcome)
            }),
        );
    };

    let on_unlock_app_user = move |id: i64| {
        run(
            "users.unlock",
            Box::new(move |manager: ManagerService| {
                let db = manager.db().clone();
                let result = db
                    .unlock_app_user(manager.session(), id)
                    .map(|()| {
                        format!(
                            "Account #{id} unlocked — sign-in attempts are counted from zero again."
                        )
                    })
                    .map_err(|error| error.to_string());
                let mut outcome = WorkOutcome::governance(result);
                if !outcome.is_error {
                    outcome.reload_users = true;
                    outcome.reload_ws_audit = true;
                }
                (manager, outcome)
            }),
        );
    };

    let on_revoke_app_user_sessions = move |(id, username): (i64, String)| {
        run(
            "users.revoke",
            Box::new(move |manager: ManagerService| {
                let db = manager.db().clone();
                let result = db
                    .revoke_all_app_sessions(manager.session(), id)
                    .map(|()| format!("Every live session of {username} was revoked."))
                    .map_err(|error| error.to_string());
                let mut outcome = WorkOutcome::governance(result);
                if !outcome.is_error {
                    outcome.reload_sessions = true;
                    outcome.reload_ws_audit = true;
                }
                (manager, outcome)
            }),
        );
    };

    let on_revoke_app_session = move |(session_id, username): (i64, String)| {
        run(
            "sessions.revoke",
            Box::new(move |manager: ManagerService| {
                let db = manager.db().clone();
                let result = db
                    .revoke_app_session(manager.session(), session_id)
                    .map(|()| format!("Session #{session_id} revoked — {username} is signed out on that device."))
                    .map_err(|error| error.to_string());
                let mut outcome = WorkOutcome::governance(result);
                if !outcome.is_error {
                    outcome.reload_sessions = true;
                    outcome.reload_ws_audit = true;
                }
                (manager, outcome)
            }),
        );
    };

    let on_change_own_password = move |(current, next): (String, String)| {
        run(
            "my.password",
            Box::new(move |manager: ManagerService| {
                let db = manager.db().clone();
                let result = db
                    .change_own_password(manager.session(), &current, &next)
                    .map(|()| {
                        // The backend revokes every session of this account,
                        // this one included — the shell stays open (no auto
                        // sign-out), but nothing else will answer until a
                        // fresh sign-in.
                        "Password changed — every session has been revoked, so sign in again to continue."
                            .to_string()
                    })
                    .map_err(|error| error.to_string());
                (manager, WorkOutcome::governance(result))
            }),
        );
    };

    // Selection / navigation helpers for the pages that reach another screen.
    let on_select_member_project = move |project_id: i64| {
        if member_project() != Some(project_id) {
            member_project.set(Some(project_id));
            members.set(Vec::new());
            members_loaded.set(false);
        }
    };

    let reload_members_page = move || {
        load_projects_now();
        load_pickers_now();
        if let Some(project_id) = member_project() {
            load_members_now(project_id);
        }
    };

    let on_view_user_sessions = move |(user_id, username): (i64, String)| {
        session_user_filter.set(Some((user_id, username)));
        sessions.set(Vec::new());
        sessions_loaded.set(false);
        // The sessions effect re-runs on the flag and fetches the filtered list.
        route.set(Route::Sessions);
    };

    let on_clear_session_filter = move |_| {
        session_user_filter.set(None);
        sessions.set(Vec::new());
        sessions_loaded.set(false);
    };

    // A grant changed in another window must not leave stale buttons on the
    // nav bar. The backend re-checks every request; refresh the UI catalogue
    // on each route change too.
    use_effect(move || {
        let _ = route();
        let Some(manager) = service.read().clone() else {
            return;
        };
        spawn(async move {
            if let Ok(set) = block_perms(manager).await {
                perms.set(set);
            }
        });
    });
    // ---- effects -------------------------------------------------------------------
    // First paint: try the remembered session once, then count admins so a
    // missing credential falls straight through to sign-in/setup. Database and
    // Credential Manager failures remain visible without deleting a valid token.
    let mut restore_attempted = use_signal(|| false);
    use_effect(move || {
        if restore_attempted.replace(true) {
            return;
        }
        let injected = injected_db();
        let path = db_path().clone();
        let key = session_key();
        spawn(async move {
            restoring.set(true);
            let result = match (key, injected.clone()) {
                (Some(key), Some(db)) => resume_with(Some(db), path.clone(), key).await,
                (_, None) => Err("This launcher did not provide an admin database.".into()),
                (None, Some(_)) => {
                    Err("This launcher did not provide a remembered-session store.".into())
                }
            };
            match result {
                Ok(authenticated) => {
                    if let Some(db) = injected {
                        enter_shell(db, authenticated.session);
                    }
                }
                Err(message) => {
                    let remembered = message == core::Error::CredentialNotFound.to_string();
                    probe_now(injected);
                    if !remembered {
                        auth_notice.set(Some(message));
                    }
                }
            }
            restoring.set(false);
        });
    });

    // Entering a page loads its data once; leaving and coming back reuses what
    // is on screen (every stale-able page has a refresh button). Only sign-out
    // clears the loaded flags. Governance fetches are gated on the permission
    // the BACKEND will check anyway: an unpermitted viewer gets the refusal
    // panel, not a toast announcing the refusal that page would have caused.
    use_effect(move || {
        if service.read().is_none() {
            return;
        }
        match route() {
            Route::Audit => {
                if !audit_loaded() {
                    load_audit_now();
                }
                if perms.read().contains(access::AUDIT_VIEW) && !ws_audit_loaded() {
                    load_ws_audit_now();
                }
            }
            Route::Admins if !admins_loaded() => load_admins_now(),
            Route::Backups if !backups_loaded() => load_backups_now(),
            Route::Dashboard if status().is_none() => refresh_now(),
            Route::Members => {
                let can_manage = perms.read().contains(access::MEMBERS_MANAGE);
                if can_manage && !projects_loaded() {
                    load_projects_now();
                }
                if can_manage && !pickers_loaded() {
                    load_pickers_now();
                }
                if can_manage
                    && let Some(project_id) = member_project()
                    && !members_loaded()
                {
                    load_members_now(project_id);
                }
            }
            Route::Roles if perms.read().contains(access::ROLES_MANAGE) && !roles_loaded() => {
                load_roles_now()
            }
            Route::Accounts if perms.read().contains(access::USERS_MANAGE) && !users_loaded() => {
                load_users_now()
            }
            Route::Sessions
                if perms.read().contains(access::USERS_MANAGE) && !sessions_loaded() =>
            {
                load_sessions_now()
            }
            // My account renders from the session and the permission set that
            // are already in hand — nothing to fetch.
            _ => {}
        }
    });

    // ---- render ------------------------------------------------------------------
    // A pure enum check on the db handle — no IO, safe in the UI task. It
    // decides whether the governance pages carry the SQLite-mirror banner.
    let on_sqlite = service
        .read()
        .as_ref()
        .is_some_and(|manager| manager.db().backend() == core::AdminBackend::Sqlite);

    let shell_view = service.read().clone().map(|manager| ShellView {
        granted: perms.read().clone(),
        banner: match status() {
            // The banner is a dashboard fact; a viewer without servers.view
            // gets the refusal page instead and sees no banner at all.
            Some(ref value) if perms.read().contains(access::SERVERS_VIEW) => {
                status_banner(value, manager.config(), health(), route)
            }
            _ => None,
        },
        manager,
    });

    let page_context = shell_view.as_ref().map(|view| PageContext {
        route: route(),
        manager: view.manager.clone(),
        granted: view.granted.clone(),
        status: status(),
        health: health(),
        machine: machine.read().clone(),
        stats: stats.read().clone(),
        busy: busy(),
        backups: backups(),
        backups_loaded: backups_loaded(),
        audit_entries: audit_entries(),
        audit_page: audit_page(),
        audit_loaded: audit_loaded(),
        ws_audit: ws_audit(),
        ws_audit_loaded: ws_audit_loaded(),
        admins: admins(),
        admins_loaded: admins_loaded(),
        admin_roles: admin_roles(),
        grants_editor: grants_editor(),
        projects: projects(),
        projects_loaded: projects_loaded(),
        members: members(),
        member_user_projects: member_user_projects(),
        member_user_projects_loaded: member_user_projects_loaded(),
        pick_users: pick_users(),
        pick_roles: pick_roles(),
        member_project: member_project(),
        members_loaded: members_loaded(),
        pickers_loaded: pickers_loaded(),
        roles: roles(),
        roles_loaded: roles_loaded(),
        sessions: sessions(),
        session_user_filter: session_user_filter(),
        sessions_loaded: sessions_loaded(),
        users: users(),
        users_loaded: users_loaded(),
        my_admin: my_admin(),
        on_sqlite,
        actions: PageActions {
            on_refresh: EventHandler::new(on_refresh),
            on_start: EventHandler::new(on_start),
            on_stop: EventHandler::new(move |_| confirm.set(Some(AppConfirm::StopServer))),
            on_restart: EventHandler::new(move |_| confirm.set(Some(AppConfirm::RestartServer))),
            on_pg_start: EventHandler::new(on_pg_start),
            on_pg_stop: EventHandler::new(on_pg_stop),
            on_save_config: EventHandler::new(on_save_config),
            on_create_backup: EventHandler::new(on_create_backup),
            on_restore_clone: EventHandler::new(on_restore_clone),
            on_verify_backup: EventHandler::new(on_verify_backup),
            on_reload_backups: EventHandler::new(on_reload_backups),
            on_reload_audit: EventHandler::new(on_reload_audit),
            on_search_audit: EventHandler::new(on_search_audit),
            on_reload_ws_audit: EventHandler::new(on_reload_ws_audit),
            on_search_ws: EventHandler::new(on_search_ws),
            on_reload_admins: EventHandler::new(on_reload_admins),
            on_create_admin: EventHandler::new(on_create_admin),
            on_set_admin_active: EventHandler::new(on_set_admin_active),
            on_set_admin_super: EventHandler::new(on_set_admin_super),
            on_edit_admin_display: EventHandler::new(on_edit_admin_display),
            on_reset_admin_password: EventHandler::new(on_reset_admin_password),
            on_unlock_admin: EventHandler::new(on_unlock_admin),
            on_open_grants: EventHandler::new(on_open_grants),
            on_save_grants: EventHandler::new(on_save_grants),
            on_close_grants: EventHandler::new(on_close_grants_handler),
            on_select_member_project: EventHandler::new(on_select_member_project),
            on_select_user_projects: EventHandler::new(load_user_projects_now),
            on_assign_member: EventHandler::new(on_assign_member),
            on_remove_member: EventHandler::new(on_remove_member),
            on_reload_members: EventHandler::new(move |_| reload_members_page()),
            on_reload_roles: EventHandler::new(on_reload_roles),
            on_create_role: EventHandler::new(on_create_role),
            on_update_role: EventHandler::new(on_update_role),
            on_delete_role: EventHandler::new(on_delete_role),
            on_reload_sessions: EventHandler::new(on_reload_sessions),
            on_revoke_app_session: EventHandler::new(on_revoke_app_session),
            on_clear_session_filter: EventHandler::new(on_clear_session_filter),
            on_reload_users: EventHandler::new(on_reload_users),
            on_create_app_user: EventHandler::new(on_create_app_user),
            on_update_app_user: EventHandler::new(on_update_app_user),
            on_reset_app_user_password: EventHandler::new(on_reset_app_user_password),
            on_unlock_app_user: EventHandler::new(on_unlock_app_user),
            on_revoke_app_user_sessions: EventHandler::new(on_revoke_app_user_sessions),
            on_view_user_sessions: EventHandler::new(on_view_user_sessions),
            on_change_own_password: EventHandler::new(on_change_own_password),
        },
    });

    let app_view_context = AppViewContext {
        css: &css,
        shell_view,
        page_context,
        toasts,
        route,
        confirm,
        busy: busy(),
        on_sign_out: EventHandler::new(sign_out),
        on_stop_confirmed: EventHandler::new(on_stop_confirmed),
        on_restart_confirmed: EventHandler::new(on_restart_confirmed),
        db_path,
        admin_count: admin_count(),
        probing: probing(),
        signing_in: signing_in(),
        setting_up: setting_up(),
        username,
        password,
        remember,
        auth_error: auth_error(),
        auth_notice: auth_notice(),
        restoring: restoring(),
        setup_name,
        setup_display,
        setup_password,
        context_path: context_path(),
        on_probe: EventHandler::new(move |_| probe_now(injected_db())),
        on_login: EventHandler::new(on_login),
        on_setup: EventHandler::new(on_setup),
    };
    app_view(app_view_context)
}

// ---------------------------------------------------------------------------
// Auth screen: sign in, or first-run setup when no admin exists yet.
// ---------------------------------------------------------------------------

struct AppViewContext<'a> {
    css: &'a str,
    shell_view: Option<ShellView>,
    page_context: Option<PageContext>,
    toasts: Signal<Vec<ToastItem>>,
    route: Signal<Route>,
    confirm: Signal<Option<AppConfirm>>,
    busy: Option<&'static str>,
    on_sign_out: EventHandler<()>,
    on_stop_confirmed: EventHandler<()>,
    on_restart_confirmed: EventHandler<()>,
    db_path: Signal<PathBuf>,
    admin_count: Option<i64>,
    probing: bool,
    signing_in: bool,
    setting_up: bool,
    username: Signal<String>,
    password: Signal<String>,
    remember: Signal<bool>,
    auth_error: Option<String>,
    auth_notice: Option<String>,
    restoring: bool,
    setup_name: Signal<String>,
    setup_display: Signal<String>,
    setup_password: Signal<String>,
    context_path: Option<PathBuf>,
    on_probe: EventHandler<()>,
    on_login: EventHandler<()>,
    on_setup: EventHandler<()>,
}

/// The shell/auth frame, split from App's state and effects. The route body
/// itself comes from route_pages; this function only owns the frame around it.
fn app_view(view: AppViewContext<'_>) -> Element {
    let css = view.css;
    let shell_view = view.shell_view;
    let page_context = view.page_context;
    let mut toasts = view.toasts;
    let mut route = view.route;
    let mut confirm = view.confirm;
    let busy = view.busy;
    let on_sign_out = view.on_sign_out;
    let on_stop_confirmed = view.on_stop_confirmed;
    let on_restart_confirmed = view.on_restart_confirmed;
    let db_path = view.db_path;
    let admin_count = view.admin_count;
    let probing = view.probing;
    let signing_in = view.signing_in;
    let setting_up = view.setting_up;
    let username = view.username;
    let password = view.password;
    let remember = view.remember;
    let auth_error = view.auth_error;
    let auth_notice = view.auth_notice;
    let restoring = view.restoring;
    let setup_name = view.setup_name;
    let setup_display = view.setup_display;
    let setup_password = view.setup_password;
    let context_path = view.context_path;
    let on_probe = view.on_probe;
    let on_login = view.on_login;
    let on_setup = view.on_setup;
    rsx! {
        // Embedded stylesheet: the manager launcher injects no custom head
        // HTML, so tokens and classes arrive at the root instead.
        style { dangerous_inner_html: "{css}" }

        if let Some(view) = shell_view {
            ToastStack {
                toasts: toasts(),
                on_dismiss: move |id| toasts.write().retain(|toast| toast.id != id),
            }

            Shell {
                brand: "WMS Manager",
                brand_sub: Some("Server administration".into()),
                groups: nav_groups(),
                current: route().id().to_string(),
                on_navigate: move |id: String| {
                    if let Some(next) = Route::from_id(&id) {
                        route.set(next);
                    }
                },
                user_name: view.manager.session().username.clone(),
                user_role: if view.manager.session().is_superadmin {
                    "SuperAdmin".to_string()
                } else {
                    "Admin".to_string()
                },
                collapsible: true,
                banner: view.banner,
                on_sign_out,

                { route_pages(page_context.as_ref().expect("the shell view has a page context")) }
            }

            ConfirmDialog {
                open: confirm().is_some(),
                title: match confirm() {
                    Some(AppConfirm::StopServer) => "Stop the server".into(),
                    Some(AppConfirm::RestartServer) => "Restart the server".into(),
                    None => String::new(),
                },
                message: match confirm() {
                    Some(AppConfirm::StopServer) => "Everyone using the desktop app loses connection until the server is started again. The stop is recorded in the audit log.".into(),
                    Some(AppConfirm::RestartServer) => "The server stops and starts again in the same step. Desktop users see a short outage; the audit log records both halves.".into(),
                    None => String::new(),
                },
                confirm_label: match confirm() {
                    Some(AppConfirm::StopServer) => "Stop server".into(),
                    Some(AppConfirm::RestartServer) => "Restart server".into(),
                    None => String::new(),
                },
                danger: true,
                busy: busy.is_some(),
                on_confirm: move |_| {
                    let which = confirm();
                    confirm.set(None);
                    match which {
                        Some(AppConfirm::StopServer) => on_stop_confirmed.call(()),
                        Some(AppConfirm::RestartServer) => on_restart_confirmed.call(()),
                        None => {}
                    }
                },
                on_cancel: move |_| confirm.set(None),
            }
        } else {
            AuthScreen {
                db_path,
                admin_count,
                probing,
                signing_in,
                setting_up,
                username,
                password,
                remember,
                auth_error,
                auth_notice,
                restoring,
                setup_name,
                setup_display,
                setup_password,
                show_path_card: context_path.is_some(),
                on_probe,
                on_login,
                on_setup,
            }
        }
    }
}

#[component]
fn AuthScreen(
    mut db_path: Signal<PathBuf>,
    admin_count: Option<i64>,
    probing: bool,
    signing_in: bool,
    setting_up: bool,
    mut username: Signal<String>,
    mut password: Signal<String>,
    mut remember: Signal<bool>,
    auth_error: Option<String>,
    auth_notice: Option<String>,
    restoring: bool,
    mut setup_name: Signal<String>,
    mut setup_display: Signal<String>,
    mut setup_password: Signal<String>,
    show_path_card: bool,
    on_probe: EventHandler<()>,
    on_login: EventHandler<()>,
    on_setup: EventHandler<()>,
) -> Element {
    // No admin yet -> the setup card REPLACES the sign-in card: signing in is
    // impossible, and offering a form that can only fail is a lie.
    let needs_setup = admin_count == Some(0);

    rsx! {
        div { class: "auth",
            div { class: "auth-stack",
                if needs_setup {
                    div { class: "auth-card",
                        div { class: "auth-brand",
                            span { class: "logo", style: "cursor: default", "W" }
                            h1 { "First SuperAdmin" }
                        }
                        p { class: "auth-sub",
                            "This manager has no admin account yet. Create the first one; setup locks permanently afterwards."
                        }
                        if let Some(error) = auth_error {
                            div { class: "error", role: "alert", "{error}" }
                        }
                        Field { label: "Username",
                            TextInput {
                                value: "{setup_name}",
                                aria_label: Some("Username".into()),
                                oninput: move |value| setup_name.set(value),
                            }
                        }
                        Field {
                            label: "Display name",
                            hint: Some("Shown in the audit log. Empty means \"Administrator\".".into()),
                            TextInput {
                                value: "{setup_display}",
                                aria_label: Some("Display name".into()),
                                oninput: move |value| setup_display.set(value),
                            }
                        }
                        Field {
                            label: "Password",
                            hint: Some("At least 8 characters.".into()),
                            TextInput {
                                value: "{setup_password}",


                    password: true,
                                aria_label: Some("Password".into()),
                                oninput: move |value| setup_password.set(value),
                            }
                        }
                        button {
                            class: "btn primary block",
                            r#type: "button",
                            disabled: setting_up,
                            onclick: move |_| on_setup.call(()),
                            if setting_up { "Creating…" } else { "Create the first SuperAdmin" }
                        }
                    }
                } else {
                    div { class: "auth-card",
                        div { class: "auth-brand",
                            span { class: "logo", style: "cursor: default", "W" }
                            h1 { "WMS Manager" }
                        }
                        p { class: "auth-sub",
                            "Independent administration for the WMS server: process control, settings, backups and the audit trail."
                        }
                        if let Some(error) = auth_error {
                            div { class: "error", role: "alert", "{error}" }
                        }
                        if let Some(notice) = auth_notice {
                            div { class: "notice", role: "status", "{notice}" }
                        }
                        form {
                            onsubmit: move |event| {
                                event.prevent_default();
                                on_login.call(());
                            },
                            div { class: "field",
                                span { class: "field-label", "Username" }
                                TextInput {
                                    value: "{username}",
                                    aria_label: Some("Username".into()),
                                    autocomplete: Some("username".into()),
                                    oninput: move |value| username.set(value),
                                }
                            }
                            div { class: "field",
                                span { class: "field-label", "Password" }
                                TextInput {
                                    value: "{password}",
                                    password: true,
                                    aria_label: Some("Password".into()),
                                    autocomplete: Some("current-password".into()),
                                    oninput: move |value| password.set(value),
                                }
                            }
                            Checkbox {
                                label: "Remember this device".to_string(),
                                checked: remember(),
                                onchange: move |checked| remember.set(checked),
                            }
                            p { class: "field-hint",
                                "Uses the configured session lifetime (up to 30 days by default) and stores only an opaque token in Windows Credential Manager for this Windows sign-in."
                            }
                            button {
                                class: "btn primary block",
                                r#type: "submit",
                                disabled: signing_in || restoring,
                                if signing_in { "Signing in…" }
                                else if restoring { "Checking remembered session…" }
                                else { "Sign in" }
                            }
                        }
                    }
                }

                if show_path_card {
                    div { class: "auth-card",
                        Field {
                            label: "Manager data directory".to_string(),
                            hint: Some("Holds admin.db in SQLite rollback mode plus manager.json and backups. With PostgreSQL selected, accounts live in the shared admin_* tables. Changing it re-checks the directory.".into()),
                            TextInput {
                                value: "{db_path.read().display()}",
                                mono: true,
                                aria_label: Some("Manager data directory".into()),
                                oninput: move |value| db_path.set(PathBuf::from(value)),
                            }
                        }
                        div { class: "stat-n",
                            if probing {
                                Spinner {}
                                span { "Checking…" }
                            } else {
                                // A `match` inside rsx is parsed as RAW Rust,
                                // so its arms must be whole expressions —
                                // bare elements only work inside if-chains.
                                match admin_count {
                                    Some(count) => rsx! {
                                        span { "{count} admin account(s) registered" }
                                    },
                                    None => rsx! {
                                        span { "Not checked yet" }
                                    },
                                }
                            }
                            button {
                                class: "btn ghost sm",
                                r#type: "button",
                                disabled: probing,
                                onclick: move |_| on_probe.call(()),
                                "Re-check"
                            }
                        }
                    }
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Dashboard: the four facts, and the process controls.
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Settings: a typed form, never a JSON textarea.
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq)]
struct SettingsDraft {
    executable: String,
    working_directory: String,
    extra_args: String,
    api_url: String,
    health_timeout_ms: String,
    log_path: String,
    service_name: String,
    pg_dump: String,
    pg_restore: String,
    psql: String,
    db_host: String,
    db_port: String,
    db_user: String,
    db_name: String,
    db_data_directory: String,
    backup_directory: String,
    allow_production: bool,
    session_days: String,
    remember_days: String,
    bind_address: String,
    admin_port: String,
}

impl SettingsDraft {
    fn from_config(config: &ManagerConfig) -> Self {
        Self {
            executable: config.server.executable.to_string_lossy().into_owned(),
            working_directory: config
                .server
                .working_directory
                .as_ref()
                .map(|path| path.to_string_lossy().into_owned())
                .unwrap_or_default(),
            extra_args: config.server.extra_args.join(" "),
            api_url: config.server.api_url.clone(),
            health_timeout_ms: config.server.health_timeout_ms.to_string(),
            log_path: config.server.log_path.to_string_lossy().into_owned(),
            service_name: config.postgres.service_name.clone(),
            pg_dump: config.postgres.pg_dump_path.to_string_lossy().into_owned(),
            pg_restore: config
                .postgres
                .pg_restore_path
                .to_string_lossy()
                .into_owned(),
            psql: config.postgres.psql_path.to_string_lossy().into_owned(),
            db_host: config.postgres.host.clone(),
            db_port: config.postgres.port.to_string(),
            db_user: config.postgres.username.clone(),
            db_name: config.postgres.database.clone(),
            db_data_directory: config
                .postgres
                .data_directory
                .as_ref()
                .map(|path| path.to_string_lossy().into_owned())
                .unwrap_or_default(),
            backup_directory: config.backup.directory.to_string_lossy().into_owned(),
            allow_production: config.backup.allow_production_backup,
            session_days: config.security.session_days.to_string(),
            remember_days: config.security.remember_session_days.to_string(),
            bind_address: config.security.bind_address.clone(),
            admin_port: config.security.admin_port.to_string(),
        }
    }
}

/// Write one field of the draft under the signal's write guard.
fn edit_draft(mut draft: Signal<SettingsDraft>, edit: impl FnOnce(&mut SettingsDraft)) {
    let mut guard = draft.write();
    edit(&mut guard);
}

/// One row of the settings form: the label, the mono flag when the value is a
/// path or URL, and the write-back. A helper rather than twenty near-identical
/// Field blocks, so no row drifts.
#[component]
fn SettingsInput(
    label: &'static str,
    value: String,
    hint: Option<&'static str>,
    on_change: EventHandler<String>,
    #[props(default = false)] mono: bool,
    #[props(default = false)] password: bool,
) -> Element {
    rsx! {
        Field {
            label: label.to_string(),
            hint: hint.map(str::to_string),
            TextInput {
                value: "{value}",
                mono,
                password,
                aria_label: Some(label.to_string()),
                oninput: move |next| on_change.call(next),
            }
        }
    }
}

/// Draft -> typed config. Parse errors name the FIELD, because "invalid
/// configuration" next to twenty fields tells nobody anything.
fn build_config(draft: &SettingsDraft, current: &ManagerConfig) -> Result<ManagerConfig, String> {
    fn trimmed(value: &str) -> String {
        value.trim().to_string()
    }

    fn optional_path(value: &str) -> Option<PathBuf> {
        let trimmed = value.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(PathBuf::from(trimmed))
        }
    }

    fn parse_number(value: &str, field: &str, min: i64, max: i64) -> Result<i64, String> {
        let parsed = value
            .trim()
            .parse::<i64>()
            .map_err(|_| format!("{field} must be a whole number."))?;
        if (min..=max).contains(&parsed) {
            Ok(parsed)
        } else {
            Err(format!("{field} must be between {min} and {max}."))
        }
    }

    let health_timeout_ms = parse_number(&draft.health_timeout_ms, "Health timeout", 500, 30_000)?;
    let db_port = parse_number(&draft.db_port, "Port", 1, 65_535)?;
    let session_days = parse_number(&draft.session_days, "Session days", 1, 90)?;
    let remember_days = parse_number(&draft.remember_days, "Remember-me days", 1, 90)?;
    let admin_port = parse_number(&draft.admin_port, "Panel port", 1, 65_535)?;

    let config = ManagerConfig {
        version: current.version,
        server: ServerConfig {
            executable: PathBuf::from(trimmed(&draft.executable)),
            working_directory: optional_path(&draft.working_directory),
            // The same allow-list the panel backend enforces on save. Quoted
            // values stay one argv item, and --migrate/--create-admin/--password
            // are refused before a process can be launched with them.
            extra_args: parse_extra_args(&draft.extra_args)
                .map_err(|error| format!("ExtraArgs: {error}"))?,
            api_url: trimmed(&draft.api_url),
            health_timeout_ms: health_timeout_ms as u64,
            log_path: PathBuf::from(trimmed(&draft.log_path)),
            // auto_start is serialization-only (the manager never starts a
            // server on its own); keeping the field but not the control
            // avoids a checkbox that would do nothing.
            auto_start: current.server.auto_start,
        },
        postgres: PostgresConfig {
            service_name: trimmed(&draft.service_name),
            pg_dump_path: PathBuf::from(trimmed(&draft.pg_dump)),
            pg_restore_path: PathBuf::from(trimmed(&draft.pg_restore)),
            psql_path: PathBuf::from(trimmed(&draft.psql)),
            host: trimmed(&draft.db_host),
            port: db_port as u16,
            username: trimmed(&draft.db_user),
            database: trimmed(&draft.db_name),
            data_directory: optional_path(&draft.db_data_directory),
        },
        backup: BackupConfig {
            directory: PathBuf::from(trimmed(&draft.backup_directory)),
            allow_production_backup: draft.allow_production,
        },
        security: SecurityConfig {
            session_days,
            remember_session_days: remember_days,
            bind_address: trimmed(&draft.bind_address),
            admin_port: admin_port as u16,
        },
    };

    // The same validation the service will run on save, with the same PGDATA
    // guard — failing here keeps the error next to the form instead of in a
    // toast after the round trip.
    validate_config(&config, config.postgres.data_directory.as_deref())
        .map_err(|error| error.to_string())?;
    Ok(config)
}

// ---------------------------------------------------------------------------
// Backups: create, history, verify, restore-into-clone.
// ---------------------------------------------------------------------------

#[derive(Clone, PartialEq)]
enum BackupConfirm {
    ProductionBackup { database: String },
    Restore { backup: String, target: String },
}

// ---------------------------------------------------------------------------
// Audit log.
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Admin accounts: list, create, activate/deactivate, grant/revoke SuperAdmin.
// ---------------------------------------------------------------------------

#[derive(Clone, PartialEq)]
enum AdminConfirm {
    Deactivate { user: core::AdminUser },
    RevokeSuper { user: core::AdminUser },
    GrantSuper { user: core::AdminUser },
}

// ---------------------------------------------------------------------------
// Governance pages: members, project roles, app accounts, live sessions and
// the signed-in manager's own account. These screens read and write the
// WMS APPLICATION store through AdminDb's workspace methods; the manager
// admin accounts above them are a different world (admin_user, never mixed).
// ---------------------------------------------------------------------------

/// The exact words every SQLite-backed governance page carries. One constant,
/// because four pages repeating it verbatim is four chances to drift.
const SQLITE_MIRROR_TEXT: &str =
    "Local SQLite mirror — changes do not affect the live application database.";

/// How many permission keys the catalogue offers — the denominator the roles
/// screen counts against. A const, not a method call in markup, so the number
/// is visible to anyone reading the dialog hint.
const ALL_KEYS_LEN: usize = ALL_KEYS.len();

// ---------------------------------------------------------------------------
// Permission catalogue labels — ported from
// src/WMS.Admin/Security/ProjectPermGroups.cs so both panels speak the same
// words. The KEY is what code reads (English); the LABEL is what an operator
// reads (Vietnamese). An unknown key falls back to itself rather than lying.
// ---------------------------------------------------------------------------

fn permission_label(key: &str) -> &str {
    match key {
        "project.view" => "Xem thông tin dự án",
        "project.edit" => "Sửa cấu hình dự án (tên, tiền mã, bộ cột…)",
        "drawing.view" => "Xem bản vẽ",
        "drawing.edit" => "Thêm / sửa / xoá bản vẽ",
        "material.view" => "Xem vật tư (mẻ thép)",
        "material.edit" => "Thêm / sửa / xoá vật tư",
        "weldmap.view" => "Xem weld map & lô nhập",
        "weldmap.edit" => "Sửa dữ liệu weld map",
        "weldmap.import" => "Nhập workbook weld map",
        "production.view" => "Xem pipeline sản xuất & xuất báo cáo",
        "production.edit" => "Ghi kết quả bước (Cutting → … → NDT)",
        "quality.view" => "Xem kết quả chất lượng",
        "quality.edit" => "Ghi kết quả NDE",
        "quality.approve" => "Phê duyệt chất lượng",
        "wps.view" => "Xem WPS",
        "wps.edit" => "Thêm / sửa WPS",
        "people.view" => "Xem người & chứng chỉ",
        "people.edit" => "Sửa người & chứng chỉ",
        "task.view" => "Xem công việc",
        "task.edit" => "Giao / cập nhật công việc",
        "export.run" => "Xuất báo cáo / sổ hàn",
        _ => key,
    }
}

/// Display groups mirror the .NET panel's ordering; ALL_KEYS is already laid
/// out so each prefix appears once, contiguously, in the same order.
fn permission_group(key: &str) -> &'static str {
    match group_of(key) {
        "project" => "Dự án",
        "drawing" => "Bản vẽ",
        "material" => "Vật tư",
        "weldmap" => "Weld map",
        "production" => "Sản xuất (pipeline mối hàn)",
        "quality" => "Chất lượng (NDE)",
        "wps" => "WPS",
        "people" => "Nhân sự",
        "task" => "Công việc",
        "export" => "Xuất file",
        _ => "Khác",
    }
}

fn perm_groups() -> Vec<(&'static str, Vec<&'static str>)> {
    let mut groups: Vec<(&'static str, Vec<&'static str>)> = Vec::new();
    for key in ALL_KEYS {
        match groups
            .iter_mut()
            .find(|(name, _)| *name == permission_group(key))
        {
            Some((_, keys)) => keys.push(key),
            None => groups.push((permission_group(key), vec![key])),
        }
    }
    groups
}

/// The checkbox line for one key. Reserved keys keep their catalogue slot for
/// migration continuity, but the label must not promise a fence the server
/// does not enforce — so it says "planned, no endpoint yet".
fn permission_checkbox_label(key: &str) -> String {
    if is_reserved(key) {
        format!("{} — dự kiến, chưa có endpoint", permission_label(key))
    } else {
        permission_label(key).to_string()
    }
}

// ---------------------------------------------------------------------------
// Members
// ---------------------------------------------------------------------------

/// The remove confirmation payload. Captured at button-press time so the
/// dialog names the exact person and project — and so the project id travels
/// with the confirm, because a Membership row does not carry its project.
#[derive(Clone, PartialEq)]
struct MemberRemove {
    user_id: i64,
    username: String,
    project_id: i64,
    project_code: String,
}

// ---------------------------------------------------------------------------
// Roles
// ---------------------------------------------------------------------------

/// One dialog's worth of role editing. `id` None means create; `is_system`
/// rides along so the dialog can say why delete is unavailable for seed roles.
#[derive(Clone, Debug, PartialEq)]
struct RoleDraft {
    id: Option<i64>,
    name: String,
    description: String,
    is_active: bool,
    is_system: bool,
    keys: BTreeSet<String>,
}

/// The delete confirmation payload.
#[derive(Clone, PartialEq)]
struct RoleConfirm {
    id: i64,
    name: String,
}

// ---------------------------------------------------------------------------
// App accounts (app_user) — the application's own sign-in accounts. A
// DIFFERENT store from the manager admins above: creating one here never
// grants manager access, and deactivating one never touches this window.
// ---------------------------------------------------------------------------

/// What the edit dialog's Save became a confirm for: deactivating an account
/// or demoting an Admin both bite immediately, so the dialog names the bite.
#[derive(Clone, PartialEq)]
struct UserEditConfirm {
    id: i64,
    username: String,
    display_name: String,
    role: AppRole,
    is_active: bool,
    deactivate: bool,
    demote: bool,
}

/// The reset-password confirm payload. The password is typed once and carried
/// only through these two fields; the dialog's input clears the moment the
/// first submit runs, so no secret lingers behind the confirmation.
#[derive(Clone, PartialEq)]
struct UserResetConfirm {
    id: i64,
    username: String,
    password: String,
}

// ---------------------------------------------------------------------------
// Live application sessions
// ---------------------------------------------------------------------------

/// The revoke confirmation payload. Only id and words — the token behind a
/// session is never held anywhere in this window, let alone shown.
#[derive(Clone, PartialEq)]
struct SessionRevoke {
    id: i64,
    username: String,
    device: String,
}

// ---------------------------------------------------------------------------
// My account — the signed-in manager's own session. No manager permission is
// required: a valid session is enough, exactly like the backend rule.
// ---------------------------------------------------------------------------

fn panel_permission_group(key: &str) -> &'static str {
    match key.split('.').next().unwrap_or_default() {
        "dashboard" => "Tổng quan",
        "servers" => "Máy chủ",
        "members" | "roles" | "users" | "admins" | "sessions" => "Quản trị",
        "audit" => "Nhật ký",
        "backup" => "Sao lưu",
        "settings" => "Cấu hình",
        _ => "Khác",
    }
}

fn panel_perm_groups() -> Vec<(&'static str, Vec<&'static str>)> {
    let mut groups: Vec<(&'static str, Vec<&'static str>)> = Vec::new();
    for key in access::ALL_PERMISSIONS.iter() {
        let group = panel_permission_group(key);
        if let Some(entry) = groups.iter_mut().find(|entry| entry.0 == group) {
            entry.1.push(key);
        } else {
            groups.push((group, vec![key]));
        }
    }
    groups
}

fn panel_permission_label(key: &str) -> &'static str {
    match key {
        "servers.view" => "Xem máy chủ",
        "servers.control" => "Điều khiển máy chủ",
        "admins.manage" => "Quản lý tài khoản quản trị",
        "roles.manage" => "Quản lý vai trò dự án",
        "members.manage" => "Quản lý thành viên dự án",
        "users.manage" => "Quản lý tài khoản app (operator)",
        "settings.view" => "Xem cấu hình",
        "settings.update" => "Sửa cấu hình",
        "backup.manage" => "Sao lưu và khôi phục",
        "audit.view" => "Xem nhật ký",
        "dashboard.view" => "Xem bảng điều khiển",
        "sessions.view" => "Xem phiên đăng nhập",
        _ => "Quyền không xác định",
    }
}
