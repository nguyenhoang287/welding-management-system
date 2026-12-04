#[cfg(test)]
pub(crate) mod conformance;
pub(crate) mod postgres;
pub(crate) mod sqlite;
mod workspace;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use wms_core::manager as manager_rules;

pub use crate::error::{Error, Result};
use crate::platform;

pub use manager_rules::backup::BackupDecision;
pub use manager_rules::config::ManagerConfig;
pub use manager_rules::process::StartDecision;
pub use platform::ProcessState;
pub use wms_core::manager::{access, backup, config, path, process};
pub use workspace::{
    AppRoleLite, AppRoleRecord, AppUser, AppUserLite, AppUserUpdateOutcome, Membership,
    OperatorSession, ProjectLite, UserProject, WorkspaceAudit, WorkspaceAuditPage,
};

pub const ADMIN_DB_FILE: &str = "admin.db";
pub const MANAGER_CONFIG_FILE: &str = "manager.json";
pub const PROCESS_STATE_KEY: &str = "wms.server.process";
pub const MIGRATION_LOCK_KEY: &str = "admin.migration.lock";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AdminUser {
    pub id: i64,
    pub username: String,
    pub display_name: String,
    pub password_hash: String,
    pub is_active: bool,
    pub is_superadmin: bool,
    pub failed_attempts: u32,
    pub locked_until: Option<DateTime<Utc>>,
    pub last_login_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

/// A panel role as the AdminUsers form needs it: the catalogue row plus the
/// keys it grants and how many admins currently hold it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AdminRoleRecord {
    pub id: i64,
    pub name: String,
    pub description: String,
    pub is_system: bool,
    pub permissions: std::collections::BTreeSet<String>,
    pub member_count: i64,
}

