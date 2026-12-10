use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use chrono::Utc;
use wms_core::manager::config::{ManagerConfig, default_data_dir};

use crate::core::{
    self, AdminDb, AdminGrants, AdminRoleRecord, AuthenticatedSession, SignInRequest,
};
use crate::platform::{self, MachineHealth};
use crate::service::ManagerService;

// ---------------------------------------------------------------------------
// Work plumbing: one shape for every action the buttons perform.
// ---------------------------------------------------------------------------

/// One action's blocking half. It receives the service by value and returns it
/// (possibly mutated — `save_config` changes the internal config) together
/// with what the UI should do about the result.
pub(super) type Work = Box<dyn FnOnce(ManagerService) -> (ManagerService, WorkOutcome) + Send>;

pub(super) struct WorkOutcome {
    pub(super) message: String,
    pub(super) is_error: bool,
    /// Re-read process/service status after the action (start/stop/config do).
    pub(super) refresh_status: bool,
    /// Re-read the backup history (a backup was created).
    pub(super) reload_backups: bool,
    /// Re-read the admin list (an admin was created or changed).
    pub(super) reload_admins: bool,
    /// Re-read the project list (a membership change moves member_count).
    pub(super) reload_projects: bool,
    /// Re-read the members of the selected project.
    pub(super) reload_members: bool,
    /// Re-read the project-role catalogue (a role was created/changed/deleted).
    pub(super) reload_roles: bool,
    /// Re-read the app accounts (an account was created or changed).
    pub(super) reload_users: bool,
    /// Re-read the live application sessions (one was revoked or a reset
    /// signed devices out).
    pub(super) reload_sessions: bool,
    /// Re-read the app-audit panel after a governance write. When the audit
    /// page is not open, the loaded flag drops so the next visit re-fetches.
    pub(super) reload_ws_audit: bool,
}

