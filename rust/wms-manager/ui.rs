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
                    if member_project().is_none() {
                        if let Some(first) = list.first() {
                            member_project.set(Some(first.id));
                            members.set(Vec::new());
                            members_loaded.set(false);
                        }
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
            if outcome.refresh_status {
                if let Some(manager) = follow_up.clone() {
                    match block_status(manager.clone()).await {
                        Ok(value) => status.set(Some(value)),
                        Err(message) => push_toast(message, true),
                    }
                    health.set(Some(block_health(manager.config().clone()).await));
                }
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
            if outcome.reload_members {
                if let Some(project_id) = member_project() {
                    load_members_now(project_id);
                }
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

    let mut on_stop_confirmed = move |_| {
        run(
            "stop",
            Box::new(|mut manager: ManagerService| {
                let result = manager.stop_server().map_err(|error| error.to_string());
                (manager, WorkOutcome::from_result(result))
            }),
        );
    };

    let mut on_restart_confirmed = move |_| {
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
                if can_manage {
                    if let Some(project_id) = member_project() {
                        if !members_loaded() {
                            load_members_now(project_id);
                        }
                    }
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
                on_sign_out: sign_out,

                match route() {
                    Route::Dashboard => rsx! {
                        DashboardPage {
                            status: status(),
                            config: view.manager.config().clone(),
                            health: health(),
                            machine: machine.read().clone(),
                            stats: stats.read().clone(),
                            can_view: view.granted.contains(access::DASHBOARD_VIEW),
                            can_control: view.granted.contains(access::SERVERS_CONTROL),
                            busy: busy(),
                            on_refresh,
                            on_start,
                            on_stop: move |_| confirm.set(Some(AppConfirm::StopServer)),
                            on_restart: move |_| confirm.set(Some(AppConfirm::RestartServer)),
                            on_pg_start,
                            on_pg_stop,
                        }
                    },
                    Route::Settings => rsx! {
                        SettingsPage {
                            config: view.manager.config().clone(),
                            can_update: view.granted.contains(access::SETTINGS_UPDATE),
                            busy: busy(),
                            on_save: on_save_config,
                        }
                    },
                    Route::Backups => rsx! {
                        BackupsPage {
                            config: view.manager.config().clone(),
                            history: backups(),
                            loaded: backups_loaded(),
                            can_manage: view.granted.contains(access::BACKUP_MANAGE),
                            busy: busy(),
                            on_create: on_create_backup,
                            on_restore: on_restore_clone,
                            on_verify: on_verify_backup,
                            on_reload: on_reload_backups,
                        }
                    },
                    Route::Audit => rsx! {
                        AuditPage {
                            entries: audit_entries(),
                            audit_page: audit_page(),
                            loaded: audit_loaded(),
                            on_search_audit,
                            can_view: view.granted.contains(access::AUDIT_VIEW),
                            on_reload: on_reload_audit,
                            is_sqlite: on_sqlite,
                            ws_page: ws_audit(),
                            ws_loaded: ws_audit_loaded(),
                            on_reload_ws: on_reload_ws_audit,
                            on_search_ws,
                        }
                    },
                    Route::Admins => rsx! {
                        AdminsPage {
                            admins: admins(),
                            loaded: admins_loaded(),
                            can_manage: view.granted.contains(access::ADMINS_MANAGE),
                            self_user_id: view.manager.session().user_id,
                            busy: busy(),
                            on_reload: on_reload_admins,
                            on_create: on_create_admin,
                            on_set_active: on_set_admin_active,
                            on_set_super: on_set_admin_super,
                            on_edit_display: on_edit_admin_display,
                            on_reset_password: on_reset_admin_password,
                            on_unlock: on_unlock_admin,
                            roles: admin_roles(),
                            grants_editor: grants_editor(),
                            on_open_grants,
                            on_save_grants,
                            on_close_grants: on_close_grants_handler,
                        }
                    },
                    Route::Members => rsx! {
                        MembersPage {
                            is_sqlite: on_sqlite,
                            can_manage: view.granted.contains(access::MEMBERS_MANAGE),
                            projects: projects(),
                            members: members(),
                            user_projects: member_user_projects(),
                            user_projects_loaded: member_user_projects_loaded(),
                            pick_users: pick_users(),
                            pick_roles: pick_roles(),
                            selected: member_project(),
                            loaded: projects_loaded(),
                            members_loaded: members_loaded(),
                            pickers_loaded: pickers_loaded(),
                            busy: busy(),
                            on_select: on_select_member_project,
                            on_select_user: load_user_projects_now,
                            on_assign: on_assign_member,
                            on_remove: on_remove_member,
                            on_reload: move |_| reload_members_page(),
                        }
                    },
                    Route::Roles => rsx! {
                        RolesPage {
                            is_sqlite: on_sqlite,
                            can_manage: view.granted.contains(access::ROLES_MANAGE),
                            roles: roles(),
                            loaded: roles_loaded(),
                            busy: busy(),
                            on_reload: on_reload_roles,
                            on_create: on_create_role,
                            on_update: on_update_role,
                            on_delete: on_delete_role,
                        }
                    },
                    Route::Sessions => rsx! {
                        SessionsPage {
                            is_sqlite: on_sqlite,
                            has_sessions_view: view.granted.contains(access::SESSIONS_VIEW),
                            has_users_manage: view.granted.contains(access::USERS_MANAGE),
                            sessions: sessions(),
                            filter_name: session_user_filter().map(|(_, name)| name),
                            loaded: sessions_loaded(),
                            busy: busy(),
                            on_reload: on_reload_sessions,
                            on_revoke: on_revoke_app_session,
                            on_clear_filter: on_clear_session_filter,
                        }
                    },
                    Route::Accounts => rsx! {
                        AccountsPage {
                            is_sqlite: on_sqlite,
                            can_manage: view.granted.contains(access::USERS_MANAGE),
                            users: users(),
                            loaded: users_loaded(),
                            busy: busy(),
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
                            username: view.manager.session().username.clone(),
                            role_label: if view.manager.session().is_superadmin {
                                "SuperAdmin".to_string()
                            } else {
                                "Admin".to_string()
                            },
                            expires_at: view.manager.session().expires_at,
                            display_name: my_admin().map(|user| user.display_name),
                            last_login: my_admin().and_then(|user| user.last_login_at),
                            perms: view.granted.clone(),
                            busy: busy(),
                            on_change_password: on_change_own_password,
                        }
                    },
                }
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
                busy: busy().is_some(),
                on_confirm: move |_| {
                    let which = confirm();
                    confirm.set(None);
                    match which {
                        Some(AppConfirm::StopServer) => on_stop_confirmed(()),
                        Some(AppConfirm::RestartServer) => on_restart_confirmed(()),
                        None => {}
                    }
                },
                on_cancel: move |_| confirm.set(None),
            }
        } else {
            AuthScreen {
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
                show_path_card: context_path().is_some(),
                on_probe: move |_| probe_now(injected_db()),
                on_login,
                on_setup,
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Auth screen: sign in, or first-run setup when no admin exists yet.
// ---------------------------------------------------------------------------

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

#[component]
fn DashboardPage(
    status: Option<core::StatusOutput>,
    config: ManagerConfig,
    health: Option<(bool, Option<u128>)>,
    machine: Option<MachineHealth>,
    stats: Option<core::DashboardStats>,
    can_view: bool,
    can_control: bool,
    busy: Option<&'static str>,
    on_refresh: EventHandler<()>,
    on_start: EventHandler<()>,
    on_stop: EventHandler<()>,
    on_restart: EventHandler<()>,
    on_pg_start: EventHandler<()>,
    on_pg_stop: EventHandler<()>,
) -> Element {
    if !can_view {
        return rsx! {
            PageHead {
                title: "Dashboard",
                sub: Some("Server status and controls".into()),
            }
            Forbidden {
                title: "This screen needs the dashboard.view permission.",
                detail: Some(
                    "Your manager roles do not grant it; ask a SuperAdmin to assign it.".into(),
                ),
            }
        };
    }

    // The meta lines are plain strings: rsx children interpolate identifiers,
    // not format argument lists.
    let health_timeout_text = format!("{} ms", config.server.health_timeout_ms);
    let pg_status = status.as_ref().map(|value| value.postgres.clone());
    let unavailable_text = stats
        .as_ref()
        .map(|dashboard| dashboard.unavailable.join(", "))
        .unwrap_or_default();
    let memory_percent = machine.as_ref().and_then(|health| {
        match (health.memory_used_bytes, health.memory_total_bytes) {
            (Some(used), Some(total)) if total > 0 => Some(100.0 * used as f64 / total as f64),
            _ => None,
        }
    });
    let db_text = format!(
        "{}:{}/{} — as user {}",
        config.postgres.host,
        config.postgres.port,
        config.postgres.database,
        config.postgres.username
    );

    let Some(value) = status else {
        return rsx! {
            PageHead {
                title: "Dashboard",
                sub: Some("Server status and controls".into()),
                button { class: "btn", disabled: true, "Loading…" }
            }
            Skeleton { rows: 4 }
        };
    };

    // The four facts. Numbers stay ordinary ink; the state lives in the pill
    // (AGENTS: stat numbers are never coloured by state).
    let (process_value, process_pill, process_note) = if value.process_alive && value.process_owned
    {
        let pid = value.process.as_ref().map(|state| state.pid);
        (
            "Running".to_string(),
            Some((PillTone::Ok, "Owned".to_string())),
            match pid {
                Some(pid) => format!("PID {pid} — lives with this window"),
                None => "Owned by this manager".to_string(),
            },
        )
    } else if value.process_alive {
        (
            "Running".to_string(),
            Some((PillTone::Warn, "Foreign".to_string())),
            "A process is alive but was not started by this manager".to_string(),
        )
    } else if value.process.is_some() {
        (
            "Stopped".to_string(),
            None,
            format!(
                "Recorded PID {} is gone",
                value.process.as_ref().map(|state| state.pid).unwrap_or(0)
            ),
        )
    } else {
        (
            "Not started".to_string(),
            None,
            "No process recorded".to_string(),
        )
    };

    let (api_value, api_pill, api_note) = match health {
        None => (
            "—".to_string(),
            None,
            format!("Probing {}", config.server.api_url),
        ),
        Some((true, Some(ms))) => (
            "Up".to_string(),
            Some((PillTone::Ok, "Healthy".to_string())),
            format!("{} · {ms} ms", config.server.api_url),
        ),
        Some((true, None)) => (
            "Up".to_string(),
            Some((PillTone::Ok, "Healthy".to_string())),
            config.server.api_url.clone(),
        ),
        Some((false, _)) => (
            "Down".to_string(),
            Some((PillTone::Bad, "No answer".to_string())),
            format!("{} does not answer /healthz", config.server.api_url),
        ),
    };

    let (pg_value, pg_pill, pg_note) = if !value.postgres.exists {
        (
            "Missing".to_string(),
            Some((PillTone::Bad, "Not installed".to_string())),
            format!(
                "Service \"{}\" does not exist on this machine",
                value.postgres.name
            ),
        )
    } else if value.postgres.running {
        (
            "Running".to_string(),
            Some((PillTone::Ok, "Service up".to_string())),
            value.postgres.name.clone(),
        )
    } else {
        (
            "Stopped".to_string(),
            Some((PillTone::Warn, "Service down".to_string())),
            value.postgres.name.clone(),
        )
    };

    let (cfg_value, cfg_pill, cfg_note) = if value.config_valid && value.executable_found {
        (
            "Valid".to_string(),
            Some((PillTone::Ok, "Ready".to_string())),
            format!("v{}", config.version),
        )
    } else if !value.executable_found {
        (
            "Incomplete".to_string(),
            Some((PillTone::Warn, "Executable missing".to_string())),
            "Set the server path in Settings".to_string(),
        )
    } else {
        (
            "Invalid".to_string(),
            Some((PillTone::Bad, "Rejected".to_string())),
            "Open Settings to fix it".to_string(),
        )
    };

    let process_line = value.process.as_ref().map(|state| {
        format!(
            "PID {} started {}",
            state.pid,
            fmt_unix(state.started_at_unix)
        )
    });

    rsx! {
        PageHead {
            title: "Dashboard",
            sub: Some("Server status and controls".into()),
            button {
                class: "btn",
                disabled: busy.is_some(),
                onclick: move |_| on_refresh.call(()),
                "Refresh"
            }
        }

        div { class: "stats",
            StatCard { label: "Server process", value: process_value, pill: process_pill, note: Some(process_note) }
            StatCard { label: "API health".to_string(), value: api_value, pill: api_pill, note: Some(api_note) }
            StatCard { label: "PostgreSQL".to_string(), value: pg_value, pill: pg_pill, note: Some(pg_note) }
            StatCard { label: "Configuration".to_string(), value: cfg_value, pill: cfg_pill, note: Some(cfg_note) }
        }

        div { class: "stats",
            if let Some(ref health) = machine {
                StatCard {
                    label: "CPU".to_string(),
                    value: health.cpu_percent.map(|value| format!("{value:.1}%")).unwrap_or_else(|| "—".into()),
                    pill: None,
                    note: Some("Two samples, 300 ms apart".into()),
                }
                StatCard {
                    label: "Memory".to_string(),
                    value: match (health.memory_used_bytes, health.memory_total_bytes) {
                        (Some(used), Some(total)) => format!("{:.1} / {:.1} GiB", wms_core::manager::gib(used), wms_core::manager::gib(total)),
                        _ => "—".into(),
                    },
                    pill: None,
                    note: Some("Physical memory".into()),
                }
                StatCard {
                    label: "Fixed drives".to_string(),
                    value: health.disks.len().to_string(),
                    pill: None,
                    note: health.disks.first().map(|disk| format!("{}: {:.1}% used", disk.name, disk.percent)),
                }
                div { class: "meter-grid",
                MeterBar { label: "CPU".to_string(), value: health.cpu_percent, hint: None }
                MeterBar { label: "RAM".to_string(), value: memory_percent, hint: match (health.memory_used_bytes, health.memory_total_bytes) {
                    (Some(used), Some(total)) => Some(format!("{:.1} / {:.1} GiB", wms_core::manager::gib(used), wms_core::manager::gib(total))),
                    _ => None,
                } }
                for disk in health.disks.iter() {
                    MeterBar { label: disk.name.clone(), value: Some(disk.percent), hint: Some(format!("{:.1} / {:.1} GiB", wms_core::manager::gib(disk.used_bytes), wms_core::manager::gib(disk.total_bytes))) }
                }
                if !health.administrator { p { class: "muted small", "Chạy không có quyền Administrator: không thể điều khiển dịch vụ." } }
                }
            }
        }

        if let Some(ref dashboard) = stats {
            div { class: "stats",
                StatCard { label: "Projects".to_string(), value: dashboard.projects.map(|n| n.to_string()).unwrap_or_else(|| "—".into()), pill: None, note: None }
                StatCard { label: "Members".to_string(), value: dashboard.members.map(|n| n.to_string()).unwrap_or_else(|| "—".into()), pill: None, note: None }
                StatCard { label: "App accounts".to_string(), value: dashboard.app_users.map(|n| n.to_string()).unwrap_or_else(|| "—".into()), pill: None, note: dashboard.active_users.map(|n| format!("{n} active")).or(Some("Company-wide".into())) }
                StatCard { label: "Welders".to_string(), value: dashboard.welders.map(|n| n.to_string()).unwrap_or_else(|| "—".into()), pill: None, note: Some("Company-wide".into()) }
                StatCard { label: "Items".to_string(), value: dashboard.items.map(|n| n.to_string()).unwrap_or_else(|| "—".into()), pill: None, note: None }
                StatCard { label: "Welds".to_string(), value: dashboard.welds.map(|n| n.to_string()).unwrap_or_else(|| "—".into()), pill: None, note: None }
                StatCard { label: "Drawings".to_string(), value: dashboard.drawings.map(|n| n.to_string()).unwrap_or_else(|| "—".into()), pill: None, note: None }
                StatCard { label: "NDT".to_string(), value: dashboard.ndt.map(|n| n.to_string()).unwrap_or_else(|| "—".into()), pill: None, note: None }
                StatCard { label: "Open NDT punch".to_string(), value: dashboard.open_punch.map(|n| n.to_string()).unwrap_or_else(|| "—".into()), pill: None, note: None }
            }
            if !dashboard.unavailable.is_empty() {
                p { class: "alert alert-warn", "Không đọc được: {unavailable_text}" }
            }
            div { class: "grid3",
                Card { title: "Ghi nhận hoạt động".to_string(), hint: Some("14 ngày qua".into()),
                    TrendChart { label: "Audit".to_string(), points: dashboard.audit_series.iter().map(|point| (point.day.format("%d/%m").to_string(), point.count)).collect(), error: None }
                }
                Card { title: "Mối hàn".to_string(), hint: Some("14 ngày qua".into()),
                    TrendChart { label: "Welds".to_string(), points: dashboard.weld_series.iter().map(|point| (point.day.format("%d/%m").to_string(), point.count)).collect(), error: None }
                }
                Card { title: "Đăng nhập app".to_string(), hint: Some("14 ngày qua".into()),
                    TrendChart { label: "Sign-ins".to_string(), points: dashboard.sign_in_series.iter().map(|point| (point.day.format("%d/%m").to_string(), point.count)).collect(), error: None }
                }
            }
            div { class: "grid2",
                Card { title: "Dự án đang sử dụng".to_string(), flush: true,
                    if dashboard.active_projects.is_empty() {
                        p { class: "muted", "Chưa có mối hàn nào 14 ngày qua." }
                    } else {
                        Table {
                            columns: vec!["Dự án".to_string(), "Tên".to_string(), "Mối hàn".to_string()],
                            rows: dashboard.active_projects.iter().map(|project| Row::new(&project.code, vec![Cell::mono(&project.code), Cell::text(&project.name), Cell::num(project.welds.to_string())])).collect(),
                        }
                    }
                }
                Card { title: "Đăng nhập thất bại gần đây".to_string(), flush: true,
                    if dashboard.failed_sign_ins.is_empty() {
                        p { class: "muted", "Không có lần thử nào thất bại được ghi nhận." }
                    } else {
                        Table {
                            columns: vec!["Ai".to_string(), "Vì sao".to_string(), "Lúc".to_string()],
                            rows: dashboard.failed_sign_ins.iter().map(|entry| Row::new(format!("{}-{}", entry.who, entry.at), vec![Cell::mono(&entry.who), Cell::text(&entry.reason), Cell::text(entry.at.format("%d/%m %H:%M:%S").to_string())])).collect(),
                        }
                    }
                }
            }
        }

        div { class: "grid2",
            Card {
                title: "Server control".to_string(),
                hint: Some("Start from here keeps the server owned by this window: closing the window stops it. The CLI's start/restart run detached instead.".into()),
                if can_control {
                    div { class: "card-actions",
                        button {
                            class: "btn primary",
                            disabled: busy.is_some(),
                            onclick: move |_| on_start.call(()),
                            "Start server"
                        }
                        button {
                            class: "btn",
                            disabled: busy.is_some(),
                            onclick: move |_| on_stop.call(()),
                            "Stop…"
                        }
                        button {
                            class: "btn",
                            disabled: busy.is_some(),
                            onclick: move |_| on_restart.call(()),
                            "Restart…"
                        }
                        if can_control {
                            if let Some(ref pg) = pg_status {
                                if pg.running {
                                    button {
                                        class: "btn ghost sm",
                                        disabled: busy.is_some(),
                                        onclick: move |_| on_pg_stop.call(()),
                                        "Tắt PostgreSQL…"
                                    }
                                } else {
                                    button {
                                        class: "btn ghost sm",
                                        disabled: busy.is_some(),
                                        onclick: move |_| on_pg_start.call(()),
                                        "Bật PostgreSQL"
                                    }
                                }
                            }
                        }
                    }
                    p { class: "field-hint",
                        "Stop and restart ask for confirmation first. Starting an already-managed server answers \"already managed\" instead of launching a second process."
                    }
                } else {
                    EmptyState {
                        title: "Server control is not available".to_string(),
                        detail: Some("Your account does not have the servers.control permission.".into()),
                    }
                }
            }

            Card {
                title: "Status detail".to_string(),
                flush: true,
                div { class: "card-body",
                    div { class: "kv",
                        dt { "Executable" }
                        dd { "{config.server.executable.display()}" }
                        dt { "API URL" }
                        dd { "{config.server.api_url}" }
                        if let Some(directory) = &config.server.working_directory {
                            dt { "Working directory" }
                            dd { "{directory.display()}" }
                        }
                        if !config.server.extra_args.is_empty() {
                            dt { "Extra arguments" }
                            dd { "{describe_extra_args(&config.server.extra_args)}" }
                        }
                        dt { "Log path" }
                        dd { "{config.server.log_path.display()}" }
                        dt { "Health timeout" }
                        dd { "{health_timeout_text}" }
                        dt { "PostgreSQL service" }
                        dd { "{value.postgres.name}" }
                        dt { "Database" }
                        dd { "{db_text}" }
                        if let Some(pgdata) = &config.postgres.data_directory {
                            dt { "PGDATA" }
                            dd { "{pgdata.display()}" }
                        }
                        dt { "Backup directory" }
                        dd { "{config.backup.directory.display()}" }
                        if let Some(line) = process_line {
                            dt { "Recorded process" }
                            dd { "{line}" }
                        }
                    }
                }
            }
        }
    }
}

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

#[component]
fn SettingsPage(
    config: ManagerConfig,
    can_update: bool,
    busy: Option<&'static str>,
    on_save: EventHandler<ManagerConfig>,
) -> Element {
    // Drafts are strings because half the fields are numbers a person TYPES;
    // parsing happens at save, so a half-typed port is not an error while it
    // is being typed.
    let draft_seed = SettingsDraft::from_config(&config);
    let draft = use_signal(move || draft_seed);
    let mut save_error = use_signal(|| None::<String>);
    let current_config = config.clone();

    let save = move |_| {
        save_error.set(None);
        match build_config(&draft.read().clone(), &current_config) {
            Ok(next) => on_save.call(next),
            Err(message) => save_error.set(Some(message)),
        }
    };

    rsx! {
        PageHead {
            title: "Settings",
            sub: Some("Validated here before saving; the service validates again with the same rules.".into()),
            button {
                class: "btn primary",
                disabled: busy.is_some() || !can_update,
                onclick: save,
                if busy == Some("settings.save") { "Saving…" } else { "Save configuration" }
            }
        }

        if !can_update {
            Forbidden {
                title: "Saving needs the settings.update permission.",
                detail: Some("You can read the configuration; changes require the permission.".into()),
            }
        }
        if let Some(error) = save_error() {
            div { class: "banner bad", role: "alert",
                span { class: "dot", "aria-hidden": "true" }
                span { class: "banner-text", "{error}" }
            }
        }

        Card {
            title: "Server".to_string(),
            hint: Some("Where the server lives, how it is reached, and where its log goes.".into()),
            div { class: "form-grid",
                SettingsInput {
                    label: "Server executable",
                    value: draft().executable,
                    hint: Some("Absolute path to WMS.Server.exe (or a .dll run through dotnet)."),
                    mono: true,
                    on_change: move |next| edit_draft(draft, move |d| d.executable = next),
                }
                SettingsInput {
                    label: "API URL",
                    value: draft().api_url,
                    hint: Some("Absolute http(s) URL the health probe calls (/healthz)."),
                    mono: true,
                    on_change: move |next| edit_draft(draft, move |d| d.api_url = next),
                }
                SettingsInput {
                    label: "Working directory (optional)",
                    value: draft().working_directory,
                    hint: Some("The server resolves db/migrations relative to this directory."),
                    mono: true,
                    on_change: move |next| edit_draft(draft, move |d| d.working_directory = next),
                }
                SettingsInput {
                    label: "Log path",
                    value: draft().log_path,
                    hint: Some("Absolute path; the process runs hidden, so this file is where output lands."),
                    mono: true,
                    on_change: move |next| edit_draft(draft, move |d| d.log_path = next),
                }
                SettingsInput {
                    label: "Extra arguments",
                    value: draft().extra_args,
                    hint: Some("Space-separated (e.g. --urls http://127.0.0.1:5233). An argument containing a space cannot be expressed here."),
                    mono: true,
                    on_change: move |next| edit_draft(draft, move |d| d.extra_args = next),
                }
                SettingsInput {
                    label: "Health timeout (ms)",
                    value: draft().health_timeout_ms,
                    hint: Some("500–30000."),
                    on_change: move |next| edit_draft(draft, move |d| d.health_timeout_ms = next),
                }
            }
        }

        Card {
            title: "PostgreSQL".to_string(),
            hint: Some("The connection pg_dump / pg_restore / psql receive explicitly — libpq's own fallback is the stale 5432 copy.".into()),
            div { class: "form-grid",
                SettingsInput {
                    label: "Windows service name",
                    value: draft().service_name,
                    on_change: move |next| edit_draft(draft, move |d| d.service_name = next),
                }
                SettingsInput {
                    label: "Host",
                    value: draft().db_host,
                    mono: true,
                    on_change: move |next| edit_draft(draft, move |d| d.db_host = next),
                }
                SettingsInput {
                    label: "Port",
                    value: draft().db_port,
                    hint: Some("The dev instance is 5433 (pgdata D:/pgdata-wms); 5432 is the stale copy."),
                    on_change: move |next| edit_draft(draft, move |d| d.db_port = next),
                }
                SettingsInput {
                    label: "Username",
                    value: draft().db_user,
                    on_change: move |next| edit_draft(draft, move |d| d.db_user = next),
                }
                SettingsInput {
                    label: "Database",
                    value: draft().db_name,
                    hint: Some("ASCII letters, digits and underscore; \"wms\" is production on a real host."),
                    on_change: move |next| edit_draft(draft, move |d| d.db_name = next),
                }
                SettingsInput {
                    label: "PGDATA (optional)",
                    value: draft().db_data_directory,
                    hint: Some("e.g. D:/pgdata-wms. The backup guard refuses a target inside it; empty disables that guard."),
                    mono: true,
                    on_change: move |next| edit_draft(draft, move |d| d.db_data_directory = next),
                }
                SettingsInput {
                    label: "pg_dump path",
                    value: draft().pg_dump,
                    mono: true,
                    on_change: move |next| edit_draft(draft, move |d| d.pg_dump = next),
                }
                SettingsInput {
                    label: "pg_restore path",
                    value: draft().pg_restore,
                    mono: true,
                    on_change: move |next| edit_draft(draft, move |d| d.pg_restore = next),
                }
                SettingsInput {
                    label: "psql path",
                    value: draft().psql,
                    mono: true,
                    on_change: move |next| edit_draft(draft, move |d| d.psql = next),
                }
            }
        }

        Card {
            title: "Backup".to_string(),
            hint: Some("Where dumps go, and whether a production backup is ever allowed.".into()),
            div { class: "form-grid",
                SettingsInput {
                    label: "Backup directory",
                    value: draft().backup_directory,
                    hint: Some("Absolute; must sit OUTSIDE PGDATA."),
                    mono: true,
                    on_change: move |next| edit_draft(draft, move |d| d.backup_directory = next),
                }
            }
            Checkbox {
                label: "Allow production backups (still requires confirming each one)".to_string(),
                checked: draft().allow_production,
                onchange: move |checked| edit_draft(draft, move |d| d.allow_production = checked),
            }
        }

        Card {
            title: "Security".to_string(),
            hint: Some("Session lifetimes and where the .NET panel binds.".into()),
            div { class: "form-grid",
                SettingsInput {
                    label: "Session days",
                    value: draft().session_days,
                    hint: Some("1–90; used when \"remember\" is off."),
                    on_change: move |next| edit_draft(draft, move |d| d.session_days = next),
                }
                SettingsInput {
                    label: "Remember-me days",
                    value: draft().remember_days,
                    hint: Some("1–90; used when \"remember\" is on."),
                    on_change: move |next| edit_draft(draft, move |d| d.remember_days = next),
                }
                SettingsInput {
                    label: "Panel bind address",
                    value: draft().bind_address,
                    hint: Some("IPv4, e.g. 127.0.0.1."),
                    mono: true,
                    on_change: move |next| edit_draft(draft, move |d| d.bind_address = next),
                }
                SettingsInput {
                    label: "Panel port",
                    value: draft().admin_port,
                    hint: Some("The .NET panel port (5240)."),
                    on_change: move |next| edit_draft(draft, move |d| d.admin_port = next),
                }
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

#[component]
fn BackupsPage(
    config: ManagerConfig,
    history: Vec<core::BackupRecord>,
    loaded: bool,
    can_manage: bool,
    busy: Option<&'static str>,
    on_create: EventHandler<(String, bool)>,
    on_restore: EventHandler<(String, String)>,
    on_verify: EventHandler<String>,
    on_reload: EventHandler<()>,
) -> Element {
    // Default to the configured database, with "wms_test" as the safe
    // fallback the CLI also uses — never silently default to production.
    let default_database = {
        let configured = config.postgres.database.trim().to_string();
        if configured.is_empty() {
            "wms_test".to_string()
        } else {
            configured
        }
    };
    let mut database = use_signal(move || default_database);
    let mut production_confirmed = use_signal(|| false);
    let mut restore_path = use_signal(String::new);
    let mut restore_target = use_signal(|| "wms_restore_check".to_string());
    let mut pending = use_signal(|| None::<BackupConfirm>);

    if !can_manage {
        return rsx! {
            PageHead {
                title: "Backups",
                sub: Some("Dump, verify and restore into a clone database".into()),
            }
            Forbidden {
                title: "This screen needs the backup.manage permission.",
                detail: Some(
                    "Your manager roles do not grant it; ask a SuperAdmin to assign it.".into(),
                ),
            }
        };
    }

    // The production marker is the DATABASE NAME, exactly as the service
    // decides it — the UI must not invent a different rule.
    let is_production = database().eq_ignore_ascii_case("wms");

    let ask_create = move |_| {
        let name = database().trim().to_string();
        if is_production {
            pending.set(Some(BackupConfirm::ProductionBackup { database: name }));
        } else {
            on_create.call((name, false));
        }
    };

    let ask_restore = move |_| {
        let backup = restore_path().trim().to_string();
        let target = restore_target().trim().to_string();
        if backup.is_empty() || target.is_empty() {
            return;
        }
        pending.set(Some(BackupConfirm::Restore { backup, target }));
    };

    let confirm_open = pending().is_some();
    let (confirm_title, confirm_message, confirm_label) = match pending() {
        Some(BackupConfirm::ProductionBackup { database }) => (
            "Back up the production database".to_string(),
            format!(
                "This creates a dump of \"{database}\" — the live database. It can take minutes and holds locks while pg_dump runs."
            ),
            "Create production backup".to_string(),
        ),
        Some(BackupConfirm::Restore { backup, target }) => (
            "Restore into a clone database".to_string(),
            format!(
                "pg_restore will write \"{backup}\" into a NEW database \"{target}\". The file's SHA-256 is verified against the manager's history first. Production restore and live swap do not exist."
            ),
            "Restore clone".to_string(),
        ),
        None => (String::new(), String::new(), String::new()),
    };

    let rows: Vec<Row> = history
        .iter()
        .map(|record| {
            let path = record.file_path.clone();
            let restore_path_value = path.clone();
            let cells = vec![
                Cell::text(fmt_utc(record.created_at)),
                Cell::text(record.database_name.clone()),
                Cell::num(fmt_bytes(record.size_bytes)),
                Cell::mono(format!(
                    "{}…",
                    &record.sha256[..record.sha256.len().min(16)]
                )),
                Cell::wrapped(record.file_path.clone()),
            ];
            Row::new(record.id.to_string(), cells).with_action(rsx! {
                div { class: "card-actions",
                    button {
                        class: "btn ghost sm",
                        disabled: busy.is_some(),
                        onclick: move |_| on_verify.call(path.clone()),
                        "Verify"
                    }
                    button {
                        class: "btn ghost sm",
                        disabled: busy.is_some(),
                        onclick: move |_| restore_path.set(restore_path_value.clone()),
                        "Use for restore"
                    }
                }
            })
        })
        .collect();

    rsx! {
        PageHead {
            title: "Backups",
            sub: Some("Dumps are hashed, recorded and verified before any restore.".into()),
            button {
                class: "btn",
                disabled: busy.is_some(),
                onclick: move |_| on_reload.call(()),
                "Refresh history"
            }
        }

        div { class: "grid2",
            Card {
                title: "Create backup",
                hint: Some("Never writes inside PGDATA; production dumps additionally need the config switch and a confirmation here.".into()),
                Field {
                    label: "Database name".to_string(),
                    hint: Some("ASCII letters, digits and underscore.".into()),
                    TextInput {
                        value: "{database}",
                        mono: true,
                        aria_label: Some("Database name".into()),
                        oninput: move |value| database.set(value),
                    }
                }
                if is_production {
                    div { class: "banner warn",
                        span { class: "dot", "aria-hidden": "true" }
                        span { class: "banner-text",
                            if config.backup.allow_production_backup {
                                "\"wms\" is the production database — the dump needs your confirmation."
                            } else {
                                "\"wms\" is the production database and allow_production_backup is OFF, so the service will refuse."
                            }
                        }
                    }
                    Checkbox {
                        label: "I confirm a production backup of this database".to_string(),
                        checked: production_confirmed(),
                        onchange: move |checked| production_confirmed.set(checked),
                    }
                }
                button {
                    class: if is_production { "btn danger-solid" } else { "btn primary" },
                    disabled: busy.is_some() || database().trim().is_empty(),
                    onclick: ask_create,
                    if busy == Some("backup") { "Dumping…" } else { "Create backup" }
                }
            }

            Card {
                title: "Restore into a clone".to_string(),
                hint: Some("Only wms_restore_* targets are accepted. The source must be in this manager's history and its SHA-256 must match.".into()),
                Field {
                    label: "Backup file".to_string(),
                    hint: Some("Pick one from the history with \"Use for restore\" — the service refuses paths it did not record.".into()),
                    TextInput {
                        value: "{restore_path}",
                        mono: true,
                        aria_label: Some("Backup file".into()),
                        oninput: move |value| restore_path.set(value),
                    }
                }
                Field {
                    label: "Target clone database".to_string(),
                    hint: Some("Must start with wms_restore_ (e.g. wms_restore_check).".into()),
                    TextInput {
                        value: "{restore_target}",
                        mono: true,
                        aria_label: Some("Target clone database".into()),
                        oninput: move |value| restore_target.set(value),
                    }
                }
                button {
                    class: "btn danger-solid",
                    disabled: busy.is_some()
                        || restore_path().trim().is_empty()
                        || restore_target().trim().is_empty(),
                    onclick: ask_restore,
                    if busy == Some("restore") { "Restoring…" } else { "Restore clone" }
                }
                p { class: "field-hint",
                    "A restore runs pg_restore with --exit-on-error and can take minutes; the buttons stay disabled until it finishes."
                }
            }
        }

        Card {
            title: "Backup history".to_string(),
            hint: Some("Recorded by this manager, newest first.".into()),
            actions: Some(rsx! {
                if busy == Some("verify") {
                    Spinner {}
                }
            }),
            flush: true,
            if !loaded {
                Skeleton { rows: 4 }
            } else if history.is_empty() {
                EmptyState {
                    title: "No backups recorded yet".to_string(),
                    detail: Some("Create one above; the file, its SHA-256 and its size are recorded here.".into()),
                }
            } else {
                Table {
                    columns: vec![
                        "Created".into(),
                        "Database".into(),
                        "Size".into(),
                        "SHA-256".into(),
                        "File".into(),
                    ],
                    rows,
                    wide: true,
                }
            }
        }
        ConfirmDialog {
            open: confirm_open,
            title: confirm_title,
            message: confirm_message,
            confirm_label,
            danger: true,
            busy: busy.is_some(),
            on_confirm: move |_| {
                let which = pending();
                pending.set(None);
                match which {
                    Some(BackupConfirm::ProductionBackup { database }) => {
                        on_create.call((database, true))
                    }
                    Some(BackupConfirm::Restore { backup, target }) => {
                        on_restore.call((backup, target))
                    }
                    None => {}
                }
            },
            on_cancel: move |_| pending.set(None),
        }
    }
}

// ---------------------------------------------------------------------------
// Audit log.
// ---------------------------------------------------------------------------

#[component]
fn AuditPage(
    entries: Vec<core::AuditEntry>,
    audit_page: Option<core::AdminAuditPage>,
    loaded: bool,
    can_view: bool,
    on_reload: EventHandler<()>,
    on_search_audit: EventHandler<(String, u32)>,
    is_sqlite: bool,
    ws_page: Option<core::WorkspaceAuditPage>,
    ws_loaded: bool,
    on_reload_ws: EventHandler<()>,
    on_search_ws: EventHandler<(String, String)>,
) -> Element {
    let mut audit_query_value = use_signal(String::new);
    let mut ws_entity_value = use_signal(String::new);
    let mut ws_query_value = use_signal(String::new);
    let audit_page_no_signal = use_signal(|| 1u32);
    if !can_view {
        return rsx! {
            PageHead {
                title: "Audit log",
                sub: Some("Append-only administration history".into()),
            }
            Forbidden {
                title: "This screen needs the audit.view permission.",
                detail: Some(
                    "Your manager roles do not grant it; ask a SuperAdmin to assign it.".into(),
                ),
            }
        };
    }

    let rows: Vec<Row> = entries
        .iter()
        .map(|entry| {
            let cells = vec![
                Cell::text(fmt_utc(entry.created_at)),
                Cell::text(entry.actor_name.clone()),
                Cell::mono(entry.action.clone()),
                Cell::text(entry.target.clone().unwrap_or_else(|| "—".into())),
                Cell::wrapped(entry.detail.clone().unwrap_or_else(|| "—".into())),
            ];
            Row::new(entry.id.to_string(), cells)
        })
        .collect();

    // The application's own trail: what app accounts did to projects, roles
    // and accounts. Kept as a SEPARATE table — merging it with the manager
    // audit would invite reading one as the other, and they audit different
    // worlds (admin_* here, audit_log of the WMS application there).
    let ws_rows: Vec<Row> = ws_page
        .as_ref()
        .map(|page| {
            page.items
                .iter()
                .map(|entry| {
                    // No actor name means the write was made from a manager
                    // surface (this window or the admin panel), whose actors
                    // live outside app_user — say so instead of a blank cell.
                    let actor = entry
                        .actor_name
                        .clone()
                        .unwrap_or_else(|| "Manager (no app account)".into());
                    let cells = vec![
                        Cell::text(fmt_utc(entry.created_at)),
                        Cell::mono(entry.entity.clone()),
                        Cell::mono(entry.entity_id.clone()),
                        Cell::mono(entry.action.clone()),
                        Cell::text(actor),
                    ];
                    Row::new(entry.id.to_string(), cells)
                })
                .collect()
        })
        .unwrap_or_default();

    let pager = audit_page
        .clone()
        .map(|page| (page.page, page.page_count, page.total));
    rsx! {
        PageHead {
            title: "Audit log",
            sub: Some(format!(
                "Append-only administration history — the latest {AUDIT_LIMIT} entries per panel. Rows cannot be edited or deleted (database triggers refuse)."
            )),
            button {
                class: "btn",
                onclick: move |_| on_reload.call(()),
                "Refresh manager audit"
            }
        }

        div { class: "inline-form",
            TextInput {
                value: "{audit_query_value}",
                aria_label: Some("Search the panel audit trail".into()),
                placeholder: Some("Action / target / actor".into()),
                oninput: move |value| audit_query_value.set(value),
            }
            button {
                class: "btn",
                onclick: move |_| on_search_audit.call((audit_query_value(), audit_page_no_signal())),
                "Tìm"
            }
        }

        Card {
            title: "Manager entries".to_string(),
            hint: Some("This window's own history: sign-ins, configuration saves, server start/stop, backups.".into()),
            flush: true,
            if !loaded {
                Skeleton { rows: 6 }
            } else if entries.is_empty() {
                EmptyState {
                    title: "No audit entries yet".to_string(),
                    detail: Some("Every sign-in, configuration save, server start/stop and backup lands here.".into()),
                }
            } else {
                Table {
                    columns: vec![
                        "When".into(),
                        "Actor".into(),
                        "Action".into(),
                        "Target".into(),
                        "Detail".into(),
                    ],
                    rows,
                    wide: true,
                }

            div { class: "btn-row",
                if let Some((page_current, page_last, total)) = pager {
                    button {
                        class: "btn btn-sm",
                        disabled: page_current <= 1,
                        onclick: move |_| on_search_audit.call((audit_query_value(), page_current - 1)),
                        "← Trước"
                    }
                    span { class: "muted small", "{total} hành động · trang {page_current}/{page_last}" }
                    button {
                        class: "btn btn-sm",
                        disabled: page_current >= page_last,
                        onclick: move |_| on_search_audit.call((audit_query_value(), page_current + 1)),
                        "Sau →"
                    }
                }
            }

            }
        }

        Card {
            title: "App audit (WMS application)".to_string(),
            hint: Some("What the application accounts did to projects, roles and accounts — a DIFFERENT trail from the manager panel above. A row without an actor was made by the Manager or the admin panel, not by an app account.".into()),
            actions: Some(rsx! {
                div { class: "inline-form",
                    select {
                        class: "inp",
                        "aria-label": "Entity",
                        value: ws_entity_value(),
                        onchange: move |event| ws_entity_value.set(event.value()),
                        option { value: "", "— mọi bảng —" }
                        option { value: "app_user", "app_user" }
                        option { value: "project", "project" }
                        option { value: "drawing", "drawing" }
                        option { value: "material", "material" }
                        option { value: "welder", "welder" }
                        option { value: "certificate", "certificate" }
                        option { value: "weld_map_row", "weld_map_row" }
                    }
                    TextInput {
                        value: ws_query_value(),
                        aria_label: Some("Tìm trong nhật ký app".into()),
                        placeholder: Some("Tìm theo bản ghi / hành động…".into()),
                        oninput: move |value| ws_query_value.set(value),
                        onkeydown: move |event: dioxus::prelude::KeyboardEvent| {
                            if event.key() == Key::Enter {
                                on_search_ws.call((ws_entity_value(), ws_query_value()));
                            }
                        },
                    }
                    button {
                        class: "btn ghost sm",
                        onclick: move |_| on_search_ws.call((ws_entity_value(), ws_query_value())),
                        "Tìm"
                    }
                    button {
                        class: "btn ghost sm",
                        onclick: move |_| on_reload_ws.call(()),
                        "Refresh"
                    }
                }
            }),
            flush: true,
            if is_sqlite {
                ServerBanner {
                    tone: PillTone::Warn,
                    text: "Local SQLite mirror — changes do not affect the live application database.".to_string(),
                }
            }
            if !ws_loaded {
                Skeleton { rows: 6 }
            } else if let Some(page) = ws_page.as_ref().filter(|page| !page.items.is_empty()) {
                Table {
                    columns: vec![
                        "When".into(),
                        "Entity".into(),
                        "Entity id".into(),
                        "Action".into(),
                        "Actor".into(),
                    ],
                    rows: ws_rows,
                    wide: true,
                }
                p { class: "field-hint",
                    "Page {page.page}, showing {page.items.len()} of {page.total} entries. An empty actor means the change came from the Manager."
                }
            } else {
                EmptyState {
                    title: "No application audit entries yet".to_string(),
                    detail: Some("Membership, role and account changes made in the application (or through this manager) are recorded there.".into()),
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Admin accounts: list, create, activate/deactivate, grant/revoke SuperAdmin.
// ---------------------------------------------------------------------------

#[derive(Clone, PartialEq)]
enum AdminConfirm {
    Deactivate { user: core::AdminUser },
    RevokeSuper { user: core::AdminUser },
    GrantSuper { user: core::AdminUser },
}

#[component]
fn AdminsPage(
    admins: Vec<core::AdminUser>,
    loaded: bool,
    can_manage: bool,
    self_user_id: i64,
    busy: Option<&'static str>,
    on_reload: EventHandler<()>,
    on_create: EventHandler<(String, String, String, bool)>,
    on_set_active: EventHandler<(i64, String, bool, bool)>,
    on_set_super: EventHandler<(i64, String, bool, bool)>,
    on_edit_display: EventHandler<(i64, String, bool, bool)>,
    on_reset_password: EventHandler<(i64, String)>,
    on_unlock: EventHandler<i64>,
    roles: Vec<AdminRoleRecord>,
    grants_editor: Option<(i64, Vec<i64>, Vec<String>)>,
    on_open_grants: EventHandler<i64>,
    on_save_grants: EventHandler<(i64, Vec<i64>, Vec<String>)>,
    on_close_grants: EventHandler<()>,
) -> Element {
    let mut create_open = use_signal(|| false);
    let mut edit_for = use_signal(|| None::<core::AdminUser>);
    let mut edit_display = use_signal(String::new);
    let mut reset_for = use_signal(|| None::<core::AdminUser>);
    let mut reset_password = use_signal(String::new);
    let mut grant_role_ids = use_signal(std::collections::BTreeSet::<i64>::new);
    let mut grant_permissions = use_signal(std::collections::BTreeSet::<String>::new);
    let mut new_username = use_signal(String::new);
    let mut new_display = use_signal(String::new);
    let mut new_password = use_signal(String::new);
    let mut new_super = use_signal(|| false);
    let mut create_error = use_signal(|| None::<String>);
    let mut grant_editor = use_signal(|| grants_editor.clone());
    let role_list: Vec<(i64, String)> = roles
        .iter()
        .map(|role| {
            (
                role.id,
                format!("{} — {} holder(s)", role.name, role.member_count),
            )
        })
        .collect();
    let mut pending = use_signal(|| None::<AdminConfirm>);

    if !can_manage {
        return rsx! {
            PageHead {
                title: "Admin accounts",
                sub: Some("Who may open this manager".into()),
            }
            Forbidden {
                title: "This screen needs the admins.manage permission.",
                detail: Some(
                    "Your manager roles do not grant it; ask a SuperAdmin to assign it.".into(),
                ),
            }
        };
    }

    let now = Utc::now();
    let grants_editor_ref = grants_editor.clone();
    let _roles_for_dialog = roles.clone();
    let rows: Vec<Row> = admins
        .iter()
        .map(|user| {
            let is_self = user.id == self_user_id;
            // A locked-but-active account is neither Active nor Disabled: it
            // exists and cannot sign in for a while. The pill says which.
            let state = if !user.is_active {
                (PillTone::Neutral, "Disabled")
            } else if user.locked_until.is_some_and(|until| until > now) {
                (PillTone::Warn, "Locked")
            } else {
                (PillTone::Ok, "Active")
            };
            let mut cells = vec![
                Cell::text(user.username.clone()),
                Cell::text(user.display_name.clone()),
                Cell::pill(
                    if user.is_superadmin {
                        PillTone::Info
                    } else {
                        PillTone::Neutral
                    },
                    if user.is_superadmin {
                        "SuperAdmin"
                    } else {
                        "Admin"
                    },
                ),
                Cell::pill(state.0, state.1),
                Cell::text(
                    user.last_login_at
                        .map(fmt_utc)
                        .unwrap_or_else(|| "Never".into()),
                ),
                Cell::text(fmt_utc(user.created_at)),
            ];
            if user.failed_attempts > 0 {
                cells.push(Cell::num(user.failed_attempts.to_string()));
            }

            let action = if is_self {
                // The database guard refuses self-changes anyway ("cannot
                // disable yourself"); showing dead buttons would be worse
                // than saying why the row has none.
                let for_self = user.clone();
                rsx! {
                    div { class: "card-actions",
                        button {
                            class: "btn ghost sm",
                            disabled: busy.is_some(),
                            onclick: move |_| {
                                edit_display.set(for_self.display_name.clone());
                                edit_for.set(Some(for_self.clone()));
                            },
                            "Sửa tên…"
                        }
                        span { class: "pill neutral", "This is you" }
                    }
                }
            } else {
                let for_deactivate = user.clone();
                let for_unlock = user.clone();
                let for_edit = user.clone();
                let for_reset = user.clone();
                let for_activate = user.clone();
                let for_super = user.clone();
                let value = grants_editor_ref.clone();
                let for_grants = user.clone();
                rsx! {
                    div { class: "card-actions",
                        button {
                            class: "btn ghost sm",
                            disabled: busy.is_some(),
                            onclick: move |_| {
                                let existing = value.clone().unwrap_or((
                                    for_grants.id, Vec::new(), Vec::new()
                                ));
                                grant_role_ids.set(existing.1.into_iter().collect());
                                grant_permissions.set(existing.2.into_iter().collect());
                                on_open_grants.call(for_grants.id);
                            },
                            "Grants…"
                        }
                        button {
                            class: "btn ghost sm",
                            disabled: busy.is_some(),
                            onclick: move |_| {
                                edit_display.set(for_edit.display_name.clone());
                                edit_for.set(Some(for_edit.clone()));
                            },
                            "Sửa tên…"
                        }
                        button {
                            class: "btn ghost sm",
                            disabled: busy.is_some(),
                            onclick: move |_| {
                                reset_password.set(String::new());
                                reset_for.set(Some(for_reset.clone()));
                            },
                            "Đặt mật khẩu…"
                        }
                        if user.failed_attempts > 0 || user.locked_until.is_some() {
                            button {
                                class: "btn ghost sm",
                                disabled: busy.is_some(),
                                onclick: move |_| on_unlock.call(for_unlock.id),
                                "Mở khoá"
                            }
                        }
                        if user.is_active {
                            button {
                                class: "btn ghost sm",
                                disabled: busy.is_some(),
                                onclick: move |_| {
                                    pending.set(Some(AdminConfirm::Deactivate {
                                        user: for_deactivate.clone(),
                                    }));
                                },
                                "Deactivate…"
                            }
                        } else {
                            // Activation is not destructive: one press, no dialog.
                            button {
                                class: "btn ghost sm",
                                disabled: busy.is_some(),
                                onclick: move |_| {
                                    on_set_active.call((
                                        for_activate.id,
                                        for_activate.display_name.clone(),
                                        true,
                                        for_activate.is_superadmin,
                                    ));
                                },
                                "Activate"
                            }
                        }
                        if user.is_superadmin {
                            button {
                                class: "btn ghost sm",
                                disabled: busy.is_some(),
                                onclick: move |_| {
                                    pending.set(Some(AdminConfirm::RevokeSuper {
                                        user: for_super.clone(),
                                    }));
                                },
                                "Revoke SuperAdmin…"
                            }
                        } else {
                            button {
                                class: "btn ghost sm",
                                disabled: busy.is_some(),
                                onclick: move |_| {
                                    pending.set(Some(AdminConfirm::GrantSuper {
                                        user: for_super.clone(),
                                    }));
                                },
                                "Grant SuperAdmin…"
                            }
                        }
                    }
                }
            };

            Row::new(user.id.to_string(), cells).with_action(action)
        })
        .collect();

    let confirm_open = pending().is_some();
    let (confirm_title, confirm_message, confirm_label) = match pending() {
        Some(AdminConfirm::Deactivate { user }) => (
            format!("Deactivate {}", user.username),
            "The account can no longer sign in, and every manager session it holds is revoked immediately. You cannot deactivate yourself, and the manager refuses to weaken the last active SuperAdmin.".to_string(),
            "Deactivate".to_string(),
        ),
        Some(AdminConfirm::RevokeSuper { user }) => (
            format!("Revoke SuperAdmin from {}", user.username),
            "The account keeps signing in but loses the bypass-everything role. Make sure another active SuperAdmin remains — the manager refuses to weaken the last one.".to_string(),
            "Revoke SuperAdmin".to_string(),
        ),
        Some(AdminConfirm::GrantSuper { user }) => (
            format!("Grant SuperAdmin to {}", user.username),
            "SuperAdmin bypasses every permission check in this manager, including account changes and production backups.".to_string(),
            "Grant SuperAdmin".to_string(),
        ),
        None => (String::new(), String::new(), String::new()),
    };

    let submit_create = move |_| {
        create_error.set(None);
        let name = new_username().trim().to_string();
        let display = new_display().trim().to_string();
        let pass = new_password();
        if name.is_empty() || pass.chars().count() < 8 {
            create_error.set(Some(
                "A username is required and the password needs at least 8 characters.".into(),
            ));
            return;
        }
        on_create.call((name, pass, display, new_super()));
        // The dialog closes now and the password is dropped: the toast
        // reports the outcome, and a duplicate-name failure is re-openable
        // without the secret sitting in a box.
        new_password.set(String::new());
        new_super.set(false);
        create_open.set(false);
    };

    rsx! {
        PageHead {
            title: "Admin accounts",
            sub: Some("Who may open this manager. Separate from the app's own accounts (app_user) — the two are never mixed.".into()),
            button {
                class: "btn",
                disabled: busy.is_some(),
                onclick: move |_| on_reload.call(()),
                "Refresh"
            }
            button {
                class: "btn primary",
                disabled: busy.is_some(),
                onclick: move |_| {
                    create_error.set(None);
                    create_open.set(true);
                },
                "Create admin"
            }
        }

        Card {
            title: "Accounts",
            hint: Some("Deactivating revokes sessions immediately; the last active SuperAdmin cannot be weakened.".into()),
            flush: true,
            if !loaded {
                Skeleton { rows: 4 }
            } else if admins.is_empty() {
                EmptyState {
                    title: "No admin accounts".to_string(),
                    detail: Some("Create one with the button above.".into()),
                }
            } else {
                Table {
                    columns: vec![
                        "Username".into(),
                        "Display name".into(),
                        "Role".into(),
                        "State".into(),
                        "Last sign-in".into(),
                        "Created".into(),
                        "Failed".into(),
                    ],
                    rows,
                    wide: true,
                }
            }
        }

        if create_open() {
            Dialog {
                title: "Create an admin account".to_string(),
                detail: Some("Separate from the app's own accounts.".into()),
                on_close: move |_| create_open.set(false),
                children: rsx! {
                    if let Some(error) = create_error() {
                        div { class: "banner bad", role: "alert",
                            span { class: "dot", "aria-hidden": "true" }
                            span { class: "banner-text", "{error}" }
                        }
                    }
                    Field {
                        label: "Username".to_string(),
                        TextInput {
                            value: "{new_username}",
                            aria_label: Some("Username".into()),
                            oninput: move |value| new_username.set(value),
                        }
                    }
                    Field {
                        label: "Display name",
                        hint: Some("Empty means the username.".into()),
                        TextInput {
                            value: "{new_display}",
                            aria_label: Some("Display name".into()),
                            oninput: move |value| new_display.set(value),
                        }
                    }
                    Field {
                        label: "Password",
                        hint: Some("8–256 characters.".into()),
                        TextInput {
                            value: "{new_password}",
                            password: true,
                            aria_label: Some("Password".into()),
                            oninput: move |value| new_password.set(value),
                        }
                    }
                    Checkbox {
                        label: "SuperAdmin (bypasses every permission check)".to_string(),
                        checked: new_super(),
                        onchange: move |checked| new_super.set(checked),
                    }
                },
                footer: Some(rsx! {
                    button {
                        class: "btn",
                        r#type: "button",
                        disabled: busy.is_some(),
                        onclick: move |_| create_open.set(false),
                        "Cancel"
                    }
                    button {
                        class: "btn primary",
                        r#type: "button",
                        disabled: busy.is_some(),
                        onclick: submit_create,
                        if busy == Some("admins.create") { "Creating…" } else { "Create admin" }
                    }
                }),
            }
        }

        if grants_editor.is_some() {
            Dialog {
                title: "Panel roles and direct permissions".to_string(),
                detail: Some("Changing access revokes every manager session of this account. SuperAdmin already has the whole catalogue; the pickers apply to non-SuperAdmin accounts.".into()),
                on_close: move |_| grant_editor.set(None),
                children: rsx! {
                    for (role_id, role_label) in role_list.clone() {
                        Checkbox {
                            label: role_label,
                            checked: grant_editor().as_ref().is_some_and(|entry| entry.1.contains(&role_id)),
                            onchange: move |checked| {
                                let Some((id, mut roles, permissions)) = grant_editor() else { return };
                                if checked { roles.push(role_id); } else { roles.retain(|value| *value != role_id); }
                                grant_editor.set(Some((id, roles, permissions)));
                            },
                        }
                    }
                    for key in access::ALL_PERMISSIONS.iter() {
                        Checkbox {
                            label: format!("{} — {}", panel_permission_label(key), key),
                            checked: grant_editor().as_ref().is_some_and(|entry| entry.2.contains(&key.to_string())),
                            onchange: move |checked| {
                                let Some((id, roles, mut permissions)) = grant_editor() else { return };
                                if checked { permissions.push(key.to_string()); } else { permissions.retain(|value| value != *key); }
                                grant_editor.set(Some((id, roles, permissions)));
                            },
                        }
                    }
                },
                footer: Some(rsx! {
                    button {
                        class: "btn primary",
                        disabled: busy.is_some(),
                        onclick: move |_| {
                            if let Some((id, roles, permissions)) = grant_editor() {
                                on_save_grants.call((id, roles, permissions));
                            }
                            grant_editor.set(None);
                            on_close_grants.call(());
                        },
                        "Save grants"
                    }
                }),
            }
        }


        if edit_for().is_some() {
            Dialog {
                title: "Sửa tên hiển thị".to_string(),
                detail: Some("Thay đổi được áp dụng ngay và thu hồi phiên của tài khoản này.".into()),
                on_close: move |_| edit_for.set(None),
                children: rsx! {
                    Field {
                        label: "Tên hiển thị".to_string(),
                        TextInput {
                            value: "{edit_display}",
                            aria_label: Some("Display name".into()),
                            oninput: move |value| edit_display.set(value),
                        }
                    }
                },
                footer: Some(rsx! {
                    button { class: "btn", r#type: "button", onclick: move |_| edit_for.set(None), "Cancel" }
                    button {
                        class: "btn primary",
                        disabled: busy.is_some(),
                        onclick: move |_| {
                            if let Some(user) = edit_for() {
                                on_edit_display.call((
                                    user.id,
                                    edit_display(),
                                    user.is_active,
                                    user.is_superadmin,
                                ));
                            }
                            edit_for.set(None);
                        },
                        "Lưu"
                    }
                }),
            }
        }

        if reset_for().is_some() {
            Dialog {
                title: "Đặt mật khẩu mới".to_string(),
                detail: Some("Mọi phiên của tài khoản này sẽ bị thu hồi ngay.".into()),
                on_close: move |_| reset_for.set(None),
                children: rsx! {
                    Field {
                        label: "Mật khẩu mới (tối thiểu 8 ký tự)".to_string(),
                        TextInput {
                            value: "{reset_password}",
                            password: true,
                            aria_label: Some("New password".into()),
                            oninput: move |value| reset_password.set(value),
                        }
                    }
                },
                footer: Some(rsx! {
                    button { class: "btn", r#type: "button", onclick: move |_| reset_for.set(None), "Cancel" }
                    button {
                        class: "btn primary",
                        disabled: busy.is_some(),
                        onclick: move |_| {
                            if let Some(user) = reset_for() {
                                on_reset_password.call((user.id, reset_password()));
                            }
                            reset_for.set(None);
                        },
                        "Đặt lại"
                    }
                }),
            }
        }


        ConfirmDialog {
            open: confirm_open,
            title: confirm_title,
            message: confirm_message,
            confirm_label,
            danger: true,
            busy: busy.is_some(),
            on_confirm: move |_| {
                let which = pending();
                pending.set(None);
                match which {
                    Some(AdminConfirm::Deactivate { user }) => on_set_active.call((
                        user.id,
                        user.display_name.clone(),
                        false,
                        user.is_superadmin,
                    )),
                    Some(AdminConfirm::RevokeSuper { user }) => on_set_super.call((
                        user.id,
                        user.display_name.clone(),
                        false,
                        user.is_active,
                    )),
                    Some(AdminConfirm::GrantSuper { user }) => on_set_super.call((
                        user.id,
                        user.display_name.clone(),
                        true,
                        user.is_active,
                    )),
                    None => {}
                }
            },
            on_cancel: move |_| pending.set(None),
        }
    }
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

#[component]
fn MembersPage(
    is_sqlite: bool,
    can_manage: bool,
    projects: Vec<core::ProjectLite>,
    members: Vec<core::Membership>,
    user_projects: Vec<core::UserProject>,
    user_projects_loaded: bool,
    pick_users: Vec<core::AppUserLite>,
    pick_roles: Vec<core::AppRoleLite>,
    selected: Option<i64>,
    loaded: bool,
    members_loaded: bool,
    pickers_loaded: bool,
    busy: Option<&'static str>,
    on_select: EventHandler<i64>,
    on_select_user: EventHandler<i64>,
    on_assign: EventHandler<(i64, i64, i64)>,
    on_remove: EventHandler<(i64, i64)>,
    on_reload: EventHandler<()>,
) -> Element {
    let mut assign_open = use_signal(|| false);
    let mut assign_user = use_signal(|| None::<i64>);
    let mut assign_role = use_signal(|| None::<i64>);
    let mut assign_error = use_signal(|| None::<String>);
    let mut pending_remove = use_signal(|| None::<MemberRemove>);
    let mut member_tab = use_signal(|| 0u8);
    let mut user_select = use_signal(|| None::<i64>);

    if !can_manage {
        return rsx! {
            PageHead {
                title: "Members",
                sub: Some("Who works on which project, and as what role".into()),
            }
            Forbidden {
                title: "This screen needs the members.manage permission.",
                detail: Some(
                    "Your manager roles do not grant it; ask a SuperAdmin to assign it.".into(),
                ),
            }
        };
    }

    // rsx bodies cannot hold `let`: everything the markup interpolates is
    // decided here, before the body.
    let selected_project = selected.and_then(|id| projects.iter().find(|p| p.id == id).cloned());
    let selected_code = selected_project
        .as_ref()
        .map(|project| project.code.clone())
        .unwrap_or_else(|| "—".into());
    let members_title = format!("Members of {selected_code}");
    // Only ACTIVE accounts take on new project work. The backend returns the
    // whole org on purpose (the accounts screen needs everyone); the picker
    // narrows it here, exactly as the assign dialog promises.
    let assignable: Vec<&core::AppUserLite> =
        pick_users.iter().filter(|user| user.is_active).collect();

    let member_rows: Vec<Row> = members
        .iter()
        .map(|member| {
            let for_remove = MemberRemove {
                user_id: member.user_id,
                username: member.username.clone(),
                project_id: selected.unwrap_or_default(),
                project_code: selected_project
                    .as_ref()
                    .map(|project| project.code.clone())
                    .unwrap_or_default(),
            };
            Row::new(
                member.user_id.to_string(),
                vec![
                    Cell::text(member.username.clone()),
                    Cell::text(member.display_name.clone()),
                    Cell::pill(PillTone::Info, member.role_name.clone()),
                    Cell::text(fmt_utc(member.created_at)),
                ],
            )
            .with_action(rsx! {
                button {
                    class: "btn ghost sm",
                    disabled: busy.is_some(),
                    onclick: move |_| pending_remove.set(Some(for_remove.clone())),
                    "Remove…"
                }
            })
        })
        .collect();

    let submit_assign = move |_| {
        assign_error.set(None);
        let Some(user_id) = assign_user() else {
            assign_error.set(Some("Choose an account to assign.".into()));
            return;
        };
        let Some(role_id) = assign_role() else {
            assign_error.set(Some("Choose a project role.".into()));
            return;
        };
        let Some(project_id) = selected else {
            assign_error.set(Some("Choose a project first.".into()));
            return;
        };
        on_assign.call((user_id, project_id, role_id));
        assign_open.set(false);
    };

    rsx! {
        PageHead {
            title: "Members",
            sub: Some("Project membership lives in the application database; a role change applies to the user's very next request.".into()),
            button {
                class: "btn",
                disabled: busy.is_some(),
                onclick: move |_| on_reload.call(()),
                "Refresh"
            }
            button {
                class: "btn primary",
                disabled: busy.is_some() || selected.is_none() || !pickers_loaded,
                onclick: move |_| {
                    assign_error.set(None);
                    assign_user.set(None);
                    assign_role.set(None);
                    assign_open.set(true);
                },
                "Assign member…"
            }
        }

        if is_sqlite {
            ServerBanner { tone: PillTone::Warn, text: SQLITE_MIRROR_TEXT.to_string() }
        }

        div { class: "tabs",
            button { class: "tab", onclick: move |_| member_tab.set(0), "Theo dự án" }
            button { class: "tab", onclick: move |_| member_tab.set(1), "Theo người dùng" }
        }
        if member_tab() == 1 {
            Card {
                title: "Dự án của người dùng".to_string(),
                flush: true,
                div { class: "inline-form",
                    select {
                        class: "inp",
                        "aria-label": "User",
                        value: user_select().map(|id| id.to_string()).unwrap_or_default(),
                        onchange: move |event| {
                            if let Ok(id) = event.value().parse::<i64>() {
                                user_select.set(Some(id));
                                on_select_user.call(id);
                            }
                        },
                        option { value: "", "Chọn người dùng…" }
                        for user in pick_users.iter() {
                            option { value: "{user.id}", "{user.username} — {user.display_name}" }
                        }
                    }
                }
                if !user_projects_loaded {
                    Skeleton { rows: 3 }
                } else if user_projects.is_empty() {
                    p { class: "muted", "Người này chưa ở dự án nào." }
                } else {
                    Table {
                        columns: vec!["Dự án".to_string(), "Tên".to_string(), "Vai trò".to_string()],
                        rows: user_projects.iter().map(|project| Row::new(project.project_id.to_string(), vec![Cell::mono(&project.code), Cell::text(&project.name), Cell::text(&project.role_name)])).collect(),
                    }
                }
            }
        } else {
        Card {
            title: "Project".to_string(),
            hint: Some("Roles are per project: the same person can be an Operator here and a viewer elsewhere.".into()),
            if projects.is_empty() && loaded {
                EmptyState {
                    title: "No projects in this store".to_string(),
                    detail: Some("This manager assigns roles to projects that already exist in the WMS application — create the project there first.".into()),
                }
            } else {
                Field {
                    label: "Project".to_string(),
                    select {
                        class: "inp",
                        "aria-label": "Project",
                        value: selected.map(|id| id.to_string()).unwrap_or_default(),
                        onchange: move |event| {
                            if let Ok(id) = event.value().parse::<i64>() {
                                on_select.call(id);
                            }
                        },
                        if selected.is_none() {
                            option { value: "", disabled: true, "Choose a project…" }
                        }
                        for project in projects.iter() {
                            option {
                                key: "{project.id}",
                                value: "{project.id}",
                                selected: selected == Some(project.id),
                                "{project.code} — {project.name} ({project.member_count} members)"
                            }
                        }
                    }
                }
            }
        }

        }

        Card {
            title: members_title,
            hint: Some("Removing a member revokes every permission this project granted them, immediately.".into()),
            flush: true,
            if !members_loaded {
                Skeleton { rows: 4 }
            } else if members.is_empty() {
                EmptyState {
                    title: "No members in this project yet".to_string(),
                    detail: Some("Use \"Assign member…\" to give an application account a role on this project.".into()),
                }
            } else {
                Table {
                    columns: vec![
                        "Username".into(),
                        "Display name".into(),
                        "Role".into(),
                        "Joined".into(),
                    ],
                    rows: member_rows,
                    wide: true,
                }
            }
        }

        if assign_open() {
            Dialog {
                title: format!("Assign a member to {selected_code}"),
                detail: Some("The chosen role applies immediately — no cache, no waiting.".into()),
                on_close: move |_| assign_open.set(false),
                children: rsx! {
                    if let Some(error) = assign_error() {
                        div { class: "banner bad", role: "alert",
                            span { class: "dot", "aria-hidden": "true" }
                            span { class: "banner-text", "{error}" }
                        }
                    }
                    if pickers_loaded {
                        Field {
                            label: "Account".to_string(),
                            hint: Some("Only active accounts can take new project work.".into()),
                            select {
                                class: "inp",
                                "aria-label": "Account",
                                value: assign_user().map(|id| id.to_string()).unwrap_or_default(),
                                onchange: move |event| assign_user.set(event.value().parse::<i64>().ok()),
                                if assign_user().is_none() {
                                    option { value: "", disabled: true, "Choose an account…" }
                                }
                                for user in assignable.iter() {
                                    option {
                                        key: "{user.id}",
                                        value: "{user.id}",
                                        selected: assign_user() == Some(user.id),
                                        "{user.username} — {user.display_name}"
                                    }
                                }
                            }
                        }
                        Field {
                            label: "Project role".to_string(),
                            hint: Some("Editing a role later changes every project that uses it.".into()),
                            select {
                                class: "inp",
                                "aria-label": "Project role",
                                value: assign_role().map(|id| id.to_string()).unwrap_or_default(),
                                onchange: move |event| assign_role.set(event.value().parse::<i64>().ok()),
                                if assign_role().is_none() {
                                    option { value: "", disabled: true, "Choose a role…" }
                                }
                                for role in pick_roles.iter() {
                                    option {
                                        key: "{role.id}",
                                        value: "{role.id}",
                                        selected: assign_role() == Some(role.id),
                                        "{role.name}"
                                    }
                                }
                            }
                        }
                        p { class: "field-hint",
                            "Assigning someone who is already a member CHANGES their role — the backend upserts, so there is no duplicate row to fear."
                        }
                    } else {
                        p { class: "field-hint", "Loading the account and role lists…" }
                    }
                },
                footer: Some(rsx! {
                    button {
                        class: "btn",
                        r#type: "button",
                        disabled: busy.is_some(),
                        onclick: move |_| assign_open.set(false),
                        "Cancel"
                    }
                    button {
                        class: "btn primary",
                        r#type: "button",
                        disabled: busy.is_some() || !pickers_loaded,
                        onclick: submit_assign,
                        if busy == Some("members.assign") { "Assigning…" } else { "Assign member" }
                    }
                }),
            }
        }

        ConfirmDialog {
            open: pending_remove().is_some(),
            title: match pending_remove() {
                Some(remove) => format!("Remove {} from {}", remove.username, remove.project_code),
                None => String::new(),
            },
            message: match pending_remove() {
                Some(remove) => format!(
                    "{} loses every permission {} granted them — their next request in that project is refused. Their account and their other projects are untouched.",
                    remove.username, remove.project_code
                ),
                None => String::new(),
            },
            confirm_label: "Remove member".to_string(),
            danger: true,
            busy: busy.is_some(),
            on_confirm: move |_| {
                let which = pending_remove();
                pending_remove.set(None);
                if let Some(remove) = which {
                    on_remove.call((remove.user_id, remove.project_id));
                }
            },
            on_cancel: move |_| pending_remove.set(None),
        }
    }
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

#[component]
fn RolesPage(
    is_sqlite: bool,
    can_manage: bool,
    roles: Vec<core::AppRoleRecord>,
    loaded: bool,
    busy: Option<&'static str>,
    on_reload: EventHandler<()>,
    on_create: EventHandler<(String, String, Vec<String>)>,
    on_update: EventHandler<(i64, String, String, bool, Vec<String>)>,
    on_delete: EventHandler<i64>,
) -> Element {
    let mut dialog = use_signal(|| None::<RoleDraft>);
    let mut dialog_error = use_signal(|| None::<String>);
    let mut pending_delete = use_signal(|| None::<RoleConfirm>);

    if !can_manage {
        return rsx! {
            PageHead {
                title: "Roles",
                sub: Some("The project-role catalogue and its permission set".into()),
            }
            Forbidden {
                title: "This screen needs the roles.manage permission.",
                detail: Some(
                    "Your manager roles do not grant it; ask a SuperAdmin to assign it.".into(),
                ),
            }
        };
    }

    let role_rows: Vec<Row> = roles
        .iter()
        .map(|role| {
            let for_edit = role.clone();
            let for_delete = role.clone();
            Row::new(
                role.id.to_string(),
                vec![
                    Cell::mono(role.key.clone()),
                    Cell::text(role.name.clone()),
                    Cell::pill(
                        if role.is_system {
                            PillTone::Info
                        } else {
                            PillTone::Neutral
                        },
                        if role.is_system { "System" } else { "—" },
                    ),
                    Cell::pill(
                        if role.is_active {
                            PillTone::Ok
                        } else {
                            PillTone::Neutral
                        },
                        if role.is_active { "Active" } else { "Inactive" },
                    ),
                    Cell::num(role.member_count.to_string()),
                    // Counted against the CODE catalogue, the same 21 keys the
                    // dialog offers — never against whatever the row holds.
                    Cell::num(format!(
                        "{}/{}",
                        role.permissions.iter().filter(|key| is_known(key)).count(),
                        ALL_KEYS.len()
                    )),
                ],
            )
            .with_action(rsx! {
                div { class: "card-actions",
                    button {
                        class: "btn ghost sm",
                        disabled: busy.is_some(),
                        onclick: move |_| {
                            dialog_error.set(None);
                            dialog.set(Some(RoleDraft {
                                id: Some(for_edit.id),
                                name: for_edit.name.clone(),
                                description: for_edit.description.clone(),
                                is_active: for_edit.is_active,
                                is_system: for_edit.is_system,
                                // Unknown keys cannot be checked (they are not
                                // in the catalogue) and the backend drops them
                                // on write anyway.
                                keys: for_edit
                                    .permissions
                                    .iter()
                                    .filter(|key| is_known(key))
                                    .cloned()
                                    .collect(),
                            }));
                        },
                        "Edit…"
                    }
                    if role.is_system {
                        span { class: "pill neutral", "System — update only" }
                    } else if role.member_count > 0 {
                        span { class: "pill neutral", "In use" }
                    } else {
                        button {
                            class: "btn ghost sm",
                            disabled: busy.is_some(),
                            onclick: move |_| {
                                pending_delete.set(Some(RoleConfirm {
                                    id: for_delete.id,
                                    name: for_delete.name.clone(),
                                }));
                            },
                            "Delete…"
                        }
                    }
                }
            })
        })
        .collect();

    let mut toggle_key = move |key: &'static str| {
        if let Some(mut draft) = dialog() {
            if draft.keys.contains(key) {
                draft.keys.remove(key);
            } else {
                draft.keys.insert(key.to_string());
            }
            dialog.set(Some(draft));
        }
    };

    let submit_role = move |_| {
        dialog_error.set(None);
        let Some(draft) = dialog() else {
            return;
        };
        let name = draft.name.trim().to_string();
        if name.is_empty() {
            dialog_error.set(Some("Enter a role name.".into()));
            return;
        }
        // The catalogue is code: anything outside ALL_KEYS is dropped here AND
        // at the backend (belt and braces), so a stale table row can never
        // widen a role through this screen.
        let keys: Vec<String> = draft
            .keys
            .iter()
            .filter(|key| is_known(key))
            .cloned()
            .collect();
        let description = draft.description.trim().to_string();
        match draft.id {
            None => on_create.call((name, description, keys)),
            Some(id) => on_update.call((id, name, description, draft.is_active, keys)),
        }
        dialog.set(None);
    };

    let editing = dialog();
    let groups = perm_groups();

    rsx! {
        PageHead {
            title: "Roles",
            sub: Some("A role's permission set applies to every member of every project that uses it, immediately on save.".into()),
            button {
                class: "btn",
                disabled: busy.is_some(),
                onclick: move |_| on_reload.call(()),
                "Refresh"
            }
            button {
                class: "btn primary",
                disabled: busy.is_some(),
                onclick: move |_| {
                    dialog_error.set(None);
                    dialog.set(Some(RoleDraft {
                        id: None,
                        name: String::new(),
                        description: String::new(),
                        is_active: true,
                        is_system: false,
                        keys: BTreeSet::new(),
                    }));
                },
                "Create role…"
            }
        }

        if is_sqlite {
            ServerBanner { tone: PillTone::Warn, text: SQLITE_MIRROR_TEXT.to_string() }
        }

        Card {
            title: "Role catalogue".to_string(),
            hint: Some("System roles come with the schema: they can be updated, never deleted. A role with members cannot be deleted either — remove its members first.".into()),
            flush: true,
            if !loaded {
                Skeleton { rows: 4 }
            } else if roles.is_empty() {
                EmptyState {
                    title: "No project roles yet".to_string(),
                    detail: Some("Create a role, tick the permissions it grants, then assign it on the Members screen.".into()),
                }
            } else {
                Table {
                    columns: vec![
                        "Key".into(),
                        "Name".into(),
                        "System".into(),
                        "Active".into(),
                        "Members".into(),
                        "Permissions".into(),
                    ],
                    rows: role_rows,
                    wide: true,
                }
            }
        }

        if let Some(draft) = editing {
            Dialog {
                title: if draft.id.is_some() {
                    format!("Edit role {}", draft.name)
                } else {
                    "Create a project role".to_string()
                },
                detail: Some("The permission set applies to every member immediately after saving.".into()),
                on_close: move |_| dialog.set(None),
                children: rsx! {
                    if let Some(error) = dialog_error() {
                        div { class: "banner bad", role: "alert",
                            span { class: "dot", "aria-hidden": "true" }
                            span { class: "banner-text", "{error}" }
                        }
                    }
                    Field {
                        label: "Role name".to_string(),
                        TextInput {
                            value: "{draft.name}",
                            aria_label: Some("Role name".into()),
                            oninput: move |value| {
                                if let Some(mut next) = dialog() {
                                    next.name = value;
                                    dialog.set(Some(next));
                                }
                            },
                        }
                    }
                    Field {
                        label: "Description".to_string(),
                        hint: Some("One line on what this role is for.".into()),
                        TextInput {
                            value: "{draft.description}",
                            aria_label: Some("Description".into()),
                            oninput: move |value| {
                                if let Some(mut next) = dialog() {
                                    next.description = value;
                                    dialog.set(Some(next));
                                }
                            },
                        }
                    }
                    Checkbox {
                        label: "Active (assignable to members)".to_string(),
                        checked: draft.is_active,
                        onchange: move |checked| {
                            if let Some(mut next) = dialog() {
                                next.is_active = checked;
                                dialog.set(Some(next));
                            }
                        },
                    }
                    div { style: "display:flex; flex-direction:column; gap:4px; padding-top:8px;",
                        p { class: "field-hint",
                            "Permissions come from the code catalogue ({ALL_KEYS_LEN} keys). Reserved keys stay assignable for migration continuity, but the server does not enforce them yet."
                        }
                        for (group, keys) in groups.into_iter() {
                            div { key: "{group}",
                                span { class: "field-label", "{group}" }
                                div { style: "display:flex; flex-direction:column; gap:2px; padding:4px 0;",
                                    for key in keys.into_iter() {
                                        Checkbox {
                                            key: "{key}",
                                            label: permission_checkbox_label(key),
                                            checked: draft.keys.contains(key),
                                            onchange: move |_| toggle_key(key),
                                        }
                                    }
                                }
                            }
                        }
                    }
                },
                footer: Some(rsx! {
                    button {
                        class: "btn",
                        r#type: "button",
                        disabled: busy.is_some(),
                        onclick: move |_| dialog.set(None),
                        "Cancel"
                    }
                    button {
                        class: "btn primary",
                        r#type: "button",
                        disabled: busy.is_some(),
                        onclick: submit_role,
                        if draft.id.is_some() {
                            if busy == Some("roles.update") { "Saving…" } else { "Save role" }
                        } else if busy == Some("roles.create") {
                            "Creating…"
                        } else {
                            "Create role"
                        }
                    }
                }),
            }
        }

        ConfirmDialog {
            open: pending_delete().is_some(),
            title: match pending_delete() {
                Some(role) => format!("Delete role {}", role.name),
                None => String::new(),
            },
            message: match pending_delete() {
                Some(role) => format!(
                    "The role \"{}\" and its permission set disappear. Only a role with no members can be deleted; this cannot be undone.",
                    role.name
                ),
                None => String::new(),
            },
            confirm_label: "Delete role".to_string(),
            danger: true,
            busy: busy.is_some(),
            on_confirm: move |_| {
                let which = pending_delete();
                pending_delete.set(None);
                if let Some(role) = which {
                    on_delete.call(role.id);
                }
            },
            on_cancel: move |_| pending_delete.set(None),
        }
    }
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

#[component]
fn AccountsPage(
    is_sqlite: bool,
    can_manage: bool,
    users: Vec<core::AppUser>,
    loaded: bool,
    busy: Option<&'static str>,
    on_reload: EventHandler<()>,
    on_create: EventHandler<(String, String, AppRole, String)>,
    on_update: EventHandler<(i64, String, AppRole, bool)>,
    on_reset_password: EventHandler<(i64, String, String)>,
    on_unlock: EventHandler<i64>,
    on_revoke_all: EventHandler<(i64, String)>,
    on_view_sessions: EventHandler<(i64, String)>,
) -> Element {
    let mut create_open = use_signal(|| false);
    let mut new_username = use_signal(String::new);
    let mut new_display = use_signal(String::new);
    let mut new_password = use_signal(String::new);
    let mut new_role = use_signal(|| AppRole::Operator);
    let mut create_error = use_signal(|| None::<String>);

    let mut edit_for = use_signal(|| None::<core::AppUser>);
    let mut edit_display = use_signal(String::new);
    let mut edit_role = use_signal(|| AppRole::Operator);
    let mut edit_active = use_signal(|| false);
    let mut edit_error = use_signal(|| None::<String>);
    let mut edit_confirm = use_signal(|| None::<UserEditConfirm>);

    let mut reset_for = use_signal(|| None::<core::AppUser>);
    let mut reset_password = use_signal(String::new);
    let mut reset_error = use_signal(|| None::<String>);
    let mut reset_confirm = use_signal(|| None::<UserResetConfirm>);

    let mut revoke_for = use_signal(|| None::<core::AppUser>);

    if !can_manage {
        return rsx! {
            PageHead {
                title: "App accounts",
                sub: Some("Who signs in to the WMS application".into()),
            }
            Forbidden {
                title: "This screen needs the users.manage permission.",
                detail: Some(
                    "Your manager roles do not grant it; ask a SuperAdmin to assign it.".into(),
                ),
            }
        };
    }

    let now = Utc::now();

    let user_rows: Vec<Row> = users
        .iter()
        .map(|user| {
            // Same three-state pill the admin accounts use: a locked-but-active
            // account is neither Active nor Disabled, and the pill says which.
            let state = if !user.is_active {
                (PillTone::Neutral, "Disabled")
            } else if user.locked_until.is_some_and(|until| until > now) {
                (PillTone::Warn, "Locked")
            } else {
                (PillTone::Ok, "Active")
            };
            let for_edit = user.clone();
            let for_reset = user.clone();
            let for_unlock = user.id;
            let for_revoke = user.clone();
            let for_sessions = (user.id, user.username.clone());
            let can_unlock =
                user.locked_until.is_some_and(|until| until > now) || user.failed_attempts > 0;
            Row::new(
                user.id.to_string(),
                vec![
                    Cell::text(user.username.clone()),
                    Cell::text(user.display_name.clone()),
                    Cell::pill(
                        if user.role == AppRole::Admin {
                            PillTone::Info
                        } else {
                            PillTone::Neutral
                        },
                        user.role.as_str(),
                    ),
                    Cell::pill(state.0, state.1),
                    Cell::num(user.failed_attempts.to_string()),
                    Cell::wrapped(if user.project_codes.is_empty() {
                        "—".into()
                    } else {
                        user.project_codes.join(", ")
                    }),
                    Cell::text(
                        user.last_login_at
                            .map(fmt_utc)
                            .unwrap_or_else(|| "Never".into()),
                    ),
                ],
            )
            .with_action(rsx! {
                div { class: "card-actions",
                    button {
                        class: "btn ghost sm",
                        disabled: busy.is_some(),
                        onclick: move |_| {
                            edit_error.set(None);
                            edit_for.set(Some(for_edit.clone()));
                            edit_display.set(for_edit.display_name.clone());
                            edit_role.set(for_edit.role);
                            edit_active.set(for_edit.is_active);
                        },
                        "Edit…"
                    }
                    button {
                        class: "btn ghost sm",
                        disabled: busy.is_some(),
                        onclick: move |_| {
                            reset_error.set(None);
                            reset_password.set(String::new());
                            reset_for.set(Some(for_reset.clone()));
                        },
                        "Reset password…"
                    }
                    if can_unlock {
                        // Unlocking is not destructive: one press, no dialog.
                        button {
                            class: "btn ghost sm",
                            disabled: busy.is_some(),
                            onclick: move |_| on_unlock.call(for_unlock),
                            "Unlock"
                        }
                    }
                    button {
                        class: "btn ghost sm",
                        disabled: busy.is_some(),
                        onclick: move |_| revoke_for.set(Some(for_revoke.clone())),
                        "Revoke sessions…"
                    }
                    button {
                        class: "btn ghost sm",
                        disabled: busy.is_some(),
                        onclick: move |_| on_view_sessions.call(for_sessions.clone()),
                        "View sessions"
                    }
                }
            })
        })
        .collect();

    let submit_create = move |_| {
        create_error.set(None);
        let name = new_username().trim().to_string();
        let display = new_display().trim().to_string();
        let pass = new_password();
        if name.is_empty() || pass.chars().count() < 8 {
            create_error.set(Some(
                "A username is required and the password needs at least 8 characters.".into(),
            ));
            return;
        }
        on_create.call((name, display, new_role(), pass));
        // The dialog closes now and the password is dropped: the toast reports
        // the outcome, and a duplicate-name failure is re-openable without the
        // secret sitting in a box (the admin dialog's exact contract).
        new_password.set(String::new());
        new_username.set(String::new());
        new_display.set(String::new());
        new_role.set(AppRole::Operator);
        create_open.set(false);
    };

    let submit_edit = move |_| {
        edit_error.set(None);
        let Some(user) = edit_for() else {
            return;
        };
        let display = edit_display().trim().to_string();
        if display.is_empty() {
            edit_error.set(Some("Enter a display name.".into()));
            return;
        }
        let role = edit_role();
        let active = edit_active();
        let deactivate = user.is_active && !active;
        let demote = user.role == AppRole::Admin && role == AppRole::Operator;
        if deactivate || demote {
            edit_confirm.set(Some(UserEditConfirm {
                id: user.id,
                username: user.username.clone(),
                display_name: display,
                role,
                is_active: active,
                deactivate,
                demote,
            }));
        } else {
            on_update.call((user.id, display, role, active));
            edit_for.set(None);
        }
    };

    let confirm_edit = move |_| {
        let Some(next) = edit_confirm() else {
            return;
        };
        edit_confirm.set(None);
        edit_for.set(None);
        on_update.call((next.id, next.display_name, next.role, next.is_active));
    };

    let submit_reset = move |_| {
        reset_error.set(None);
        let Some(user) = reset_for() else {
            return;
        };
        let pass = reset_password();
        if pass.chars().count() < 8 {
            reset_error.set(Some("The new password needs at least 8 characters.".into()));
            return;
        }
        // Cleared NOW, before the confirm: even a cancelled confirmation
        // leaves no password sitting in the field.
        reset_password.set(String::new());
        reset_confirm.set(Some(UserResetConfirm {
            id: user.id,
            username: user.username.clone(),
            password: pass,
        }));
    };

    let confirm_reset = move |_| {
        let Some(next) = reset_confirm() else {
            return;
        };
        reset_confirm.set(None);
        reset_for.set(None);
        on_reset_password.call((next.id, next.username, next.password));
    };

    // The edit confirm's words are assembled before rsx: two flags joining
    // into one sentence is a let, not markup.
    let edit_pending = edit_confirm();
    let (edit_confirm_title, edit_confirm_message) = match edit_pending {
        Some(ref next) => {
            let mut parts = Vec::new();
            if next.deactivate {
                parts.push("the account can no longer sign in to the application");
            }
            if next.demote {
                parts.push("the account loses every admin-only capability");
            }
            (
                format!("Apply changes to {}?", next.username),
                format!(
                    "Saving takes effect immediately: {}. The backend still refuses to weaken the last active Admin — this dialog cannot override that guard.",
                    parts.join(" and ")
                ),
            )
        }
        None => (String::new(), String::new()),
    };

    let reset_pending = reset_confirm();

    rsx! {
        PageHead {
            title: "App accounts",
            sub: Some("Separate from the manager admins (Admin accounts) — the two stores are never mixed.".into()),
            button {
                class: "btn",
                disabled: busy.is_some(),
                onclick: move |_| on_reload.call(()),
                "Refresh"
            }
            button {
                class: "btn primary",
                disabled: busy.is_some(),
                onclick: move |_| {
                    create_error.set(None);
                    create_open.set(true);
                },
                "Create account"
            }
        }

        if is_sqlite {
            ServerBanner { tone: PillTone::Warn, text: SQLITE_MIRROR_TEXT.to_string() }
        }

        Card {
            title: "Accounts".to_string(),
            hint: Some("Failed sign-ins lock an account automatically; Unlock clears the counter. Resetting a password also clears the lockout and signs their devices out.".into()),
            flush: true,
            if !loaded {
                Skeleton { rows: 4 }
            } else if users.is_empty() {
                EmptyState {
                    title: "No application accounts".to_string(),
                    detail: Some("Create one with the button above; the account signs in to the WMS application, not to this manager.".into()),
                }
            } else {
                Table {
                    columns: vec![
                        "Username".into(),
                        "Display name".into(),
                        "Role".into(),
                        "State".into(),
                        "Failed".into(),
                        "Projects".into(),
                        "Last sign-in".into(),
                    ],
                    rows: user_rows,
                    wide: true,
                }
            }
        }

        if create_open() {
            Dialog {
                title: "Create an application account".to_string(),
                detail: Some("Signs in to the WMS application; never grants manager access.".into()),
                on_close: move |_| create_open.set(false),
                children: rsx! {
                    if let Some(error) = create_error() {
                        div { class: "banner bad", role: "alert",
                            span { class: "dot", "aria-hidden": "true" }
                            span { class: "banner-text", "{error}" }
                        }
                    }
                    Field {
                        label: "Username".to_string(),
                        TextInput {
                            value: "{new_username}",
                            aria_label: Some("Username".into()),
                            oninput: move |value| new_username.set(value),
                        }
                    }
                    Field {
                        label: "Display name".to_string(),
                        hint: Some("Empty means the username.".into()),
                        TextInput {
                            value: "{new_display}",
                            aria_label: Some("Display name".into()),
                            oninput: move |value| new_display.set(value),
                        }
                    }
                    Field {
                        label: "Password".to_string(),
                        hint: Some("8–256 characters.".into()),
                        TextInput {
                            value: "{new_password}",
                            password: true,
                            aria_label: Some("Password".into()),
                            oninput: move |value| new_password.set(value),
                        }
                    }
                    Field {
                        label: "Global role".to_string(),
                        hint: Some("Admin manages accounts and pickers; Operator works within their per-project roles (Members screen).".into()),
                        select {
                            class: "inp",
                            "aria-label": "Global role",
                            value: new_role().as_str().to_string(),
                            onchange: move |event| {
                                if let Ok(role) = event.value().parse::<AppRole>() {
                                    new_role.set(role);
                                }
                            },
                            for role in AppRole::ALL {
                                option {
                                    key: "{role.as_str()}",
                                    value: "{role.as_str()}",
                                    selected: new_role() == role,
                                    "{role.as_str()}"
                                }
                            }
                        }
                    }
                },
                footer: Some(rsx! {
                    button {
                        class: "btn",
                        r#type: "button",
                        disabled: busy.is_some(),
                        onclick: move |_| create_open.set(false),
                        "Cancel"
                    }
                    button {
                        class: "btn primary",
                        r#type: "button",
                        disabled: busy.is_some(),
                        onclick: submit_create,
                        if busy == Some("users.create") { "Creating…" } else { "Create account" }
                    }
                }),
            }
        }

        if let Some(user) = edit_for() {
            Dialog {
                title: format!("Edit {}", user.username),
                detail: Some("Display name, global role and the active flag save together.".into()),
                on_close: move |_| edit_for.set(None),
                children: rsx! {
                    if let Some(error) = edit_error() {
                        div { class: "banner bad", role: "alert",
                            span { class: "dot", "aria-hidden": "true" }
                            span { class: "banner-text", "{error}" }
                        }
                    }
                    Field {
                        label: "Display name".to_string(),
                        TextInput {
                            value: "{edit_display}",
                            aria_label: Some("Display name".into()),
                            oninput: move |value| edit_display.set(value),
                        }
                    }
                    Field {
                        label: "Global role".to_string(),
                        hint: Some("Demoting the last active Admin is refused by the backend.".into()),
                        select {
                            class: "inp",
                            "aria-label": "Global role",
                            value: edit_role().as_str().to_string(),
                            onchange: move |event| {
                                if let Ok(role) = event.value().parse::<AppRole>() {
                                    edit_role.set(role);
                                }
                            },
                            for role in AppRole::ALL {
                                option {
                                    key: "{role.as_str()}",
                                    value: "{role.as_str()}",
                                    selected: edit_role() == role,
                                    "{role.as_str()}"
                                }
                            }
                        }
                    }
                    Checkbox {
                        label: "Active (may sign in)".to_string(),
                        checked: edit_active(),
                        onchange: move |checked| edit_active.set(checked),
                    }
                },
                footer: Some(rsx! {
                    button {
                        class: "btn",
                        r#type: "button",
                        disabled: busy.is_some(),
                        onclick: move |_| edit_for.set(None),
                        "Cancel"
                    }
                    button {
                        class: "btn primary",
                        r#type: "button",
                        disabled: busy.is_some(),
                        onclick: submit_edit,
                        if busy == Some("users.update") { "Saving…" } else { "Save changes" }
                    }
                }),
            }
        }

        if let Some(user) = reset_for() {
            Dialog {
                title: format!("Reset the password of {}", user.username),
                detail: Some("Their current password stops working and their devices are signed out.".into()),
                on_close: move |_| reset_for.set(None),
                children: rsx! {
                    if let Some(error) = reset_error() {
                        div { class: "banner bad", role: "alert",
                            span { class: "dot", "aria-hidden": "true" }
                            span { class: "banner-text", "{error}" }
                        }
                    }
                    Field {
                        label: "New password".to_string(),
                        hint: Some("8–256 characters.".into()),
                        TextInput {
                            value: "{reset_password}",
                            password: true,
                            aria_label: Some("New password".into()),
                            oninput: move |value| reset_password.set(value),
                        }
                    }
                    p { class: "field-hint",
                        "Give the new password to the person through a channel you would trust with a key — this screen never shows it again."
                    }
                },
                footer: Some(rsx! {
                    button {
                        class: "btn",
                        r#type: "button",
                        disabled: busy.is_some(),
                        onclick: move |_| reset_for.set(None),
                        "Cancel"
                    }
                    button {
                        class: "btn primary",
                        r#type: "button",
                        disabled: busy.is_some(),
                        onclick: submit_reset,
                        "Set password…"
                    }
                }),
            }
        }

        ConfirmDialog {
            open: edit_confirm().is_some(),
            title: edit_confirm_title,
            message: edit_confirm_message,
            confirm_label: "Apply changes".to_string(),
            danger: true,
            busy: busy.is_some(),
            on_confirm: confirm_edit,
            on_cancel: move |_| edit_confirm.set(None),
        }

        ConfirmDialog {
            open: reset_confirm().is_some(),
            title: match reset_pending {
                Some(ref next) => format!("Set a new password for {}", next.username),
                None => String::new(),
            },
            message: match reset_pending {
                Some(ref next) => format!(
                    "{}'s current password stops working immediately and every device they are signed in on is signed out. Make sure they expect it.",
                    next.username
                ),
                None => String::new(),
            },
            confirm_label: "Set password".to_string(),
            danger: true,
            busy: busy.is_some(),
            on_confirm: confirm_reset,
            on_cancel: move |_| reset_confirm.set(None),
        }

        ConfirmDialog {
            open: revoke_for().is_some(),
            title: match revoke_for() {
                Some(ref user) => format!("Revoke every session of {}", user.username),
                None => String::new(),
            },
            message: match revoke_for() {
                Some(ref user) => format!(
                    "{} is signed out on every device immediately and must sign in again. Nothing else about the account changes.",
                    user.username
                ),
                None => String::new(),
            },
            confirm_label: "Revoke all sessions".to_string(),
            danger: true,
            busy: busy.is_some(),
            on_confirm: move |_| {
                let which = revoke_for();
                revoke_for.set(None);
                if let Some(user) = which {
                    on_revoke_all.call((user.id, user.username));
                }
            },
            on_cancel: move |_| revoke_for.set(None),
        }
    }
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

#[component]
fn SessionsPage(
    is_sqlite: bool,
    has_sessions_view: bool,
    has_users_manage: bool,
    sessions: Vec<core::OperatorSession>,
    filter_name: Option<String>,
    loaded: bool,
    busy: Option<&'static str>,
    on_reload: EventHandler<()>,
    on_revoke: EventHandler<(i64, String)>,
    on_clear_filter: EventHandler<()>,
) -> Element {
    let mut pending_revoke = use_signal(|| None::<SessionRevoke>);

    if !has_sessions_view && !has_users_manage {
        return rsx! {
            PageHead {
                title: "Sessions",
                sub: Some("Live sessions of the application accounts".into()),
            }
            Forbidden {
                title: "This screen needs the sessions.view and users.manage permissions.",
                detail: Some(
                    "Your manager roles do not grant them; ask a SuperAdmin to assign them.".into(),
                ),
            }
        };
    }
    // The backend lists sessions behind users.manage, not sessions.view. A
    // viewer holding only sessions.view can still REVOKE (by id), but there
    // is no list to point at — say exactly that instead of a generic refusal.
    if !has_users_manage {
        return rsx! {
            PageHead {
                title: "Sessions",
                sub: Some("Live sessions of the application accounts".into()),
            }
            Forbidden {
                title: "Reading the live session list needs the users.manage permission.",
                detail: Some(
                    "You hold sessions.view, which is enough to revoke a session — but the backend refuses to LIST sessions without users.manage, so there is nothing to point at. Ask a SuperAdmin for users.manage.".to_string(),
                ),
            }
        };
    }

    let card_title = match &filter_name {
        Some(name) => format!("Live sessions of {name}"),
        None => "Live sessions".to_string(),
    };

    let session_rows: Vec<Row> = sessions
        .iter()
        .map(|session| {
            let for_revoke = SessionRevoke {
                id: session.id,
                username: session.username.clone(),
                device: session
                    .device_label
                    .clone()
                    .unwrap_or_else(|| "Unnamed device".into()),
            };
            Row::new(
                session.id.to_string(),
                vec![
                    Cell::text(session.username.clone()),
                    Cell::text(session.device_label.clone().unwrap_or_else(|| "—".into())),
                    Cell::text(fmt_utc(session.issued_at)),
                    Cell::text(
                        session
                            .last_used_at
                            .map(fmt_utc)
                            .unwrap_or_else(|| "Never".into()),
                    ),
                    Cell::text(fmt_utc(session.access_expires_at)),
                    Cell::text(fmt_utc(session.refresh_expires_at)),
                ],
            )
            .with_action(rsx! {
                button {
                    class: "btn ghost sm",
                    disabled: busy.is_some(),
                    onclick: move |_| pending_revoke.set(Some(for_revoke.clone())),
                    "Revoke…"
                }
            })
        })
        .collect();

    rsx! {
        PageHead {
            title: "Sessions",
            sub: Some("Live sessions of the application accounts — where each sign-in came from and how long it may live. Tokens and their hashes are never shown.".into()),
            button {
                class: "btn",
                disabled: busy.is_some(),
                onclick: move |_| on_reload.call(()),
                "Refresh"
            }
        }

        if is_sqlite {
            ServerBanner { tone: PillTone::Warn, text: SQLITE_MIRROR_TEXT.to_string() }
        }

        if let Some(name) = filter_name {
            ServerBanner {
                tone: PillTone::Info,
                text: format!("Showing sessions of {name} only — set from the App accounts screen."),
                action_label: Some("Clear filter".into()),
                on_action: move |_| on_clear_filter.call(()),
            }
        }

        Card {
            title: card_title,
            hint: Some("Revoking signs that device out immediately; the person signs in again. Expiry columns come from the session row itself.".into()),
            flush: true,
            if !loaded {
                Skeleton { rows: 4 }
            } else if sessions.is_empty() {
                EmptyState {
                    title: "No live sessions".to_string(),
                    detail: Some("Sessions appear when an application account signs in — a revoked or expired one disappears from here.".into()),
                }
            } else {
                Table {
                    columns: vec![
                        "User".into(),
                        "Device".into(),
                        "Issued".into(),
                        "Last used".into(),
                        "Access expiry".into(),
                        "Refresh expiry".into(),
                    ],
                    rows: session_rows,
                    wide: true,
                }
            }
        }

        ConfirmDialog {
            open: pending_revoke().is_some(),
            title: match pending_revoke() {
                Some(revoke) => format!("Revoke {}'s session", revoke.username),
                None => String::new(),
            },
            message: match pending_revoke() {
                Some(revoke) => format!(
                    "The session on \"{}\" ends immediately — the application on that device is signed out and must sign in again.",
                    revoke.device
                ),
                None => String::new(),
            },
            confirm_label: "Revoke session".to_string(),
            danger: true,
            busy: busy.is_some(),
            on_confirm: move |_| {
                let which = pending_revoke();
                pending_revoke.set(None);
                if let Some(revoke) = which {
                    on_revoke.call((revoke.id, revoke.username));
                }
            },
            on_cancel: move |_| pending_revoke.set(None),
        }
    }
}

// ---------------------------------------------------------------------------
// My account — the signed-in manager's own session. No manager permission is
// required: a valid session is enough, exactly like the backend rule.
// ---------------------------------------------------------------------------

#[component]
fn MyAccountPage(
    username: String,
    role_label: String,
    expires_at: chrono::DateTime<Utc>,
    display_name: Option<String>,
    last_login: Option<chrono::DateTime<Utc>>,
    perms: BTreeSet<String>,
    busy: Option<&'static str>,
    on_change_password: EventHandler<(String, String)>,
) -> Element {
    let mut change_open = use_signal(|| false);
    let mut current = use_signal(String::new);
    let mut next = use_signal(String::new);
    let mut confirm_pw = use_signal(String::new);
    let mut change_error = use_signal(|| None::<String>);
    let display_text = display_name.clone().unwrap_or_else(|| username.clone());
    let last_login_text = last_login.map(fmt_utc).unwrap_or_else(|| "—".to_string());
    let perm_groups: Vec<(String, String)> = panel_perm_groups()
        .into_iter()
        .map(|(group, keys)| {
            let labels = keys
                .iter()
                .filter(|key| perms.contains(**key))
                .map(|key| panel_permission_label(key))
                .collect::<Vec<_>>()
                .join(", ");
            (group.to_string(), labels)
        })
        .collect();

    let submit_change = move |_| {
        change_error.set(None);
        let next_password = next();
        if next_password.chars().count() < 8 {
            change_error.set(Some("The new password needs at least 8 characters.".into()));
            return;
        }
        if next_password != confirm_pw() {
            change_error.set(Some(
                "The new password and its confirmation do not match.".into(),
            ));
            return;
        }
        on_change_password.call((current(), next_password));
        // Close NOW and drop every secret from the fields: the backend
        // revokes this session either way, so no field here has a future.
        current.set(String::new());
        next.set(String::new());
        confirm_pw.set(String::new());
        change_open.set(false);
    };

    rsx! {
        PageHead {
            title: "My account",
            sub: Some("The manager session this window holds, and its permissions.".into()),
        }

        div { class: "grid2",
            Card {
                title: "Session".to_string(),
                hint: Some("Signing out revokes this session; changing the password revokes every session of this account, this window's included.".into()),
                div { class: "kv",
                    dt { "Signed in as" }
                    dd { "{username}" }
                    dt { "Role" }
                    dd { "{role_label}" }
                    dt { "Session expires" }
                    dd { "{fmt_utc(expires_at)}" }
                    dt { "Tên hiển thị" }
                    dd { "{display_text}" }
                    dt { "Đăng nhập gần nhất" }
                    dd { "{last_login_text}" }
                }
            }

            Card {
                title: "Effective permissions".to_string(),
                hint: Some("Granted by your manager roles. The catalogue is code, so an unknown key can never appear here; app accounts' project permissions live on the Members screen.".into()),
                if perms.is_empty() {
                    EmptyState {
                        title: "No permissions granted".to_string(),
                        detail: Some("This account holds no manager permissions; screens will show refusals until a SuperAdmin grants some.".into()),
                    }
                } else {
                    div { class: "perm-items",
                        for group in perm_groups.iter() {
                            div { class: "perm-group-line", key: "{group.0}",
                                strong { "{group.0}: " }
                                span { class: "muted small", "{group.1}" }
                            }
                        }
                    }
                }
            }
        }

        Card {
            title: "Change password".to_string(),
            hint: Some("After a change every session is revoked and you sign in again. The window stays open so the confirmation can be read; nothing else answers until then.".into()),
            button {
                class: "btn primary",
                disabled: busy.is_some(),
                onclick: move |_| {
                    change_error.set(None);
                    current.set(String::new());
                    next.set(String::new());
                    confirm_pw.set(String::new());
                    change_open.set(true);
                },
                "Change password…"
            }
        }

        if change_open() {
            Dialog {
                title: "Change my password".to_string(),
                detail: Some("Every session of this account — this window's included — is revoked afterwards.".into()),
                on_close: move |_| change_open.set(false),
                children: rsx! {
                    if let Some(error) = change_error() {
                        div { class: "banner bad", role: "alert",
                            span { class: "dot", "aria-hidden": "true" }
                            span { class: "banner-text", "{error}" }
                        }
                    }
                    Field {
                        label: "Current password".to_string(),
                        TextInput {
                            value: "{current}",
                            password: true,
                            aria_label: Some("Current password".into()),
                            oninput: move |value| current.set(value),
                        }
                    }
                    Field {
                        label: "New password".to_string(),
                        hint: Some("8–256 characters.".into()),
                        TextInput {
                            value: "{next}",
                            password: true,
                            aria_label: Some("New password".into()),
                            oninput: move |value| next.set(value),
                        }
                    }
                    Field {
                        label: "Repeat the new password".to_string(),
                        TextInput {
                            value: "{confirm_pw}",
                            password: true,
                            aria_label: Some("Repeat the new password".into()),
                            oninput: move |value| confirm_pw.set(value),
                        }
                    }
                },
                footer: Some(rsx! {
                    button {
                        class: "btn",
                        r#type: "button",
                        disabled: busy.is_some(),
                        onclick: move |_| change_open.set(false),
                        "Cancel"
                    }
                    button {
                        class: "btn primary",
                        r#type: "button",
                        disabled: busy.is_some(),
                        onclick: submit_change,
                        if busy == Some("my.password") { "Changing…" } else { "Change password" }
                    }
                }),
            }
        }
    }
}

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