/// The grant set of one admin, for the editor form.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AdminGrants {
    pub roles: Vec<i64>,
    pub direct_permissions: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Session {
    pub id: i64,
    pub user_id: i64,
    pub username: String,
    pub is_superadmin: bool,
    pub expires_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AuditEntry {
    pub id: i64,
    pub actor_id: Option<i64>,
    pub actor_name: String,
    pub action: String,
    pub target: Option<String>,
    pub detail: Option<String>,
    pub created_at: DateTime<Utc>,
}

/// One day of a dashboard trend series. Oldest first, with missing days
/// inserted as zero by wms_core::manager::zero_fill.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DayPoint {
    pub day: chrono::NaiveDate,
    pub count: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ActiveProject {
    pub code: String,
    pub name: String,
    pub welds: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AdminAuditPage {
    pub items: Vec<AuditEntry>,
    pub total: i64,
    pub page: u32,
    pub page_count: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FailedSignIn {
    pub who: String,
    pub reason: String,
    /// Local UI formats this with the panel timezone; stored as UTC.
    pub at: chrono::DateTime<chrono::Utc>,
}

/// The panel dashboard reads the SAME live database as the .NET panel. Each
/// counter has its own Option: one missing or broken operational table blanks
/// one card, never the whole page (Dashboard.razor's per-card isolation).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DashboardStats {
    pub projects: Option<i64>,
    pub members: Option<i64>,
    pub app_users: Option<i64>,
    pub active_users: Option<i64>,
    pub welders: Option<i64>,
    pub items: Option<i64>,
    pub welds: Option<i64>,
    pub drawings: Option<i64>,
    pub ndt: Option<i64>,
    pub open_punch: Option<i64>,
    pub audit_series: Vec<DayPoint>,
    pub weld_series: Vec<DayPoint>,
    pub sign_in_series: Vec<DayPoint>,
    pub active_projects: Vec<ActiveProject>,
    pub failed_sign_ins: Vec<FailedSignIn>,
    pub unavailable: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BackupRecord {
    pub id: i64,
    pub file_path: String,
    pub sha256: String,
    pub size_bytes: i64,
    pub database_name: String,
    pub created_at: DateTime<Utc>,
    pub actor_id: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SignInRequest {
    pub username: String,
    pub password: String,
    pub remember: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ServiceCommand {
    Start,
    Stop,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupOptions {
    pub database_name: String,
    pub production_confirmed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ServiceSnapshot {
    pub name: String,
    pub status: String,
    pub exists: bool,
    pub running: bool,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StatusOutput {
    pub configured: bool,
    pub executable_found: bool,
    pub process: Option<ProcessState>,
    pub process_alive: bool,
    pub process_owned: bool,
    pub postgres: ServiceSnapshot,
    pub config_valid: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServiceControlResult {
    pub service: ServiceSnapshot,
    pub message: String,
}

/// Which store an `AdminDb` instance is talking to. The UI shows it next to the
/// admin count so an operator can tell a rollback SQLite store from the panel's
/// PostgreSQL tables at a glance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AdminBackend {
    Sqlite,
    Postgres,
}

/// Everything a launcher needs to build the right `AdminDb`.
///
/// <para>The CLI/UI pass `--postgres-url` (`WMS_MANAGER_DATABASE_URL`) through;
/// when the URL is present and not blank the manager talks to the WMS.Admin
/// `admin_*` PostgreSQL tables, otherwise it falls back to the SQLite rollback
/// file in `data_dir`. The choice is made once, here — every backend keeps its
/// own sessions and never migrates between them.</para>
#[derive(Debug, Clone, Default)]
pub struct AdminDbContext {
    pub data_dir: PathBuf,
    /// `postgres://user:password@host:port/database` or the .NET/Npgsql
    /// `Host=...;Port=...;Database=...;Username=...;Password=...` form used by
    /// the rest of this repository (`WMS_TEST_CONNECTION`, panel appsettings).
    pub postgres_url: Option<String>,
}

enum Backend {
    Sqlite(std::sync::Mutex<rusqlite::Connection>),
    Postgres(postgres::PgAdminStore),
}

/// The admin store of the manager — SQLite rollback file, or the PostgreSQL
/// tables shared with the WMS.Admin panel.
///
/// <para>Both backends implement the same operations with the same rules: the
/// PBKDF2 hash format and iteration count, the permission catalogue (code, not
/// rows), the last-active-SuperAdmin guards, append-only audit, and the
/// `admin_schema_migration` ledger on PostgreSQL (0001's checksum must equal
/// what the .NET panel recorded). Old sessions are NOT migrated — a freshly
/// constructed PostgreSQL backend starts with zero sessions by design.</para>
///
/// <para>Every method is synchronous and safe to call from a blocking thread
/// (`tokio::task::spawn_blocking`, CLI). Calling them from inside an async task
/// running on the manager's own current-thread runtime is refused by Tokio.</para>
#[derive(Clone)]
pub struct AdminDb {
    backend: Arc<Backend>,
}

impl AdminDb {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let connection = rusqlite::Connection::open(path)?;
        connection.execute_batch(
            "PRAGMA foreign_keys=ON;
             PRAGMA busy_timeout=5000;",
        )?;
        Ok(Self {
            backend: Arc::new(Backend::Sqlite(std::sync::Mutex::new(connection))),
        })
    }

    /// Connect to the WMS.Admin PostgreSQL tables. The URL may be the sqlx form
    /// (`postgres://…`) or the .NET connection-string form this repository uses
    /// elsewhere. The connection is established immediately so a wrong host,
    /// password or database fails here, not on the first UI click.
    pub fn connect_postgres(url: &str) -> Result<Self> {
        Ok(Self {
            backend: Arc::new(Backend::Postgres(postgres::PgAdminStore::connect(url)?)),
        })
    }

    /// SQLite file in `data_dir`, unless `postgres_url` selects the PostgreSQL
    /// backend. Same shape as the CLI's `open_admin_db(data_dir, url)` helper.
    pub fn open_for(data_dir: &Path, postgres_url: Option<&str>) -> Result<Self> {
        match postgres_url.map(str::trim).filter(|url| !url.is_empty()) {
            Some(url) => Self::connect_postgres(url),
            None => Self::open(&data_dir.join(ADMIN_DB_FILE)),
        }
    }

    /// Same as [`AdminDb::open_for`], driven by the context the UI receives.
    pub fn from_context(context: &AdminDbContext) -> Result<Self> {
        Self::open_for(&context.data_dir, context.postgres_url.as_deref())
    }

    pub fn backend(&self) -> AdminBackend {
        match &*self.backend {
            Backend::Sqlite(_) => AdminBackend::Sqlite,
            Backend::Postgres(_) => AdminBackend::Postgres,
        }
    }

    /// Raw SQLite access for the SQLite backend's tests. Production code goes
    /// through the dispatched methods; requesting it on the PostgreSQL backend
    /// is a programming error, not a runtime condition.
    #[cfg(test)]
    pub(crate) fn connection(&self) -> std::sync::MutexGuard<'_, rusqlite::Connection> {
        match &*self.backend {
            Backend::Sqlite(connection) => sqlite::lock(connection),
            Backend::Postgres(_) => {
                panic!("SQLite connection requested while the PostgreSQL backend is active")
            }
        }
    }

    pub fn migrate(&mut self) -> Result<Vec<String>> {
        match &*self.backend {
            Backend::Sqlite(connection) => sqlite::migrate(connection),
            Backend::Postgres(store) => store.migrate(),
        }
    }

    pub fn admin_count(&self) -> Result<i64> {
        match &*self.backend {
            Backend::Sqlite(connection) => sqlite::admin_count(connection),
            Backend::Postgres(store) => store.admin_count(),
        }
    }

    pub fn create_first_superadmin(
        &mut self,
        username: &str,
        password: &str,
        display_name: &str,
    ) -> Result<i64> {
        match &*self.backend {
            Backend::Sqlite(connection) => {
                sqlite::create_first_superadmin(connection, username, password, display_name)
            }
            Backend::Postgres(store) => {
                store.create_first_superadmin(username, password, display_name)
            }
        }
    }

    pub fn authenticate(&mut self, request: &SignInRequest) -> Result<AuthenticatedSession> {
        match &*self.backend {
            Backend::Sqlite(connection) => sqlite::authenticate(connection, request),
            Backend::Postgres(store) => store.authenticate(request),
        }
    }

    pub fn resume_session(&self, session_id: i64, token: &str) -> Result<Session> {
        match &*self.backend {
            Backend::Sqlite(connection) => sqlite::resume_session(connection, session_id, token),
            Backend::Postgres(store) => store.resume_session(session_id, token),
        }
    }

    pub fn logout(&self, session: &Session) -> Result<()> {
        match &*self.backend {
            Backend::Sqlite(connection) => sqlite::logout(connection, session),
            Backend::Postgres(store) => store.logout(session),
        }
    }

    pub fn permissions(&self, session: &Session) -> Result<std::collections::BTreeSet<String>> {
        match &*self.backend {
            Backend::Sqlite(connection) => sqlite::permissions(connection, session),
            Backend::Postgres(store) => store.permissions(session),
        }
    }

    pub fn ensure_permission(&self, session: &Session, permission: &str) -> Result<()> {
        if access::can(&self.permissions(session)?, permission) {
            Ok(())
        } else {
            Err(Error::Message(format!("Missing permission: {permission}")))
        }
    }

    pub fn list_admins(&self, actor: &Session) -> Result<Vec<AdminUser>> {
        match &*self.backend {
            Backend::Sqlite(connection) => sqlite::list_admins(connection, actor),
            Backend::Postgres(store) => store.list_admins(actor),
        }
    }

    pub fn create_admin(
        &mut self,
        actor: &Session,
        username: &str,
        password: &str,
        display_name: &str,
        is_superadmin: bool,
    ) -> Result<i64> {
        if actor.user_id <= 0 || actor.username.trim().is_empty() || actor.expires_at <= Utc::now()
        {
            return Err(Error::Message("A valid admin session is required.".into()));
        }
        match &*self.backend {
            Backend::Sqlite(connection) => sqlite::create_admin(
                connection,
                actor,
                username,
                password,
                display_name,
                is_superadmin,
            ),
            Backend::Postgres(store) => {
                store.create_admin(actor, username, password, display_name, is_superadmin)
            }
        }
    }

    pub fn update_admin(
        &mut self,
        actor: &Session,
        target_id: i64,
        display_name: &str,
        is_active: bool,
        is_superadmin: bool,
    ) -> Result<()> {
        if actor.user_id <= 0 || actor.username.trim().is_empty() || actor.expires_at <= Utc::now()
        {
            return Err(Error::Message("A valid admin session is required.".into()));
        }
        let display_name = workspace::sanitized_display_name(display_name)?;
        match &*self.backend {
            Backend::Sqlite(connection) => sqlite::update_admin(
                connection,
                actor,
                target_id,
                &display_name,
                is_active,
                is_superadmin,
            ),
            Backend::Postgres(store) => {
                store.update_admin(actor, target_id, &display_name, is_active, is_superadmin)
            }
        }
    }

    /// Port of AdminUsersService.ResetPasswordAsync: the same PasswordRules,
    /// a production-cost hash, all sessions revoked, one audit fact.
    pub fn reset_admin_password(
        &mut self,
        actor: &Session,
        target_id: i64,
        new_password: &str,
    ) -> Result<()> {
        if actor.user_id <= 0 || actor.username.trim().is_empty() || actor.expires_at <= Utc::now()
        {
            return Err(Error::Message("A valid admin session is required.".into()));
        }
        wms_core::security::validate_password(new_password).map_err(Error::Message)?;
        let hash = hash_password(new_password)?;
        match &*self.backend {
            Backend::Sqlite(connection) => {
                sqlite::reset_admin_password(connection, actor, target_id, &hash)
            }
            Backend::Postgres(store) => store.reset_admin_password(actor, target_id, &hash),
        }
    }

    /// Port of AdminUsersService.UnlockAsync: clear the lockout counter and
    /// clock, audit the fact, and leave sessions alone (unlike a reset).
    pub fn unlock_admin(&self, actor: &Session, target_id: i64) -> Result<()> {
        match &*self.backend {
            Backend::Sqlite(connection) => sqlite::unlock_admin(connection, actor, target_id),
            Backend::Postgres(store) => store.unlock_admin(actor, target_id),
        }
    }

    pub fn stats(&self, actor: &Session, days: u32, limit: u32) -> Result<DashboardStats> {
        match &*self.backend {
            Backend::Sqlite(connection) => sqlite::stats(connection, actor, days, limit),
            Backend::Postgres(store) => store.stats(actor, days, limit),
        }
    }

    pub fn admin_roles(&self, actor: &Session) -> Result<Vec<AdminRoleRecord>> {
        match &*self.backend {
            Backend::Sqlite(connection) => sqlite::admin_roles(connection, actor),
            Backend::Postgres(store) => store.admin_roles(actor),
        }
    }

    pub fn admin_grants(&self, actor: &Session, target_id: i64) -> Result<AdminGrants> {
        match &*self.backend {
            Backend::Sqlite(connection) => sqlite::admin_grants(connection, actor, target_id),
            Backend::Postgres(store) => store.admin_grants(actor, target_id),
        }
    }

    /// Replace an admin's role/direct grants. Access changes revoke that
    /// admin's sessions so a token minted under the old grant set dies here.
    pub fn set_admin_grants(
        &mut self,
        actor: &Session,
        target_id: i64,
        role_ids: &[i64],
        direct_permissions: &[String],
    ) -> Result<()> {
        match &*self.backend {
            Backend::Sqlite(connection) => {
                sqlite::set_admin_grants(connection, actor, target_id, role_ids, direct_permissions)
            }
            Backend::Postgres(store) => {
                store.set_admin_grants(actor, target_id, role_ids, direct_permissions)
            }
        }
    }

    pub fn admin_audit_page(
        &self,
        actor: &Session,
        actor_id: Option<i64>,
        query: Option<&str>,
        page: u32,
        page_size: u32,
    ) -> Result<AdminAuditPage> {
        match &*self.backend {
            Backend::Sqlite(connection) => {
                sqlite::admin_audit_page(connection, actor, actor_id, query, page, page_size)
            }
            Backend::Postgres(store) => {
                store.admin_audit_page(actor, actor_id, query, page, page_size)
            }
        }
    }

    pub fn audit(&self, actor: &Session, limit: u32) -> Result<Vec<AuditEntry>> {
        if actor.user_id <= 0 || actor.expires_at <= Utc::now() {
            return Err(Error::Message("A valid admin session is required.".into()));
        }
        match &*self.backend {
            Backend::Sqlite(connection) => sqlite::audit(connection, actor, limit),
            Backend::Postgres(store) => store.audit(actor, limit),
        }
    }

    pub fn write_audit(
        &self,
        actor: &Session,
        action: &str,
        target: Option<&str>,
        detail: Option<&str>,
    ) -> Result<()> {
        if actor.user_id <= 0 || actor.expires_at <= Utc::now() {
            return Err(Error::Message("A valid admin session is required.".into()));
        }
        match &*self.backend {
            Backend::Sqlite(connection) => {
                sqlite::write_audit(connection, actor, action, target, detail)
            }
            Backend::Postgres(store) => store.write_audit(actor, action, target, detail),
        }
    }

    pub fn record_process(&self, state: &ProcessState) -> Result<()> {
        match &*self.backend {
            Backend::Sqlite(connection) => sqlite::record_process(connection, state),
            Backend::Postgres(store) => store.record_process(state),
        }
    }

    pub fn process_state(&self) -> Result<Option<ProcessState>> {
        match &*self.backend {
            Backend::Sqlite(connection) => sqlite::process_state(connection),
            Backend::Postgres(store) => store.process_state(),
        }
    }

    pub fn clear_process_state(&self) -> Result<()> {
        match &*self.backend {
            Backend::Sqlite(connection) => sqlite::clear_process_state(connection),
            Backend::Postgres(store) => store.clear_process_state(),
        }
    }

    pub fn load_config(&self) -> Result<ManagerConfig> {
        match &*self.backend {
            Backend::Sqlite(connection) => sqlite::load_config(connection),
            Backend::Postgres(store) => store.load_config(),
        }
    }

    pub fn save_config(&mut self, actor: &Session, config: &ManagerConfig) -> Result<()> {
        if actor.user_id <= 0 || actor.username.trim().is_empty() || actor.expires_at <= Utc::now()
        {
            return Err(Error::Message("A valid admin session is required.".into()));
        }
        match &*self.backend {
            Backend::Sqlite(connection) => sqlite::save_config(connection, actor, config),
            Backend::Postgres(store) => store.save_config(actor, config),
        }
    }

    pub fn record_backup(&self, actor: &Session, record: &BackupRecord) -> Result<()> {
        match &*self.backend {
            Backend::Sqlite(connection) => sqlite::record_backup(connection, actor, record),
            Backend::Postgres(store) => store.record_backup(actor, record),
        }
    }

    pub fn backups(&self, actor: &Session) -> Result<Vec<BackupRecord>> {
        match &*self.backend {
            Backend::Sqlite(connection) => sqlite::backups(connection, actor),
            Backend::Postgres(store) => store.backups(actor),
        }
    }

    pub fn find_user(&self, id: i64) -> Result<Option<AdminUser>> {
        match &*self.backend {
            Backend::Sqlite(connection) => sqlite::find_user(connection, id),
            Backend::Postgres(store) => store.find_user(id),
        }
    }

    pub fn list_projects(&self, actor: &Session) -> Result<Vec<ProjectLite>> {
        match &*self.backend {
            Backend::Sqlite(connection) => sqlite::workspace::list_projects(connection, actor),
            Backend::Postgres(store) => store.list_projects(actor),
        }
    }

    pub fn members_of(&self, actor: &Session, project_id: i64) -> Result<Vec<Membership>> {
        match &*self.backend {
            Backend::Sqlite(connection) => {
                sqlite::workspace::members_of(connection, actor, project_id)
            }
            Backend::Postgres(store) => store.members_of(actor, project_id),
        }
    }

    pub fn projects_of_user(&self, actor: &Session, user_id: i64) -> Result<Vec<UserProject>> {
        match &*self.backend {
            Backend::Sqlite(connection) => {
                sqlite::workspace::projects_of_user(connection, actor, user_id)
            }
            Backend::Postgres(store) => store.projects_of_user(actor, user_id),
        }
    }

    pub fn assignable_users(&self, actor: &Session) -> Result<Vec<AppUserLite>> {
        match &*self.backend {
            Backend::Sqlite(connection) => sqlite::workspace::assignable_users(connection, actor),
            Backend::Postgres(store) => store.assignable_users(actor),
        }
    }

    pub fn assignable_roles(&self, actor: &Session) -> Result<Vec<AppRoleLite>> {
        match &*self.backend {
            Backend::Sqlite(connection) => sqlite::workspace::assignable_roles(connection, actor),
            Backend::Postgres(store) => store.assignable_roles(actor),
        }
    }

    pub fn upsert_membership(
        &self,
        actor: &Session,
        user_id: i64,
        project_id: i64,
        role_id: i64,
    ) -> Result<()> {
        match &*self.backend {
            Backend::Sqlite(connection) => sqlite::workspace::upsert_membership(
                connection, actor, user_id, project_id, role_id,
            ),
            Backend::Postgres(store) => {
                store.upsert_membership(actor, user_id, project_id, role_id)
            }
        }
    }

    pub fn remove_membership(&self, actor: &Session, user_id: i64, project_id: i64) -> Result<()> {
        match &*self.backend {
            Backend::Sqlite(connection) => {
                sqlite::workspace::remove_membership(connection, actor, user_id, project_id)
            }
            Backend::Postgres(store) => store.remove_membership(actor, user_id, project_id),
        }
    }

    pub fn list_app_roles(
        &self,
        actor: &Session,
        include_inactive: bool,
    ) -> Result<Vec<AppRoleRecord>> {
        match &*self.backend {
            Backend::Sqlite(connection) => {
                sqlite::workspace::list_app_roles(connection, actor, include_inactive)
            }
            Backend::Postgres(store) => store.list_app_roles(actor, include_inactive),
        }
    }

    pub fn create_app_role(
        &self,
        actor: &Session,
        name: &str,
        description: &str,
        permissions: &[String],
    ) -> Result<i64> {
        match &*self.backend {
            Backend::Sqlite(connection) => sqlite::workspace::create_app_role(
                connection,
                actor,
                name,
                description,
                permissions,
            ),
            Backend::Postgres(store) => {
                store.create_app_role(actor, name, description, permissions)
            }
        }
    }

    pub fn update_app_role(
        &self,
        actor: &Session,
        id: i64,
        name: &str,
        description: &str,
        is_active: bool,
        permissions: &[String],
    ) -> Result<()> {
        match &*self.backend {
            Backend::Sqlite(connection) => sqlite::workspace::update_app_role(
                connection,
                actor,
                id,
                name,
                description,
                is_active,
                permissions,
            ),
            Backend::Postgres(store) => {
                store.update_app_role(actor, id, name, description, is_active, permissions)
            }
        }
    }

    pub fn delete_app_role(&self, actor: &Session, id: i64) -> Result<()> {
        match &*self.backend {
            Backend::Sqlite(connection) => {
                sqlite::workspace::delete_app_role(connection, actor, id)
            }
            Backend::Postgres(store) => store.delete_app_role(actor, id),
        }
    }

    pub fn list_app_users(&self, actor: &Session) -> Result<Vec<AppUser>> {
        match &*self.backend {
            Backend::Sqlite(connection) => sqlite::workspace::list_app_users(connection, actor),
            Backend::Postgres(store) => store.list_app_users(actor),
        }
    }

    pub fn create_app_user(
        &self,
        actor: &Session,
        username: &str,
        display_name: &str,
        role: wms_core::security::AppRole,
        password: &str,
    ) -> Result<i64> {
        match &*self.backend {
            Backend::Sqlite(connection) => sqlite::workspace::create_app_user(
                connection,
                actor,
                username,
                display_name,
                role,
                password,
            ),
            Backend::Postgres(store) => {
                store.create_app_user(actor, username, display_name, role, password)
            }
        }
    }

    pub fn update_app_user(
        &self,
        actor: &Session,
        id: i64,
        display_name: &str,
        role: wms_core::security::AppRole,
        is_active: bool,
    ) -> Result<AppUserUpdateOutcome> {
        match &*self.backend {
            Backend::Sqlite(connection) => sqlite::workspace::update_app_user(
                connection,
                actor,
                id,
                display_name,
                role,
                is_active,
            ),
            Backend::Postgres(store) => {
                store.update_app_user(actor, id, display_name, role, is_active)
            }
        }
    }

    pub fn set_app_user_password(&self, actor: &Session, id: i64, password: &str) -> Result<()> {
        match &*self.backend {
            Backend::Sqlite(connection) => {
                sqlite::workspace::set_app_user_password(connection, actor, id, password)
            }
            Backend::Postgres(store) => store.set_app_user_password(actor, id, password),
        }
    }

    pub fn unlock_app_user(&self, actor: &Session, id: i64) -> Result<()> {
        match &*self.backend {
            Backend::Sqlite(connection) => {
                sqlite::workspace::unlock_app_user(connection, actor, id)
            }
            Backend::Postgres(store) => store.unlock_app_user(actor, id),
        }
    }

    pub fn live_app_sessions(
        &self,
        actor: &Session,
        user_id: Option<i64>,
    ) -> Result<Vec<OperatorSession>> {
        match &*self.backend {
            Backend::Sqlite(connection) => {
                sqlite::workspace::live_app_sessions(connection, actor, user_id)
            }
            Backend::Postgres(store) => store.live_app_sessions(actor, user_id),
        }
    }

    pub fn revoke_app_session(&self, actor: &Session, session_id: i64) -> Result<()> {
        match &*self.backend {
            Backend::Sqlite(connection) => {
                sqlite::workspace::revoke_app_session(connection, actor, session_id)
            }
            Backend::Postgres(store) => store.revoke_app_session(actor, session_id),
        }
    }

    pub fn revoke_all_app_sessions(&self, actor: &Session, user_id: i64) -> Result<()> {
        match &*self.backend {
            Backend::Sqlite(connection) => {
                sqlite::workspace::revoke_all_app_sessions(connection, actor, user_id)
            }
            Backend::Postgres(store) => store.revoke_all_app_sessions(actor, user_id),
        }
    }

    pub fn workspace_audit(
        &self,
        actor: &Session,
        entity: Option<&str>,
        query: Option<&str>,
        page: u32,
        page_size: u32,
    ) -> Result<WorkspaceAuditPage> {
        match &*self.backend {
            Backend::Sqlite(connection) => sqlite::workspace::workspace_audit(
                connection, actor, entity, query, page, page_size,
            ),
            Backend::Postgres(store) => {
                store.workspace_audit(actor, entity, query, page, page_size)
            }
        }
    }

    pub fn change_own_password(&self, actor: &Session, current: &str, next: &str) -> Result<()> {
        match &*self.backend {
            Backend::Sqlite(connection) => {
                sqlite::workspace::change_own_password(connection, actor, current, next)
            }
            Backend::Postgres(store) => store.change_own_password(actor, current, next),
        }
    }
}

#[derive(Debug, Clone)]
pub struct AuthenticatedSession {
    pub session: Session,
    /// Returned once. Only its SHA-256 hash is persisted (SQLite file or
    /// PostgreSQL `admin_session.token_hash`).
    pub token: String,
}

fn validate_credentials(username: &str, password: &str) -> Result<()> {
    if username.trim().is_empty()
        || username.trim().chars().count() > 80
        || username.chars().any(char::is_control)
    {
        return Err(Error::Message(
            "Username must contain 1-80 non-control characters.".into(),
        ));
    }
    // Same rule as WMS.Domain.Security.PasswordRules: UTF-16 length, min only.
    if password.encode_utf16().count() < 8 {
        return Err(Error::Message("Use at least 8 characters.".into()));
    }
    Ok(())
}

pub const PASSWORD_ITERATIONS: u32 = 600_000;
pub(crate) const TEST_PASSWORD_ITERATIONS: u32 = 1_000;

pub fn hash_password(password: &str) -> Result<String> {
    hash_password_with_iterations(password, PASSWORD_ITERATIONS)
}

pub(crate) fn hash_password_with_iterations(password: &str, iterations: u32) -> Result<String> {
    use base64::Engine;
    use pbkdf2::pbkdf2_hmac;
    use rand::Rng;
    use sha2::Sha256;
    let mut salt = [0u8; 16];
    rand::rng().fill(&mut salt);
    let mut hash = [0u8; 32];
    pbkdf2_hmac::<Sha256>(password.as_bytes(), &salt, iterations, &mut hash);
    Ok(format!(
        "pbkdf2$sha256${iterations}${}${}",
        base64::engine::general_purpose::STANDARD.encode(salt),
        base64::engine::general_purpose::STANDARD.encode(hash)
    ))
}

pub fn verify_password(password: &str, stored: &str) -> bool {
    use base64::Engine;
    use pbkdf2::pbkdf2_hmac;
    use sha2::Sha256;
    use subtle::ConstantTimeEq;
    let Some(rest) = stored.strip_prefix("pbkdf2$sha256$") else {
        return false;
    };
    let parts: Vec<_> = rest.split('$').collect();
    if parts.len() != 3 || password.is_empty() {
        return false;
    }
    let Ok(iterations) = parts[0].parse::<u32>() else {
        return false;
    };
    if iterations == 0 || iterations > 10_000_000 {
        return false;
    }
    let Ok(salt) = base64::engine::general_purpose::STANDARD.decode(parts[1]) else {
        return false;
    };
    let Ok(expected) = base64::engine::general_purpose::STANDARD.decode(parts[2]) else {
        return false;
    };
    if salt.is_empty() || expected.is_empty() || expected.len() > 1024 {
        return false;
    }
    let mut actual = vec![0u8; expected.len()];
    pbkdf2_hmac::<Sha256>(password.as_bytes(), &salt, iterations, &mut actual);
    actual.ct_eq(&expected).into()
}

pub(crate) fn needs_rehash(stored: &str) -> bool {
    !stored.starts_with(&format!("pbkdf2$sha256${PASSWORD_ITERATIONS}$"))
}

pub fn hash_token(token: &str) -> String {
    hex::encode(Sha256::digest(token.as_bytes()))
}

pub(crate) fn new_token() -> Result<String> {
    use base64::Engine;
    use rand::Rng;
    // 48 bytes matches WMS.Domain SessionRules.NewRefreshToken: sessions minted
    // here and sessions minted by the .NET panel live in the same
    // admin_session table and are hashed the same way (SHA-256 hex), so the
    // two tools resolve each other's cookies interchangeably.
    let mut bytes = [0u8; 48];
    rand::rng().fill(&mut bytes);
    Ok(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes))
}

pub(crate) fn parse_time(value: &str) -> Result<DateTime<Utc>> {
    Ok(DateTime::parse_from_rfc3339(value)?.with_timezone(&Utc))
}

pub(crate) fn checksum_hex(sql: &str) -> String {
    hex::encode(Sha256::digest(sql.as_bytes())).to_uppercase()
}

pub fn process_observation(
    state: Option<&ProcessState>,
    _config: &ManagerConfig,
) -> process::ProcessObservation {
    let observed = state.and_then(|state| platform::inspect_process(state.pid));
    process::ProcessObservation {
        recorded_pid: state.map(|state| state.pid),
        recorded_executable: state.map(|state| state.executable.clone()),
        recorded_started_at: state.and_then(|state| {
            state
                .started_at
                .as_deref()
                .and_then(|value| chrono::DateTime::parse_from_rfc3339(value).ok())
                .map(|value| value.timestamp())
                .or_else(|| (state.started_at_unix != 0).then_some(state.started_at_unix))
        }),
        alive: observed.is_some(),
        observed_executable: observed.as_ref().map(|item| item.executable.clone()),
        observed_started_at: observed.map(|item| item.started_at_unix),
    }
}

pub fn start_decision(state: Option<&ProcessState>, config: &ManagerConfig) -> StartDecision {
    process::decide_start(
        &process_observation(state, config),
        &config.server.executable,
    )
}

pub fn backup_decision(
    config: &ManagerConfig,
    database_name: &str,
    production_confirmed: bool,
) -> BackupDecision {
    backup::decide_backup(&backup::BackupRequest {
        output_directory: config.backup.directory.clone(),
        file_name: format!(
            "wms_{}_{}.dump",
            safe_database_name(database_name),
            Utc::now().format("%Y%m%d_%H%M%S")
        ),
        postgres_data_directory: postgres_data_directory(config),
        configured_pg_dump: config.postgres.pg_dump_path.clone(),
        requested_pg_dump: config.postgres.pg_dump_path.clone(),
        production_backup_allowed: config.backup.allow_production_backup && production_confirmed,
        has_production_marker: database_name.eq_ignore_ascii_case("wms"),
    })
}

fn safe_database_name(value: &str) -> String {
    value
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// PGDATA of the cluster this manager controls, taken from configuration.
///
/// <para>Returning a hard-coded `D:\pgdata-wms` made the "backup must be outside
/// PGDATA" guard meaningful on one developer's machine only; on any other host it
/// had no directory to compare against.</para>
pub fn postgres_data_directory(config: &ManagerConfig) -> Option<std::path::PathBuf> {
    config.postgres.data_directory.clone()
}

pub fn service_status_with(name: &str) -> ServiceSnapshot {
    platform::service_status_with(name)
}

pub fn service_command(command: ServiceCommand) -> Result<ServiceControlResult> {
    let config = ManagerConfig::default();
    platform::service_command_with(&config.postgres.service_name, command)
}

pub fn path_is_within(path: &Path, root: &Path) -> bool {
    path::is_within(path, root)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn known_dotnet_vector_verifies_in_rust() {
        let stored = "pbkdf2$sha256$1000$AAECAwQFBgcICQoLDA0ODw==$OgrDbLxUMYrHgcbxBBsw1IM5IWVorVtzeYDulNErbiQ=";
        assert!(verify_password("Matkhau1@", stored));
    }

    #[test]
    fn production_hash_uses_the_dotnet_iteration_count_and_round_trips() {
        let stored = hash_password("Matkhau1@").unwrap();
        assert!(stored.starts_with(&format!("pbkdf2$sha256${PASSWORD_ITERATIONS}$")));
        assert!(verify_password("Matkhau1@", &stored));
        assert!(!verify_password("wrong", &stored));
    }

    #[test]
    fn credentials_reject_empty_names_weak_passwords_and_control_chars() {
        assert!(validate_credentials("", "Matkhau1@").is_err());
        assert!(validate_credentials("bad\nname", "Matkhau1@").is_err());
        assert!(validate_credentials(&"a".repeat(81), "Matkhau1@").is_err());
        assert!(validate_credentials("Admin", "short").is_err());
        // WMS.Domain PasswordRules has a MINIMUM only; a 257-character
        // password is accepted by the .NET panel too.
        assert!(validate_credentials("Admin", &"p".repeat(257)).is_ok());
        assert!(validate_credentials("Admin", "Matkhau1@").is_ok());
    }

    #[test]
    fn tokens_are_hashed_not_stored_verbatim() {
        let token = "AbCdEf123456";
        assert_eq!(hash_token(token), hash_token(token));
        assert_ne!(hash_token(token), token);
        assert_eq!(hash_token(token).len(), 64);
    }

    #[test]
    fn migration_checksum_is_the_uppercase_sha256_of_the_file_bytes() {
        // Mirrors AdminMigrationRunner: SHA-256 over the UTF-8 bytes, hex upper.
        // Known vector: the SHA-256 of the empty string.
        assert_eq!(
            checksum_hex(""),
            "E3B0C44298FC1C149AFBF4C8996FB92427AE41E4649B934CA495991B7852B855"
        );
    }

    #[test]
    fn pgdata_guard_reads_configuration_instead_of_one_dev_machine() {
        let mut config = ManagerConfig::default();
        config.server.executable = r"D:\deploy\wms-server\WMS.Server.exe".into();
        config.server.log_path = r"D:\deploy\logs\server.log".into();
        config.backup.directory = r"E:\backups".into();
        config.backup.allow_production_backup = true;
        config.postgres.data_directory = Some(r"F:\pgdata-wms".into());

        assert_eq!(
            postgres_data_directory(&config),
            Some(PathBuf::from(r"F:\pgdata-wms")),
            "the guard must compare against this host's PGDATA, not a literal"
        );
        assert!(matches!(
            backup_decision(&config, "wms_app", false),
            BackupDecision::Allow { .. }
        ));

        // The same directory, now under PGDATA, must be refused. With the old
        // hard-coded path this configuration would have been accepted because
        // the literal never matched this host.
        config.backup.directory = r"F:\pgdata-wms\dump".into();
        assert!(matches!(
            backup_decision(&config, "wms_app", false),
            BackupDecision::Reject(message) if message.contains("data directory")
        ));

        // No configured PGDATA means the guard has nothing to compare, so an
        // operator who never sets it must be told why it did not fire.
        config.backup.directory = r"E:\backups".into();
        config.postgres.data_directory = None;
        assert_eq!(postgres_data_directory(&config), None);
    }
}