impl WorkOutcome {
    pub(super) fn new(message: impl Into<String>, is_error: bool) -> Self {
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

    pub(super) fn ok(message: impl Into<String>) -> Self {
        Self::new(message, false)
    }

    pub(super) fn error(message: impl Into<String>) -> Self {
        Self::new(message, true)
    }

    pub(super) fn from_result(result: Result<String, String>) -> Self {
        match result {
            Ok(message) => Self::ok(message),
            Err(message) => Self::error(message),
        }
    }

    /// An outcome for a governance write (members/roles/accounts/sessions).
    /// The server process is untouched, so the status/health follow-up would
    /// be pure overhead — only the written collection re-reads.
    pub(super) fn governance(result: Result<String, String>) -> Self {
        let mut outcome = Self::from_result(result);
        outcome.refresh_status = false;
        outcome
    }
}

// ---------------------------------------------------------------------------
// Blocking helpers. Each hops to the blocking pool and returns a plain result;
// none touch a signal, so they can be awaited from any task.
// ---------------------------------------------------------------------------

pub(super) async fn block_status(manager: ManagerService) -> Result<core::StatusOutput, String> {
    tokio::task::spawn_blocking(move || manager.status())
        .await
        .map_err(|join| format!("Status task failed: {join}"))
}

/// The health probe is an HTTP client call the service already provides; it
/// is async and must NOT run on the blocking pool.
pub(super) async fn block_health(config: ManagerConfig) -> (bool, Option<u128>) {
    ManagerService::probe_health(&config).await
}

/// Machine health reads Windows counters on a blocking thread; the first call
/// only primes the CPU sampler, so refresh takes a second reading 300 ms later
/// exactly like the .NET dashboard does.
pub(super) async fn block_machine() -> MachineHealth {
    tokio::task::spawn_blocking(platform::machine_health)
        .await
        .unwrap_or_else(|_| platform::machine_health())
}

pub(super) async fn block_perms(manager: ManagerService) -> Result<BTreeSet<String>, String> {
    tokio::task::spawn_blocking(move || {
        manager
            .db()
            .permissions(manager.session())
            .map_err(|error| error.to_string())
    })
    .await
    .map_err(|join| format!("Permission task failed: {join}"))?
}

pub(super) async fn block_stats(manager: ManagerService) -> Result<core::DashboardStats, String> {
    tokio::task::spawn_blocking(move || {
        manager
            .db()
            .stats(manager.session(), 14, 8)
            .map_err(|error| error.to_string())
    })
    .await
    .map_err(|join| format!("Stats task failed: {join}"))?
}

pub(super) async fn block_admin_roles(
    manager: ManagerService,
) -> Result<Vec<AdminRoleRecord>, String> {
    tokio::task::spawn_blocking(move || {
        manager
            .db()
            .admin_roles(manager.session())
            .map_err(|error| error.to_string())
    })
    .await
    .map_err(|join| format!("Role task failed: {join}"))?
}

pub(super) async fn block_admin_grants(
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

pub(super) async fn block_audit_page(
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

pub(super) async fn block_my_admin(
    manager: ManagerService,
) -> Result<Option<core::AdminUser>, String> {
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

pub(super) async fn block_admins(manager: ManagerService) -> Result<Vec<core::AdminUser>, String> {
    tokio::task::spawn_blocking(move || {
        manager
            .db()
            .list_admins(manager.session())
            .map_err(|error| error.to_string())
    })
    .await
    .map_err(|join| format!("Admin task failed: {join}"))?
}

pub(super) async fn block_backups(
    manager: ManagerService,
) -> Result<Vec<core::BackupRecord>, String> {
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

pub(super) async fn block_projects(
    manager: ManagerService,
) -> Result<Vec<core::ProjectLite>, String> {
    tokio::task::spawn_blocking(move || {
        manager
            .db()
            .list_projects(manager.session())
            .map_err(|error| error.to_string())
    })
    .await
    .map_err(|join| format!("Project task failed: {join}"))?
}

pub(super) async fn block_members(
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

pub(super) async fn block_projects_of_user(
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

pub(super) async fn block_pick_users(
    manager: ManagerService,
) -> Result<Vec<core::AppUserLite>, String> {
    tokio::task::spawn_blocking(move || {
        manager
            .db()
            .assignable_users(manager.session())
            .map_err(|error| error.to_string())
    })
    .await
    .map_err(|join| format!("Account picker task failed: {join}"))?
}

pub(super) async fn block_pick_roles(
    manager: ManagerService,
) -> Result<Vec<core::AppRoleLite>, String> {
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
pub(super) async fn block_roles(
    manager: ManagerService,
) -> Result<Vec<core::AppRoleRecord>, String> {
    tokio::task::spawn_blocking(move || {
        manager
            .db()
            .list_app_roles(manager.session(), true)
            .map_err(|error| error.to_string())
    })
    .await
    .map_err(|join| format!("Role task failed: {join}"))?
}

pub(super) async fn block_users(manager: ManagerService) -> Result<Vec<core::AppUser>, String> {
    tokio::task::spawn_blocking(move || {
        manager
            .db()
            .list_app_users(manager.session())
            .map_err(|error| error.to_string())
    })
    .await
    .map_err(|join| format!("Account task failed: {join}"))?
}

pub(super) async fn block_sessions(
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
pub(super) async fn block_ws_audit(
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

/// Open the admin database: the injected PostgreSQL handle provided by the
/// launcher. `migrate` runs here because a fresh database has no schema and
/// every later call needs it; migration is idempotent.
pub(super) async fn open_db(
    injected: Option<AdminDb>,
    _data_dir: PathBuf,
) -> Result<AdminDb, String> {
    tokio::task::spawn_blocking(move || -> Result<AdminDb, String> {
        let mut db = injected.ok_or_else(|| {
            "PostgreSQL connection URL is required (--postgres-url or WMS_MANAGER_DATABASE_URL)."
                .to_string()
        })?;
        db.migrate().map_err(|error| error.to_string())?;
        Ok(db)
    })
    .await
    .map_err(|join| format!("Database task failed: {join}"))?
}

pub(super) async fn count_admins(
    injected: Option<AdminDb>,
    data_dir: PathBuf,
) -> Result<i64, String> {
    let db = open_db(injected, data_dir).await?;
    tokio::task::spawn_blocking(move || db.admin_count().map_err(|error| error.to_string()))
        .await
        .map_err(|join| format!("Database task failed: {join}"))?
}

pub(super) async fn resume_with(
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

pub(super) async fn authenticate_with(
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

/// The data directory a context path stands for.
pub(super) fn context_data_dir(context_path: Option<&Path>) -> PathBuf {
    context_path
        .map(Path::to_path_buf)
        .unwrap_or_else(default_data_dir)
}

pub(super) fn fmt_utc(time: chrono::DateTime<Utc>) -> String {
    time.format("%Y-%m-%d %H:%M UTC").to_string()
}

/// Instants come back as unix seconds; an unrepresentable one degrades to the
/// raw number instead of hiding the row.
pub(super) fn fmt_unix(seconds: i64) -> String {
    chrono::DateTime::from_timestamp(seconds, 0)
        .map(fmt_utc)
        .unwrap_or_else(|| format!("{seconds} (unix)"))
}

pub(super) fn fmt_bytes(size: i64) -> String {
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

pub(super) fn next_toast_id() -> u64 {
    static SEQ: AtomicU64 = AtomicU64::new(1);
    SEQ.fetch_add(1, Ordering::Relaxed)
}
