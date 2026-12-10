//! The PostgreSQL backend: the WMS.Admin panel's own tables, shared with the
//! .NET panel process instead of a parallel schema.
//!
//! <para>Why the constraints below are load-bearing:</para>
//!
//! * **Ledger** — `admin_schema_migration` is the panel's ledger. The manager
//!   embeds the SAME SQL files (`db/migrations-admin`) the .NET runner embeds,
//!   so `0001_admin`'s checksum equals what the panel recorded and whichever
//!   process migrates first, the second one sees its files as applied. The
//!   manager's own `0002_manager_backup_history` adds the `backup_history`
//!   table the SQLite file used to carry (0001 has no such table).
//! * **citext** — `admin_user.username` is citext. Comparisons
//!   (`username = $1`, the parameter typed TEXT exactly like Npgsql sends it)
//!   are case-insensitive like SQLite's `COLLATE NOCASE`; reads must cast
//!   (`username::text`) because sqlx refuses to decode an unknown OID into
//!   `String`.
//! * **JSONB** — `admin_state.value` and `admin_audit_log.detail` are JSONB on
//!   PostgreSQL but plain TEXT on SQLite. State values are valid JSON
//!   (`serde_json::to_string`), so they cast (`$2::jsonb`); audit details are
//!   plain sentences, so they go through `to_jsonb($5)` which stores a JSON
//!   string scalar the panel can still read with `detail::text`.
//! * **No session migration** — a freshly constructed PostgreSQL backend starts
//!   with zero sessions. The SQLite rollback file keeps its own sessions; the
//!   two backends never exchange state.

use std::collections::BTreeSet;
use std::future::Future;
use std::sync::{Mutex, MutexGuard};

use chrono::Utc;
use sqlx_core::connection::Connection;
use sqlx_core::executor::Executor;
use sqlx_core::row::Row;
use sqlx_postgres::{PgConnectOptions, PgConnection, PgRow, Postgres};

use super::{
    ActiveProject, AdminAuditPage, AdminGrants, AdminRoleRecord, AdminUser, AuditEntry,
    AuthenticatedSession, BackupRecord, DashboardStats, DayPoint, Error, FailedSignIn,
    MIGRATION_LOCK_KEY, ManagerConfig, PROCESS_STATE_KEY, Result, Session, SignInRequest,
    TEST_PASSWORD_ITERATIONS, access, checksum_hex, hash_password, hash_password_with_iterations,
    hash_token, needs_rehash, new_token, postgres_data_directory, validate_credentials,
    verify_password,
};
use crate::platform::ProcessState;
use wms_core::manager::config::validate_config;

/// Advisory-lock keys for `pg_advisory_xact_lock`, fixed numbers chosen once.
/// Every manager process uses the same constants, so two boots serialize on
/// the same lock and release it automatically at transaction end. The .NET
/// panel takes no advisory locks at all — against it, the shared
/// `admin_schema_migration` rows and the citext UNIQUE constraint are the
/// fallback, and every conflict they raise is mapped to a clear message.
const MIGRATION_ADVISORY_KEY: i64 = 0x574D_5347_0000_0001; // "WMSG" 0001
const SETUP_ADVISORY_KEY: i64 = 0x574D_5347_0000_0002; // "WMSG" 0002
const ADMIN_UPDATE_ADVISORY_KEY: i64 = 0x574D_5347_0000_0003; // "WMSG" 0003

pub(crate) struct PgAdminStore {
    /// Tokio may run blocking resources (DNS and file I/O) on its blocking pool.
    /// Dropping the runtime from inside one of those tasks panics, so the last
    /// store is closed on a dedicated thread outside every runtime context.
    runtime: Mutex<Option<tokio::runtime::Runtime>>,
    connection: Mutex<PgConnection>,
    /// Kept verbatim for reconnection after PostgreSQL restarts (the panel
    /// itself can stop and start the service this connection points at).
    url: String,
}

/// Establish one connection on the given runtime from ANY sync context.
///
/// <para>Mirrors [`PgAdminStore::block_on`]'s context rules: inside a
/// multi-thread runtime the worker thread is handed back first, plain threads
/// block directly, and a current-thread async context cannot legally block —
/// that case is an error, never a panic.</para>
fn drive_connection(
    runtime: &tokio::runtime::Runtime,
    options: &PgConnectOptions,
) -> Result<PgConnection> {
    let connect = || {
        runtime
            .block_on(PgConnection::connect_with(options))
            .map_err(|error| Error::Message(format!("Could not connect to PostgreSQL: {error}")))
    };
    match tokio::runtime::Handle::try_current() {
        Ok(handle) if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
            tokio::task::block_in_place(connect)
        }
        Ok(_) => Err(Error::Message(
            "The admin store was created from inside a current-thread async context; \
             call connect_postgres from tokio::task::spawn_blocking or a plain thread."
                .into(),
        )),
        Err(_) => connect(),
    }
}

// sqlx implements `Executor` for the connection and transaction, not their
// MutexGuard wrappers. Explicitly dereferencing those wrappers is intentional.
#[allow(clippy::explicit_auto_deref)]
impl PgAdminStore {
    pub(crate) fn connect(url: &str) -> Result<Self> {
        let normalized = url.trim();
        if normalized.is_empty() {
            return Err(Error::Message("The PostgreSQL URL is empty.".into()));
        }
        // Resolve and validate the URL before touching the network so a
        // malformed connection string fails here, not on the first UI click.
        let options = postgres_options(normalized)?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let connection = drive_connection(&runtime, &options)?;
        Ok(Self {
            runtime: Mutex::new(Some(runtime)),
            connection: Mutex::new(connection),
            url: normalized.to_string(),
        })
    }

    fn runtime(&self) -> Result<MutexGuard<'_, Option<tokio::runtime::Runtime>>> {
        let guard = self
            .runtime
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.is_none() {
            return Err(Error::Message("The admin database is closed.".into()));
        }
        Ok(guard)
    }

    fn lock(&self) -> MutexGuard<'_, PgConnection> {
        self.connection
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Drive an async sqlx operation to completion on the store's runtime.
    ///
    /// <para>If the caller happens to sit inside another MULTI-thread Tokio
    /// runtime (the CLI's `#[tokio::main]`), parking its worker thread is
    /// forbidden — `block_in_place` hands the thread back first. Inside a
    /// current-thread runtime's async context there is no legal way to block,
    /// so instead of Tokio's panic the operation fails with a message saying
    /// where to run it (`spawn_blocking`, as the UI already does). Plain
    /// threads — the CLI subcommands and tests — block directly.</para>
    fn block_on<F, T>(&self, future: F) -> Result<T>
    where
        F: Future<Output = Result<T>>,
    {
        let runtime = self.runtime()?;
        let runtime = runtime.as_ref().expect("runtime() refuses a closed store");
        match tokio::runtime::Handle::try_current() {
            Ok(handle) if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
                tokio::task::block_in_place(|| runtime.block_on(future))
            }
            Ok(_) => Err(Error::Message(
                "The admin store was used from inside a current-thread async context; \
                 call it from tokio::task::spawn_blocking or a plain thread."
                    .into(),
            )),
            Err(_) => runtime.block_on(future),
        }
    }

    fn connect_connection(&self) -> Result<PgConnection> {
        let options = postgres_options(&self.url)?;
        let runtime = self.runtime()?;
        let runtime = runtime.as_ref().expect("runtime() refuses a closed store");
        drive_connection(runtime, &options)
    }

    /// Re-establish the connection when PostgreSQL has gone away.
    ///
    /// <para>`PgConnection` exposes no public `is_closed`; `ping()` is the
    /// supported health check. The extra round trip per call is the price for
    /// the manager surviving a PostgreSQL restart that the admin panel itself
    /// can trigger, instead of bricking every following action. A failed
    /// reconnect leaves the (dead) connection in place, so the next call
    /// simply retries instead of caching a half-built failure.</para>
    fn ensure_connected(&self, connection: &mut MutexGuard<'_, PgConnection>) -> Result<()> {
        let healthy = self.block_on(async { Ok::<_, Error>((**connection).ping().await?) });
        if healthy.is_err() {
            **connection = self.connect_connection()?;
        }
        Ok(())
    }

    pub(crate) fn migrate(&self) -> Result<Vec<String>> {
        let mut connection = self.lock();
        self.ensure_connected(&mut connection)?;
        self.block_on(async {
            let mut tx = connection.begin().await?;
            // Serialize two manager processes migrating at once (two boots, a
            // UI and a CLI racing): the transaction-scoped advisory lock is
            // held until commit and needs no table row to exist. The .NET
            // panel takes no advisory lock — for that pair, the ledger INSERT
            // below with ON CONFLICT DO NOTHING is the safety net, and every
            // DDL file is idempotent so a re-run is harmless.
            sqlx_core::query::query("SELECT pg_advisory_xact_lock($1)")
                .bind(MIGRATION_ADVISORY_KEY)
                .fetch_one(&mut *tx)
                .await?;
            sqlx_core::raw_sql::raw_sql(ENSURE_LEDGER_SQL)
                .execute(&mut *tx)
                .await?;
            let mut recorded: Vec<(String, String)> = Vec::new();
            let rows = sqlx_core::query::query(
                "SELECT id, checksum FROM admin_schema_migration ORDER BY id",
            )
            .fetch_all(&mut *tx)
            .await?;
            for row in &rows {
                recorded.push((row.try_get(0)?, row.try_get(1)?));
            }
            let mut applied = Vec::new();
            for migration in PG_MIGRATION_FILES {
                if let Some((_, checksum)) = recorded.iter().find(|(id, _)| id == migration.id) {
                    if !checksum.eq_ignore_ascii_case(&checksum_hex(migration.sql)) {
                        return Err(Error::Message(format!(
                            "Migration '{}' has changed after it was applied; add a new migration.",
                            migration.id
                        )));
                    }
                    continue;
                }
                // The file may hold many statements (the panel's 0001 creates a
                // dozen tables), so it runs through the simple-query protocol.
                // Same bytes as the panel embeds — the ledger checksum matches
                // whichever of the two processes applied the file first.
                sqlx_core::raw_sql::raw_sql(migration.sql)
                    .execute(&mut *tx)
                    .await?;
                // ON CONFLICT: a concurrent process may have committed this
                // ledger row between our DDL and our INSERT; skip instead of
                // failing, and only report the file as applied when WE
                // inserted it.
                let inserted = sqlx_core::query::query(
                    "INSERT INTO admin_schema_migration(id, applied_at, checksum)
                     VALUES ($1, now(), $2) ON CONFLICT (id) DO NOTHING RETURNING id",
                )
                .bind(migration.id)
                .bind(checksum_hex(migration.sql))
                .fetch_optional(&mut *tx)
                .await?;
                if inserted.is_some() {
                    applied.push(migration.id.to_string());
                }
            }
            // The manager migration lock mirrors the SQLite backend: first
            // writer owns it, a second manager process on the same database
            // refuses instead of racing the first one's schema work.
            sqlx_core::query::query(
                "INSERT INTO admin_state(key, value) VALUES ($1, $2::jsonb)
                 ON CONFLICT(key) DO NOTHING",
            )
            .bind(MIGRATION_LOCK_KEY)
            .bind("{\"owner\":\"wms-manager\"}")
            .execute(&mut *tx)
            .await?;
            let owner =
                sqlx_core::query::query("SELECT value->>'owner' FROM admin_state WHERE key = $1")
                    .bind(MIGRATION_LOCK_KEY)
                    .fetch_optional(&mut *tx)
                    .await?
                    .map(|row| row.try_get::<Option<String>, _>(0))
                    .transpose()?
                    .flatten();
            if owner.as_deref() != Some("wms-manager") {
                return Err(Error::Message(
                    "The manager migration lock belongs to another process.".into(),
                ));
            }
            tx.commit().await?;
            Ok::<_, Error>(applied)
        })
    }

    pub(crate) fn admin_count(&self) -> Result<i64> {
        let mut connection = self.lock();
        self.ensure_connected(&mut connection)?;
        let count = self.block_on(async {
            let row = sqlx_core::query::query("SELECT count(*) FROM admin_user")
                .fetch_one(&mut *connection)
                .await?;
            Ok::<_, Error>(row.try_get::<i64, _>(0)?)
        })?;
        Ok(count)
    }

    pub(crate) fn create_first_superadmin(
        &self,
        username: &str,
        password: &str,
        display_name: &str,
    ) -> Result<i64> {
        validate_credentials(username, password)?;
        // Hashed before any lock is taken: PBKDF2 must never run while the
        // store's connection mutex is held.
        let password_hash = hash_password_with_iterations(password, TEST_PASSWORD_ITERATIONS)?;
        if self.admin_count()? != 0 {
            return Err(Error::Message(
                "Setup is permanently locked after the first admin account exists.".into(),
            ));
        }
        let mut connection = self.lock();
        self.ensure_connected(&mut connection)?;
        self.block_on(async {
            let mut tx = connection.begin().await?;
            // The count check alone cannot win a race under READ COMMITTED —
            // two transactions both see zero. The advisory lock puts the two
            // setups in single file, so the loser counts a real row; against
            // the .NET panel (no advisory lock) the citext UNIQUE constraint
            // is the backstop, mapped to this same clear message.
            sqlx_core::query::query("SELECT pg_advisory_xact_lock($1)")
                .bind(SETUP_ADVISORY_KEY)
                .fetch_one(&mut *tx)
                .await?;
            let count: i64 = sqlx_core::query::query("SELECT count(*) FROM admin_user")
                .fetch_one(&mut *tx)
                .await?
                .try_get(0)?;
            if count != 0 {
                return Err(Error::Message(
                    "Another admin was created concurrently.".into(),
                ));
            }
            let id = insert_user(
                &mut *tx,
                username.trim(),
                display_name.trim(),
                &password_hash,
                true,
                true,
                None,
            )
            .await?;
            let role_id: i64 = sqlx_core::query::query(
                "INSERT INTO admin_role(name, description, is_system)
                 VALUES ('SuperAdmin', 'Full manager access', TRUE) RETURNING id",
            )
            .fetch_one(&mut *tx)
            .await?
            .try_get(0)?;
            for key in access::ALL_PERMISSIONS {
                sqlx_core::query::query(
                    "INSERT INTO admin_role_permission(role_id, permission_key) VALUES ($1, $2)",
                )
                .bind(role_id)
                .bind(key)
                .execute(&mut *tx)
                .await?;
            }
            sqlx_core::query::query(
                "INSERT INTO admin_user_role(user_id, role_id) VALUES ($1, $2)",
            )
            .bind(id)
            .bind(role_id)
            .execute(&mut *tx)
            .await?;
            write_audit(
                &mut *tx,
                None,
                "setup",
                "admin.create",
                Some(username.trim()),
                None,
            )
            .await?;
            tx.commit().await?;
            Ok::<_, Error>(id)
        })
    }

    /// The panel's failed-sign-in audit names use the prefix
    /// "sign-in-failed:" so the dashboard's RecentFailedSignIns query can see
    /// them. "auth.failed" was invisible there and hid a real security signal.
    fn write_sign_in_audit(
        &self,
        actor_id: Option<i64>,
        actor_name: &str,
        action: &str,
    ) -> Result<()> {
        let mut connection = self.lock();
        self.ensure_connected(&mut connection)?;
        self.block_on(async {
            write_audit(
                &mut *connection,
                actor_id,
                actor_name,
                action,
                Some("admin_user"),
                None,
            )
            .await
        })
    }

    pub(crate) fn authenticate(&self, request: &SignInRequest) -> Result<AuthenticatedSession> {
        let username = request.username.trim();
        // Session lifetime comes from the config store, which locks the same
        // connection internally — read it BEFORE taking the connection lock:
        // std Mutex is not reentrant, so nesting the two deadlocks the
        // manager on every successful sign-in.
        let config = self.load_config().unwrap_or_default();
        // Read the user row, then RELEASE the lock: verifying a .NET-created
        // hash costs ~600k PBKDF2 iterations (hundreds of milliseconds), and
        // holding the single connection for that time would freeze every
        // other manager action.
        let stored: Option<AdminUser> = {
            let mut connection = self.lock();
            self.ensure_connected(&mut connection)?;
            // $1 must be cast to citext explicitly: Postgres prefers the IMPLICIT
            // citext->text cast (making the comparison case-sensitive) when the
            // parameter stays TEXT, which is exactly how sqlx declares it. Npgsql
            // escapes this by letting the server type the parameter, so the .NET
            // panel never saw this. An explicit ::citext restores the panel's and
            // SQLite's case-insensitive sign-in.
            let select_user_sql =
                format!("SELECT {USER_COLUMNS} FROM admin_user WHERE username = $1::citext");
            self.block_on(async {
                let row = sqlx_core::query::query(&select_user_sql)
                    .bind(username)
                    .fetch_optional(&mut *connection)
                    .await?;
                Ok::<_, Error>(row)
            })?
            .map(|row| map_user(&row))
            .transpose()?
        };
        let now = Utc::now();
        let failed = stored
            .as_ref()
            .is_none_or(|user| !verify_password(&request.password, &user.password_hash));
        if let Some(ref user) = stored {
            if !user.is_active {
                self.write_sign_in_audit(Some(user.id), &user.username, "sign-in-failed:inactive")?;
                return Err(Error::Message("This admin account is disabled.".into()));
            }
            if user.locked_until.is_some_and(|until| until > now) {
                self.write_sign_in_audit(Some(user.id), &user.username, "sign-in-failed:locked")?;
                return Err(Error::Message(
                    "Too many failed sign-ins. Try again after the lock expires.".into(),
                ));
            }
        }
        if failed {
            if let Some(ref user) = stored {
                let attempts = user.failed_attempts.saturating_add(1);
                let locked_until = access::should_lock(attempts)
                    .then(|| now + chrono::Duration::seconds(access::LOCKOUT_SECONDS));
                let mut connection = self.lock();
                self.ensure_connected(&mut connection)?;
                self.block_on(async {
                    sqlx_core::query::query(
                        "UPDATE admin_user SET failed_attempts = $1, locked_until = $2
                         WHERE id = $3",
                    )
                    .bind(attempts as i32)
                    .bind(locked_until)
                    .bind(user.id)
                    .execute(&mut *connection)
                    .await?;
                    write_audit(
                        &mut *connection,
                        Some(user.id),
                        &user.username,
                        "sign-in-failed:wrong_password",
                        Some("admin_user"),
                        None,
                    )
                    .await?;
                    Ok::<_, Error>(())
                })?;
            }
            if stored.is_none() {
                // Verify against a throwaway hash so an unknown name costs about
                // as much as a wrong password; the panel does the same. The audit
                // names the attempted account without creating one.
                let _ = verify_password(&request.password, dummy_password_hash());
                self.write_sign_in_audit(None, &request.username, "sign-in-failed:unknown_user")?;
            }
            return Err(Error::Message("Invalid username or password.".into()));
        }
        let user = stored.expect("failed sign-in returned above");
        let lifetime_days = if request.remember {
            config.security.remember_session_days
        } else {
            config.security.session_days
        };
        let token = new_token()?;
        let expires_at = now + chrono::Duration::days(lifetime_days);
        let rehash = needs_rehash(&user.password_hash);
        // The 600k-iteration rehash also runs WITHOUT the connection held.
        let rehashed = if rehash {
            hash_password(&request.password)?
        } else {
            String::new()
        };
        let id = {
            let mut connection = self.lock();
            self.ensure_connected(&mut connection)?;
            self.block_on(async {
                let mut tx = connection.begin().await?;
                let id: i64 = sqlx_core::query::query(
                    "INSERT INTO admin_session(user_id, token_hash, issued_at, expires_at, created_at)
                     VALUES ($1, $2, $3, $4, $5) RETURNING id",
                )
                .bind(user.id)
                .bind(hash_token(&token))
                .bind(now)
                .bind(expires_at)
                .bind(now)
                .fetch_one(&mut *tx)
                .await?
                .try_get(0)?;
                sqlx_core::query::query(
                    "UPDATE admin_user SET failed_attempts = 0, locked_until = NULL, last_login_at = $1,
                            password_hash = CASE WHEN $2 THEN $3 ELSE password_hash END
                     WHERE id = $4",
                )
                .bind(now)
                .bind(rehash)
                .bind(rehashed)
                .bind(user.id)
                .execute(&mut *tx)
                .await?;
                write_audit(
                    &mut *tx,
                    Some(user.id),
                    &user.username,
                    if request.remember {
                        "sign-in (remember)"
                    } else {
                        "sign-in"
                    },
                    Some("admin_user"),
                    None,
                )
                .await?;
                tx.commit().await?;
                Ok::<_, Error>(id)
            })?
        };
        Ok(AuthenticatedSession {
            session: Session {
                id,
                user_id: user.id,
                username: user.username,
                is_superadmin: user.is_superadmin,
                expires_at,
            },
            token,
        })
    }

    pub(crate) fn resume_session(&self, session_id: i64, token: &str) -> Result<Session> {
        let mut connection = self.lock();
        self.ensure_connected(&mut connection)?;
        let now = Utc::now();
        let session = self
            .block_on(async {
                let row = sqlx_core::query::query(
                    "SELECT s.id, s.user_id, u.username::text, u.is_superadmin, s.expires_at
                     FROM admin_session s JOIN admin_user u ON u.id = s.user_id
                     WHERE s.id = $1 AND s.token_hash = $2 AND s.revoked_at IS NULL
                       AND s.expires_at > $3 AND u.is_active",
                )
                .bind(session_id)
                .bind(hash_token(token))
                .bind(now)
                .fetch_optional(&mut *connection)
                .await?;
                Ok::<_, Error>(row)
            })?
            .map(|row| -> Result<Session> {
                Ok(Session {
                    id: row.try_get(0)?,
                    user_id: row.try_get(1)?,
                    username: row.try_get(2)?,
                    is_superadmin: row.try_get(3)?,
                    expires_at: row.try_get(4)?,
                })
            })
            .transpose()?
            .ok_or(Error::SessionInvalid)?;
        self.block_on(async {
            sqlx_core::query::query("UPDATE admin_session SET last_used_at = $1 WHERE id = $2")
                .bind(now)
                .bind(session.id)
                .execute(&mut *connection)
                .await?;
            Ok::<_, Error>(())
        })?;
        Ok(session)
    }

    /// Deliberately does NOT verify the session first: logging out a session
    /// that the database has already revoked (or that merely expired) must
    /// stay possible — it is the cleanup path of a stale CLI session file.
    /// The revoke UPDATE matches at most one row and is a no-op otherwise.
    pub(crate) fn logout(&self, session: &Session) -> Result<()> {
        let mut connection = self.lock();
        self.ensure_connected(&mut connection)?;
        self.block_on(async {
            // First revocation wins (`revoked_at IS NULL`), exactly like the
            // panel's RevokeByTokenHash: re-logout must not overwrite the
            // 'account_changed' reason a concurrent update just wrote.
            sqlx_core::query::query(
                "UPDATE admin_session SET revoked_at = $1, revoked_reason = 'logout'
                 WHERE id = $2 AND revoked_at IS NULL",
            )
            .bind(Utc::now())
            .bind(session.id)
            .execute(&mut *connection)
            .await?;
            write_audit(
                &mut *connection,
                Some(session.user_id),
                &session.username,
                "auth.logout",
                Some("admin_session"),
                None,
            )
            .await?;
            Ok::<_, Error>(())
        })
    }

    pub(crate) fn stats(&self, actor: &Session, days: u32, limit: u32) -> Result<DashboardStats> {
        self.ensure_permission(actor, access::DASHBOARD_VIEW)?;
        let mut connection = self.lock();
        self.ensure_connected(&mut connection)?;
        let anchor = chrono::Local::now().date_naive();
        let mut result = DashboardStats {
            projects: None,
            members: None,
            app_users: None,
            active_users: None,
            welders: None,
            items: None,
            welds: None,
            drawings: None,
            ndt: None,
            open_punch: None,
            audit_series: Vec::new(),
            weld_series: Vec::new(),
            sign_in_series: Vec::new(),
            active_projects: Vec::new(),
            failed_sign_ins: Vec::new(),
            unavailable: Vec::new(),
        };
        let counters: [(&str, &str); 10] = [
            (
                "projects",
                "SELECT count(*) FROM project WHERE deleted_at IS NULL",
            ),
            ("members", "SELECT count(*) FROM project_member"),
            ("app_users", "SELECT count(*) FROM app_user"),
            (
                "active_users",
                "SELECT count(*) FROM app_user WHERE is_active = TRUE",
            ),
            (
                "welders",
                "SELECT count(*) FROM welder WHERE deleted_at IS NULL",
            ),
            (
                "items",
                "SELECT count(*) FROM item WHERE deleted_at IS NULL",
            ),
            (
                "welds",
                "SELECT count(*) FROM joint_stage_event WHERE stage = 'Welding' AND status = 'Passed'",
            ),
            (
                "drawings",
                "SELECT count(*) FROM drawing WHERE deleted_at IS NULL",
            ),
            ("ndt", "SELECT count(*) FROM qc_inspection_result"),
            (
                "open_punch",
                "SELECT count(*) FROM punch_item WHERE deleted_at IS NULL AND status NOT IN ('Closed','Void')",
            ),
        ];
        self.block_on(async {
            for (field, sql) in counters {
                match sqlx_core::query::query(sql)
                    .fetch_one(&mut *connection)
                    .await
                    .and_then(|row| row.try_get::<i64, _>(0))
                {
                    Ok(value) => match field {
                        "projects" => result.projects = Some(value),
                        "members" => result.members = Some(value),
                        "app_users" => result.app_users = Some(value),
                        "active_users" => result.active_users = Some(value),
                        "welders" => result.welders = Some(value),
                        "items" => result.items = Some(value),
                        "welds" => result.welds = Some(value),
                        "drawings" => result.drawings = Some(value),
                        "ndt" => result.ndt = Some(value),
                        "open_punch" => result.open_punch = Some(value),
                        _ => {}
                    },
                    Err(error) => result.unavailable.push(format!("{field}: {error}")),
                }
            }
            let series: [(&str, &str); 3] = [
                ("audit", "SELECT (created_at AT TIME ZONE 'UTC')::date::text AS day, count(*)::bigint AS n FROM audit_log GROUP BY 1"),
                ("weld", "SELECT event_date::text AS day, count(*)::bigint AS n FROM joint_stage_event WHERE stage = 'Welding' AND status = 'Passed' GROUP BY 1"),
                ("sign_in", "SELECT (issued_at AT TIME ZONE 'UTC')::date::text AS day, count(*)::bigint AS n FROM auth_session GROUP BY 1"),
            ];
            for (field, sql) in series {
                let rows = sqlx_core::query::query(sql)
                    .fetch_all(&mut *connection)
                    .await
                    .unwrap_or_default();
                let observed = rows
                    .iter()
                    .filter_map(|row| {
                        let text: String = row.get::<String, _>("day");
                        Some((
                            chrono::NaiveDate::parse_from_str(&text, "%Y-%m-%d").ok()?,
                            row.get::<i64, _>("n"),
                        ))
                    })
                    .collect::<Vec<_>>();
                let points = wms_core::manager::zero_fill(anchor, days, &observed)
                    .into_iter()
                    .map(|(day, count)| DayPoint { day, count })
                    .collect::<Vec<_>>();
                match field {
                    "audit" => result.audit_series = points,
                    "weld" => result.weld_series = points,
                    "sign_in" => result.sign_in_series = points,
                    _ => {}
                }
            }
            let rows = sqlx_core::query::query(
                "SELECT p.code::text AS code, p.name, count(w.id)::bigint AS welds
                 FROM project p LEFT JOIN joint_stage_event w ON w.project_id = p.id AND w.stage = 'Welding' AND w.status = 'Passed'
                 WHERE p.deleted_at IS NULL GROUP BY p.id ORDER BY 3 DESC, p.code LIMIT $1",
            )
            .bind(limit as i64)
            .fetch_all(&mut *connection)
            .await
            .unwrap_or_default();
            result.active_projects = rows
                .iter()
                .map(|row| ActiveProject {
                    code: row.get("code"),
                    name: row.get("name"),
                    welds: row.get("welds"),
                })
                .collect();
            let rows = sqlx_core::query::query(
                "SELECT COALESCE(entity_id, actor_name, '?') AS who, action, created_at
                 FROM admin_audit_log WHERE action LIKE 'sign-in-failed:%'
                 ORDER BY created_at DESC LIMIT $1",
            )
            .bind(limit as i64)
            .fetch_all(&mut *connection)
            .await
            .unwrap_or_default();
            result.failed_sign_ins = rows
                .iter()
                .map(|row| FailedSignIn {
                    who: row.get("who"),
                    reason: row
                        .get::<String, _>("action")
                        .trim_start_matches("sign-in-failed:")
                        .to_string(),
                    at: row.get("created_at"),
                })
                .collect();
            Ok::<_, Error>(())
        })?;
        Ok(result)
    }

    pub(crate) fn admin_roles(&self, actor: &Session) -> Result<Vec<AdminRoleRecord>> {
        self.ensure_permission(actor, access::ADMINS_MANAGE)?;
        let mut connection = self.lock();
        self.ensure_connected(&mut connection)?;
        self.block_on(async {
            let rows = sqlx_core::query::query(
                "SELECT id, name::text, COALESCE(description, ''), is_system
                 FROM admin_role ORDER BY name",
            )
            .fetch_all(&mut *connection)
            .await?;
            let mut result = Vec::new();
            for row in rows {
                let id: i64 = row.try_get(0)?;
                let key_rows = sqlx_core::query::query(
                    "SELECT permission_key FROM admin_role_permission WHERE role_id = $1
                     ORDER BY permission_key",
                )
                .bind(id)
                .fetch_all(&mut *connection)
                .await?;
                let mut permissions = std::collections::BTreeSet::new();
                for key in key_rows {
                    permissions.insert(key.try_get::<String, _>(0)?);
                }
                let member_count: i64 = sqlx_core::query::query(
                    "SELECT count(*) FROM admin_user_role WHERE role_id = $1",
                )
                .bind(id)
                .fetch_one(&mut *connection)
                .await?
                .try_get(0)?;
                result.push(AdminRoleRecord {
                    id,
                    name: row.try_get(1)?,
                    description: row.try_get(2)?,
                    is_system: row.try_get(3)?,
                    permissions,
                    member_count,
                });
            }
            Ok::<_, Error>(result)
        })
    }

    pub(crate) fn admin_grants(&self, actor: &Session, target_id: i64) -> Result<AdminGrants> {
        self.ensure_permission(actor, access::ADMINS_MANAGE)?;
        let mut connection = self.lock();
        self.ensure_connected(&mut connection)?;
        self.block_on(async {
            let role_rows = sqlx_core::query::query(
                "SELECT role_id FROM admin_user_role WHERE user_id = $1 ORDER BY role_id",
            )
            .bind(target_id)
            .fetch_all(&mut *connection)
            .await?;
            let mut roles = Vec::new();
            for row in role_rows {
                roles.push(row.try_get::<i64, _>(0)?);
            }
            let key_rows = sqlx_core::query::query(
                "SELECT permission_key FROM admin_user_permission WHERE user_id = $1
                 ORDER BY permission_key",
            )
            .bind(target_id)
            .fetch_all(&mut *connection)
            .await?;
            let mut direct_permissions = Vec::new();
            for row in key_rows {
                direct_permissions.push(row.try_get::<String, _>(0)?);
            }
            Ok::<_, Error>(AdminGrants {
                roles,
                direct_permissions,
            })
        })
    }

    pub(crate) fn set_admin_grants(
        &self,
        actor: &Session,
        target_id: i64,
        role_ids: &[i64],
        direct_permissions: &[String],
    ) -> Result<()> {
        self.ensure_permission(actor, access::ADMINS_MANAGE)?;
        let known: std::collections::BTreeSet<&str> =
            access::ALL_PERMISSIONS.iter().copied().collect();
        let direct: std::collections::BTreeSet<String> = direct_permissions
            .iter()
            .filter(|key| known.contains(key.as_str()))
            .cloned()
            .collect();
        let roles: std::collections::BTreeSet<i64> = role_ids.iter().copied().collect();
        let roles_vec: Vec<i64> = roles.iter().copied().collect();
        let direct_vec: Vec<String> = direct.iter().cloned().collect();
        let role_ids_owned = roles_vec.clone();
        let direct_owned = direct_vec.clone();
        let detail = serde_json::json!({
            "roleIds": roles_vec,
            "directPermissions": direct_vec,
        })
        .to_string();

        let mut connection = self.lock();
        self.ensure_connected(&mut connection)?;
        self.block_on(async {
            let mut tx = connection.begin().await?;
            for role_id in &role_ids_owned {
                let count: i64 = sqlx_core::query::query(
                    "SELECT count(*) FROM admin_role WHERE id = $1",
                )
                .bind(role_id)
                .fetch_one(&mut *tx)
                .await?
                .try_get(0)?;
                if count == 0 {
                    return Err(Error::Message(format!("No such panel role: {role_id}")));
                }
            }
            sqlx_core::query::query("DELETE FROM admin_user_role WHERE user_id = $1")
                .bind(target_id)
                .execute(&mut *tx)
                .await?;
            for role_id in &role_ids_owned {
                sqlx_core::query::query(
                    "INSERT INTO admin_user_role(user_id, role_id) VALUES ($1, $2)",
                )
                .bind(target_id)
                .bind(role_id)
                .execute(&mut *tx)
                .await?;
            }
            sqlx_core::query::query("DELETE FROM admin_user_permission WHERE user_id = $1")
                .bind(target_id)
                .execute(&mut *tx)
                .await?;
            for key in &direct_owned {
                sqlx_core::query::query(
                    "INSERT INTO admin_user_permission(user_id, permission_key) VALUES ($1, $2)",
                )
                .bind(target_id)
                .bind(key)
                .execute(&mut *tx)
                .await?;
            }
            // The panel stores an OBJECT in detail; to_jsonb would store this
            // JSON text as a string scalar and break the Audit page reader.
            sqlx_core::query::query(
                "INSERT INTO admin_audit_log(actor_id, actor_name, action, target, detail, created_at)
                 VALUES ($1, $2, 'admin.update', $3, $4::jsonb, $5)",
            )
            .bind(actor.user_id)
            .bind(&actor.username)
            .bind(target_id.to_string())
            .bind(detail)
            .bind(Utc::now())
            .execute(&mut *tx)
            .await?;
            sqlx_core::query::query(
                "UPDATE admin_session SET revoked_at = now(), revoked_reason = 'Revoked'
                 WHERE user_id = $1 AND revoked_at IS NULL",
            )
            .bind(target_id)
            .execute(&mut *tx)
            .await?;
            tx.commit().await?;
            Ok::<_, Error>(())
        })
    }

    pub(crate) fn permissions(&self, session: &Session) -> Result<BTreeSet<String>> {
        let mut connection = self.lock();
        self.ensure_connected(&mut connection)?;
        // The caller may hold a session struct from before a grant change.
        // Re-read the live flag and keys so a demotion applies on the NEXT
        // request, with no UI reload and no sign-out (PanelGuard freshness).
        let (superadmin, keys) = self.block_on(async {
            let superadmin = verify_session_live(&mut *connection, session).await?;
            if superadmin {
                return Ok::<_, Error>((true, Vec::new()));
            }
            let rows = sqlx_core::query::query(
                "SELECT permission_key FROM admin_role_permission rp
                 JOIN admin_user_role ur ON ur.role_id = rp.role_id WHERE ur.user_id = $1
                 UNION SELECT permission_key FROM admin_user_permission WHERE user_id = $1",
            )
            .bind(session.user_id)
            .fetch_all(&mut *connection)
            .await?;
            let keys = rows
                .iter()
                .map(|row| row.try_get::<String, _>(0))
                .collect::<std::result::Result<Vec<String>, _>>()
                .map_err(Error::from)?;
            Ok::<_, Error>((false, keys))
        })?;
        Ok(access::effective_permissions(superadmin, keys, Vec::new()))
    }

    pub(crate) fn ensure_permission(&self, session: &Session, permission: &str) -> Result<()> {
        if access::can(&self.permissions(session)?, permission) {
            Ok(())
        } else {
            Err(Error::Message(format!("Missing permission: {permission}")))
        }
    }

    pub(crate) fn list_admins(&self, actor: &Session) -> Result<Vec<AdminUser>> {
        self.ensure_permission(actor, access::ADMINS_MANAGE)?;
        let mut connection = self.lock();
        self.ensure_connected(&mut connection)?;
        let list_sql = format!("SELECT {USER_COLUMNS} FROM admin_user ORDER BY username");
        let rows = self.block_on(async {
            let rows = sqlx_core::query::query(&list_sql)
                .fetch_all(&mut *connection)
                .await?;
            Ok::<_, Error>(rows)
        })?;
        rows.iter().map(map_public_user).collect()
    }

    pub(crate) fn create_admin(
        &self,
        actor: &Session,
        username: &str,
        password: &str,
        display_name: &str,
        is_superadmin: bool,
    ) -> Result<i64> {
        self.ensure_permission(actor, access::ADMINS_MANAGE)?;
        validate_credentials(username, password)?;
        // Hashed before the connection lock is taken (PBKDF2 must not block
        // the single connection).
        let password_hash = hash_password_with_iterations(password, TEST_PASSWORD_ITERATIONS)?;
        if is_superadmin && !actor.is_superadmin {
            return Err(Error::Message(
                "Only a SuperAdmin can create another SuperAdmin.".into(),
            ));
        }
        let mut connection = self.lock();
        self.ensure_connected(&mut connection)?;
        self.block_on(async {
            let mut tx = connection.begin().await?;
            let id = insert_user(
                &mut *tx,
                username.trim(),
                display_name.trim(),
                &password_hash,
                is_superadmin,
                true,
                Some(actor.user_id),
            )
            .await?;
            write_audit(
                &mut *tx,
                Some(actor.user_id),
                &actor.username,
                "admin.create",
                Some(username.trim()),
                None,
            )
            .await?;
            tx.commit().await?;
            Ok::<_, Error>(id)
        })
    }

    pub(crate) fn update_admin(
        &self,
        actor: &Session,
        target_id: i64,
        display_name: &str,
        is_active: bool,
        is_superadmin: bool,
    ) -> Result<()> {
        self.ensure_permission(actor, access::ADMINS_MANAGE)?;
        let target = self
            .find_user(target_id)?
            .ok_or_else(|| Error::Message("Admin not found.".into()))?;
        if is_superadmin && !target.is_superadmin && !actor.is_superadmin {
            return Err(Error::Message(
                "Only a SuperAdmin can grant SuperAdmin.".into(),
            ));
        }
        let mut connection = self.lock();
        self.ensure_connected(&mut connection)?;
        let count = self.block_on(async {
            let count = active_superadmin_count(&mut *connection).await?;
            Ok::<_, Error>(count)
        })?;
        if !weakening_allowed(&target, actor, is_superadmin, count) {
            return Err(Error::Message(
                "Cannot disable yourself or weaken the last active SuperAdmin.".into(),
            ));
        }
        self.block_on(async {
            let mut tx = connection.begin().await?;
            // Serialize concurrent weakenings: the SQLite backend touches a
            // fixed admin_state row for this; on PostgreSQL the transaction-
            // scoped advisory lock does the same job without depending on any
            // row existing. The count read BEFORE the transaction above is
            // only a fast-fail — the authoritative re-check happens here,
            // after the lock, seeing the other transaction's commit.
            sqlx_core::query::query("SELECT pg_advisory_xact_lock($1)")
                .bind(ADMIN_UPDATE_ADVISORY_KEY)
                .fetch_one(&mut *tx)
                .await?;
            let actor_is_active: bool =
                sqlx_core::query::query("SELECT is_active FROM admin_user WHERE id = $1")
                    .bind(actor.user_id)
                    .fetch_one(&mut *tx)
                    .await?
                    .try_get(0)?;
            if !actor_is_active {
                return Err(Error::Message(
                    "The actor account is no longer active.".into(),
                ));
            }
            let count = active_superadmin_count(&mut *tx).await?;
            if !weakening_allowed(&target, actor, is_superadmin, count) {
                return Err(Error::Message(
                    "Cannot disable yourself or weaken the last active SuperAdmin.".into(),
                ));
            }
            sqlx_core::query::query(
                "UPDATE admin_user SET display_name = $1, is_active = $2, is_superadmin = $3,
                 updated_at = $4, updated_by = $5 WHERE id = $6",
            )
            .bind(display_name)
            .bind(is_active)
            .bind(is_superadmin)
            .bind(Utc::now())
            .bind(actor.user_id)
            .bind(target_id)
            .execute(&mut *tx)
            .await?;
            let changed: i64 =
                sqlx_core::query::query("SELECT count(*) FROM admin_user WHERE id = $1")
                    .bind(target_id)
                    .fetch_one(&mut *tx)
                    .await?
                    .try_get(0)?;
            if changed != 1 {
                return Err(Error::Message("Admin update was not applied.".into()));
            }
            sqlx_core::query::query(
                "UPDATE admin_session SET revoked_at = $1, revoked_reason = 'account_changed'
                 WHERE user_id = $2 AND revoked_at IS NULL",
            )
            .bind(Utc::now())
            .bind(target_id)
            .execute(&mut *tx)
            .await?;
            write_audit(
                &mut *tx,
                Some(actor.user_id),
                &actor.username,
                "admin.update",
                Some(&target.username),
                Some(&format!(
                    "displayName={display_name},active={is_active},superadmin={is_superadmin}"
                )),
            )
            .await?;
            tx.commit().await?;
            Ok::<_, Error>(())
        })
    }

    pub(crate) fn reset_admin_password(
        &self,
        actor: &Session,
        target_id: i64,
        hash: &str,
    ) -> Result<()> {
        self.ensure_permission(actor, access::ADMINS_MANAGE)?;
        let target = self
            .find_user(target_id)?
            .ok_or_else(|| Error::Message("Admin not found.".into()))?;
        let mut connection = self.lock();
        self.ensure_connected(&mut connection)?;
        self.block_on(async {
            let mut tx = connection.begin().await?;
            let actor_is_active: bool =
                sqlx_core::query::query("SELECT is_active FROM admin_user WHERE id = $1")
                    .bind(actor.user_id)
                    .fetch_one(&mut *tx)
                    .await?
                    .try_get(0)?;
            if !actor_is_active {
                return Err(Error::Message(
                    "The actor account is no longer active.".into(),
                ));
            }
            sqlx_core::query::query(
                "UPDATE admin_user SET password_hash = $1, failed_attempts = 0,
                 locked_until = NULL, updated_at = $2, updated_by = $3 WHERE id = $4",
            )
            .bind(hash)
            .bind(Utc::now())
            .bind(actor.user_id)
            .bind(target_id)
            .execute(&mut *tx)
            .await?;
            sqlx_core::query::query(
                "UPDATE admin_session SET revoked_at = $1, revoked_reason = 'PasswordChanged'
                 WHERE user_id = $2 AND revoked_at IS NULL",
            )
            .bind(Utc::now())
            .bind(target_id)
            .execute(&mut *tx)
            .await?;
            write_audit(
                &mut *tx,
                Some(actor.user_id),
                &actor.username,
                "admin.reset-password",
                Some(&target.username),
                None,
            )
            .await?;
            tx.commit().await?;
            Ok::<_, Error>(())
        })
    }

    pub(crate) fn unlock_admin(&self, actor: &Session, target_id: i64) -> Result<()> {
        self.ensure_permission(actor, access::ADMINS_MANAGE)?;
        let target = self
            .find_user(target_id)?
            .ok_or_else(|| Error::Message("Admin not found.".into()))?;
        let mut connection = self.lock();
        self.ensure_connected(&mut connection)?;
        self.block_on(async {
            let mut tx = connection.begin().await?;
            sqlx_core::query::query(
                "UPDATE admin_user SET failed_attempts = 0, locked_until = NULL WHERE id = $1",
            )
            .bind(target_id)
            .execute(&mut *tx)
            .await?;
            write_audit(
                &mut *tx,
                Some(actor.user_id),
                &actor.username,
                "admin.unlock",
                Some(&target.username),
                None,
            )
            .await?;
            tx.commit().await?;
            Ok::<_, Error>(())
        })
    }

    pub(crate) fn admin_audit_page(
        &self,
        actor: &Session,
        actor_id: Option<i64>,
        query: Option<&str>,
        page: u32,
        page_size: u32,
    ) -> Result<AdminAuditPage> {
        self.ensure_permission(actor, access::AUDIT_VIEW)?;
        let page = page.max(1);
        let size = page_size.clamp(1, 200);
        let pattern = query.unwrap_or_default().trim().to_string();
        let mut connection = self.lock();
        self.ensure_connected(&mut connection)?;
        let (total, rows) = self.block_on(async {
            let total: i64 = sqlx_core::query::query(
                "SELECT count(*) FROM admin_audit_log
                 WHERE ($1::bigint IS NULL OR actor_id = $1)
                   AND ($2 = '' OR action ILIKE '%' || $2 || '%'
                        OR COALESCE(target, '') ILIKE '%' || $2 || '%'
                        OR actor_name ILIKE '%' || $2 || '%')",
            )
            .bind(actor_id)
            .bind(&pattern)
            .fetch_one(&mut *connection)
            .await?
            .try_get(0)?;
            let rows = sqlx_core::query::query(
                "SELECT id, actor_id, actor_name, action, target, detail::text, created_at
                 FROM admin_audit_log
                 WHERE ($1::bigint IS NULL OR actor_id = $1)
                   AND ($2 = '' OR action ILIKE '%' || $2 || '%'
                        OR COALESCE(target, '') ILIKE '%' || $2 || '%'
                        OR actor_name ILIKE '%' || $2 || '%')
                 ORDER BY id DESC LIMIT $3 OFFSET $4",
            )
            .bind(actor_id)
            .bind(&pattern)
            .bind(size as i64)
            .bind((page - 1) as i64 * size as i64)
            .fetch_all(&mut *connection)
            .await?;
            Ok::<_, Error>((total, rows))
        })?;
        let items = rows
            .iter()
            .map(|row| {
                Ok(AuditEntry {
                    id: row.try_get(0)?,
                    actor_id: row.try_get(1)?,
                    actor_name: row.try_get(2)?,
                    action: row.try_get(3)?,
                    target: row.try_get(4)?,
                    detail: unwrap_json_detail(row.try_get(5)?),
                    created_at: row.try_get(6)?,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(AdminAuditPage {
            items,
            total,
            page,
            page_count: (total as u64).div_ceil(size as u64) as u32,
        })
    }

    pub(crate) fn audit(&self, actor: &Session, limit: u32) -> Result<Vec<AuditEntry>> {
        self.ensure_permission(actor, access::AUDIT_VIEW)?;
        let mut connection = self.lock();
        self.ensure_connected(&mut connection)?;
        let rows = self.block_on(async {
            let rows = sqlx_core::query::query(
                "SELECT id, actor_id, actor_name, action, target, detail::text, created_at
                 FROM admin_audit_log ORDER BY id DESC LIMIT $1",
            )
            .bind(limit as i64)
            .fetch_all(&mut *connection)
            .await?;
            Ok::<_, Error>(rows)
        })?;
        rows.iter()
            .map(|row| {
                Ok(AuditEntry {
                    id: row.try_get(0)?,
                    actor_id: row.try_get(1)?,
                    actor_name: row.try_get(2)?,
                    action: row.try_get(3)?,
                    target: row.try_get(4)?,
                    detail: unwrap_json_detail(row.try_get(5)?),
                    created_at: row.try_get(6)?,
                })
            })
            .collect()
    }

    pub(crate) fn write_audit(
        &self,
        actor: &Session,
        action: &str,
        target: Option<&str>,
        detail: Option<&str>,
    ) -> Result<()> {
        let mut connection = self.lock();
        self.ensure_connected(&mut connection)?;
        self.block_on(async {
            // Unlike the permission-gated operations this one has no
            // ensure_permission on its path, so the session row is verified
            // here — an audit line must never be written on behalf of a
            // session the database has already revoked.
            verify_session_on(&mut *connection, actor).await?;
            write_audit(
                &mut *connection,
                Some(actor.user_id),
                &actor.username,
                action,
                target,
                detail,
            )
            .await
        })
    }

    pub(crate) fn record_process(&self, state: &ProcessState) -> Result<()> {
        let mut connection = self.lock();
        self.ensure_connected(&mut connection)?;
        self.block_on(async {
            sqlx_core::query::query(
                "INSERT INTO admin_state(key, value, updated_at) VALUES ($1, $2::jsonb, $3)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
            )
            .bind(PROCESS_STATE_KEY)
            .bind(serde_json::to_string(state)?)
            .bind(Utc::now())
            .execute(&mut *connection)
            .await?;
            Ok::<_, Error>(())
        })
    }

    pub(crate) fn process_state(&self) -> Result<Option<ProcessState>> {
        let mut connection = self.lock();
        self.ensure_connected(&mut connection)?;
        let value = self.block_on(async {
            let row = sqlx_core::query::query("SELECT value::text FROM admin_state WHERE key = $1")
                .bind(PROCESS_STATE_KEY)
                .fetch_optional(&mut *connection)
                .await?;
            match row {
                Some(row) => Ok::<_, Error>(Some(row.try_get::<String, _>(0)?)),
                None => Ok(None),
            }
        })?;
        value
            .map(|value| serde_json::from_str(&value).map_err(Error::from))
            .transpose()
    }

    pub(crate) fn clear_process_state(&self) -> Result<()> {
        let mut connection = self.lock();
        self.ensure_connected(&mut connection)?;
        self.block_on(async {
            sqlx_core::query::query("DELETE FROM admin_state WHERE key = $1")
                .bind(PROCESS_STATE_KEY)
                .execute(&mut *connection)
                .await?;
            Ok::<_, Error>(())
        })
    }

    pub(crate) fn load_config(&self) -> Result<ManagerConfig> {
        let mut connection = self.lock();
        self.ensure_connected(&mut connection)?;
        let value = self.block_on(async {
            let row = sqlx_core::query::query(
                "SELECT value::text FROM admin_state WHERE key = 'manager.config'",
            )
            .fetch_optional(&mut *connection)
            .await?;
            match row {
                Some(row) => Ok::<_, Error>(Some(row.try_get::<String, _>(0)?)),
                None => Ok(None),
            }
        })?;
        match value {
            Some(value) => Ok(serde_json::from_str(&value)?),
            None => Ok(ManagerConfig::default()),
        }
    }

    pub(crate) fn save_config(&self, actor: &Session, config: &ManagerConfig) -> Result<()> {
        self.ensure_permission(actor, access::SETTINGS_UPDATE)?;
        validate_config(config, postgres_data_directory(config).as_deref())?;
        let mut connection = self.lock();
        self.ensure_connected(&mut connection)?;
        self.block_on(async {
            let mut tx = connection.begin().await?;
            sqlx_core::query::query(
                "INSERT INTO admin_state(key, value, updated_at)
                 VALUES ('manager.config', $1::jsonb, $2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
            )
            .bind(serde_json::to_string(config)?)
            .bind(Utc::now())
            .execute(&mut *tx)
            .await?;
            write_audit(
                &mut *tx,
                Some(actor.user_id),
                &actor.username,
                "settings.update",
                Some("manager.config"),
                None,
            )
            .await?;
            tx.commit().await?;
            Ok::<_, Error>(())
        })
    }

    pub(crate) fn record_backup(&self, actor: &Session, record: &BackupRecord) -> Result<()> {
        self.ensure_permission(actor, access::BACKUP_MANAGE)?;
        let mut connection = self.lock();
        self.ensure_connected(&mut connection)?;
        self.block_on(async {
            sqlx_core::query::query(
                "INSERT INTO backup_history(file_path, sha256, size_bytes, database_name, created_at, actor_id)
                 VALUES ($1, $2, $3, $4, $5, $6)",
            )
            .bind(&record.file_path)
            .bind(&record.sha256)
            .bind(record.size_bytes)
            .bind(&record.database_name)
            .bind(record.created_at)
            .bind(actor.user_id)
            .execute(&mut *connection)
            .await?;
            Ok::<_, Error>(())
        })
    }

    pub(crate) fn backups(&self, actor: &Session) -> Result<Vec<BackupRecord>> {
        self.ensure_permission(actor, access::BACKUP_MANAGE)?;
        let mut connection = self.lock();
        self.ensure_connected(&mut connection)?;
        let rows = self.block_on(async {
            let rows = sqlx_core::query::query(
                "SELECT id, file_path, sha256, size_bytes, database_name, created_at, actor_id
                 FROM backup_history ORDER BY id DESC",
            )
            .fetch_all(&mut *connection)
            .await?;
            Ok::<_, Error>(rows)
        })?;
        rows.iter()
            .map(|row| {
                Ok(BackupRecord {
                    id: row.try_get(0)?,
                    file_path: row.try_get(1)?,
                    sha256: row.try_get(2)?,
                    size_bytes: row.try_get(3)?,
                    database_name: row.try_get(4)?,
                    created_at: row.try_get(5)?,
                    actor_id: row.try_get(6)?,
                })
            })
            .collect()
    }

    pub(crate) fn find_user(&self, id: i64) -> Result<Option<AdminUser>> {
        let mut connection = self.lock();
        self.ensure_connected(&mut connection)?;
        let find_sql = format!("SELECT {USER_COLUMNS} FROM admin_user WHERE id = $1");
        self.block_on(async {
            let row = sqlx_core::query::query(&find_sql)
                .bind(id)
                .fetch_optional(&mut *connection)
                .await?;
            Ok::<_, Error>(row)
        })?
        .map(|row| map_public_user(&row))
        .transpose()
    }
}

#[allow(clippy::explicit_auto_deref)]
impl Drop for PgAdminStore {
    fn drop(&mut self) {
        // DNS resolution can finish on Tokio's blocking pool after the caller's
        // future has returned. Destroying the runtime there is forbidden, so the
        // final close happens on a detached plain thread instead.
        let runtime = self
            .runtime
            .get_mut()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        if let Some(runtime) = runtime {
            std::thread::spawn(move || drop(runtime));
        }
    }
}

/// Column list for `admin_user` reads. citext casts to text so sqlx can decode
/// it as a plain `String` (its own OID is not in sqlx's type map).
const USER_COLUMNS: &str = "id, username::text, display_name, password_hash, is_active, is_superadmin, \
     failed_attempts, locked_until, last_login_at, created_at";

const ENSURE_LEDGER_SQL: &str = "CREATE TABLE IF NOT EXISTS admin_schema_migration (
    id         TEXT PRIMARY KEY,
    applied_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    checksum   TEXT NOT NULL
);";

/// The shared `db/migrations-admin` folder, embedded at compile time the same
/// way the .NET panel embeds its resources. When a new file lands there, add
/// one entry here — the `shared_admin_migrations_folder_is_fully_embedded` test
/// fails until the list covers every file in the folder.
struct PgMigrationFile {
    id: &'static str,
    sql: &'static str,
}

const MIGRATION_0001_ADMIN_SQL: &str =
    include_str!("../../../../db/migrations-admin/0001_admin.sql");
const MIGRATION_0002_MANAGER_BACKUP_HISTORY_SQL: &str =
    include_str!("../../../../db/migrations-admin/0002_manager_backup_history.sql");

const PG_MIGRATION_FILES: &[PgMigrationFile] = &[
    PgMigrationFile {
        id: "0001_admin",
        sql: MIGRATION_0001_ADMIN_SQL,
    },
    PgMigrationFile {
        id: "0002_manager_backup_history",
        sql: MIGRATION_0002_MANAGER_BACKUP_HISTORY_SQL,
    },
];

/// Guard logic of `update_admin`, factored out so both backend runs read it
/// from one place — it is exactly the SQLite backend's expression. Note the
/// target's CURRENT activity and the NEW superadmin flag drive it; the new
/// `is_active` value is decided by the caller, not judged here.
fn weakening_allowed(
    target: &AdminUser,
    actor: &Session,
    is_superadmin: bool,
    active_superadmin_count: u32,
) -> bool {
    access::can_deactivate(
        target.is_superadmin,
        target.is_active,
        target.id == actor.user_id,
        active_superadmin_count,
    ) && access::can_drop_superadmin(
        target.is_superadmin,
        target.id == actor.user_id,
        active_superadmin_count,
    ) && !(target.is_superadmin
        && is_superadmin
        && !target.is_active
        && active_superadmin_count == 0)
}

async fn active_superadmin_count(executor: &mut PgConnection) -> Result<u32> {
    let count: i64 = sqlx_core::query::query(
        "SELECT count(*) FROM admin_user WHERE is_active AND is_superadmin",
    )
    .fetch_one(executor)
    .await?
    .try_get(0)?;
    Ok(u32::try_from(count).unwrap_or(0))
}

/// Confirm a caller-supplied `Session` still matches a live row: same id and
/// user, not revoked, not expired, account active, and the SuperAdmin flag
/// unchanged. Every Session-taking operation goes through here (directly or
/// via `permissions`), so a struct carried over from a session file cannot
/// outlive a revocation, a disabled account or a demotion.
/// Fresh-permission fence: the session must still be live, but its SuperAdmin
/// flag is RE-READ from the row. .NET AdminContext does the same on every
/// request; refusing a demoted actor outright would hide the new grant set
/// behind a session error instead of answering with the rights it now has.
async fn verify_session_live(executor: &mut PgConnection, session: &Session) -> Result<bool> {
    let row = sqlx_core::query::query(
        "SELECT u.is_superadmin FROM admin_session s JOIN admin_user u ON u.id = s.user_id
         WHERE s.id = $1 AND s.user_id = $2 AND s.revoked_at IS NULL
           AND s.expires_at > $3 AND u.is_active
         LIMIT 1",
    )
    .bind(session.id)
    .bind(session.user_id)
    .bind(Utc::now())
    .fetch_optional(executor)
    .await?;
    match row {
        Some(row) => Ok(row.try_get::<bool, _>(0)?),
        None => Err(Error::Message(
            "The admin session has expired or was revoked. Sign in again.".into(),
        )),
    }
}

async fn verify_session_on(executor: &mut PgConnection, session: &Session) -> Result<()> {
    let live = sqlx_core::query::query(
        "SELECT 1 FROM admin_session s JOIN admin_user u ON u.id = s.user_id
         WHERE s.id = $1 AND s.user_id = $2 AND s.revoked_at IS NULL
           AND s.expires_at > $3 AND u.is_active AND u.is_superadmin = $4
         LIMIT 1",
    )
    .bind(session.id)
    .bind(session.user_id)
    .bind(Utc::now())
    .bind(session.is_superadmin)
    .fetch_optional(executor)
    .await?;
    if live.is_some() {
        Ok(())
    } else {
        Err(Error::Message(
            "The admin session has expired or was revoked. Sign in again.".into(),
        ))
    }
}

/// Map the citext UNIQUE violation of `admin_user.username` to the message
/// the operator can act on — a bare 23505 would otherwise surface from a
/// case-insensitive duplicate that looks harmless in the form.
fn duplicate_username_error(error: sqlx_core::error::Error, username: &str) -> Error {
    if let sqlx_core::error::Error::Database(database) = &error {
        // sqlx 0.8 exposes the SQLSTATE as Option<Cow<str>> (unknown codes
        // decode to None); a missing code is never the duplicate we map.
        if database.code().as_deref() == Some("23505") {
            return Error::Message(format!(
                "The username '{username}' already exists (usernames ignore letter case)."
            ));
        }
    }
    Error::from(error)
}

/// Generic over the executor so both a plain connection and an open
/// transaction (`&mut *tx`) drive the INSERT — callers never run it outside
/// the transaction that owns the account-creation side effects.
async fn insert_user<'e, E>(
    executor: E,
    username: &str,
    display_name: &str,
    password_hash: &str,
    is_superadmin: bool,
    is_active: bool,
    actor_id: Option<i64>,
) -> Result<i64>
where
    E: Executor<'e, Database = Postgres>,
{
    let row = sqlx_core::query::query(
        "INSERT INTO admin_user(username, display_name, password_hash, is_active, is_superadmin, created_at, created_by)
         VALUES ($1, $2, $3, $4, $5, $6, $7) RETURNING id, is_active, is_superadmin",
    )
    .bind(username)
    .bind(display_name)
    .bind(password_hash)
    .bind(is_active)
    .bind(is_superadmin)
    .bind(Utc::now())
    .bind(actor_id)
    .fetch_one(executor)
    .await
    .map_err(|error| duplicate_username_error(error, username))?;
    let id: i64 = row.try_get(0)?;
    let stored_active: bool = row.try_get(1)?;
    let stored_superadmin: bool = row.try_get(2)?;
    if stored_active != is_active || stored_superadmin != is_superadmin {
        return Err(Error::Message(
            "The account flags were not stored as requested.".into(),
        ));
    }
    Ok(id)
}

/// One throwaway hash for unknown usernames, generated once. Hashing a random
/// token costs the same as a real verification, so timing cannot enumerate
/// which admin names exist.
fn dummy_password_hash() -> &'static str {
    static HASH: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    HASH.get_or_init(|| {
        let token = new_token().unwrap_or_default();
        hash_password(&token).unwrap_or_default()
    })
}

async fn write_audit(
    executor: &mut PgConnection,
    actor_id: Option<i64>,
    actor_name: &str,
    action: &str,
    target: Option<&str>,
    detail: Option<&str>,
) -> Result<()> {
    // The panel's `detail` column is JSONB. A plain sentence is not valid JSON,
    // so `to_jsonb` stores it as a JSON string scalar instead of failing the
    // insert the way `CAST(... AS jsonb)` would.
    sqlx_core::query::query(
        "INSERT INTO admin_audit_log(actor_id, actor_name, action, target, detail, created_at)
         VALUES ($1, $2, $3, $4, to_jsonb($5), $6)",
    )
    .bind(actor_id)
    .bind(actor_name)
    .bind(action)
    .bind(target)
    .bind(detail)
    .bind(Utc::now())
    .execute(executor)
    .await?;
    Ok(())
}

/// The panel writes `detail` as JSONB and reads it back with `detail::text`.
/// Values the manager wrote are JSON string scalars ("active=true") — unwrap
/// that one level of quoting; JSON objects written by the panel stay verbatim.
fn unwrap_json_detail(value: Option<String>) -> Option<String> {
    value.map(|text| serde_json::from_str::<String>(&text).unwrap_or(text))
}

fn map_public_user(row: &PgRow) -> Result<AdminUser> {
    let mut user = map_user(row)?;
    user.password_hash.clear();
    Ok(user)
}

fn map_user(row: &PgRow) -> Result<AdminUser> {
    let failed_attempts: i32 = row.try_get(6)?;
    Ok(AdminUser {
        id: row.try_get(0)?,
        username: row.try_get(1)?,
        display_name: row.try_get(2)?,
        password_hash: row.try_get(3)?,
        is_active: row.try_get(4)?,
        is_superadmin: row.try_get(5)?,
        failed_attempts: u32::try_from(failed_attempts.max(0)).unwrap_or(0),
        locked_until: row.try_get(7)?,
        last_login_at: row.try_get(8)?,
        created_at: row.try_get(9)?,
    })
}

/// Accepts the sqlx form (`postgres://…`) or the .NET/Npgsql
/// `Host=…;Port=…;Database=…;Username=…;Password=…` form this repository uses
/// everywhere else (`WMS_TEST_CONNECTION`, the panel's appsettings), so one
/// variable drives both the .NET tests and this manager's tests.
pub(crate) fn postgres_options(url: &str) -> Result<PgConnectOptions> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return Err(Error::Message("The PostgreSQL URL is empty.".into()));
    }
    if trimmed.starts_with("postgres://") || trimmed.starts_with("postgresql://") {
        return trimmed.parse::<PgConnectOptions>().map_err(|error| {
            Error::Message(format!("Could not parse the PostgreSQL URL: {error}"))
        });
    }
    let parsed = parse_dotnet_connection_string(trimmed)?;
    let mut options = PgConnectOptions::new()
        .host(&parsed.host)
        .port(parsed.port)
        .database(&parsed.database)
        .username(&parsed.username);
    if let Some(ref password) = parsed.password {
        options = options.password(password);
    }
    Ok(options)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DotNetConnectionString {
    pub host: String,
    pub port: u16,
    pub database: String,
    pub username: String,
    pub password: Option<String>,
}

pub(crate) fn parse_dotnet_connection_string(input: &str) -> Result<DotNetConnectionString> {
    let mut host = None;
    let mut port = 5432u16;
    let mut database = None;
    let mut username = None;
    let mut password = None;
    for segment in input.split(';') {
        let segment = segment.trim();
        if segment.is_empty() {
            continue;
        }
        let Some((key, value)) = segment.split_once('=') else {
            return Err(Error::Message(format!(
                "Malformed PostgreSQL connection string segment: {segment:?}"
            )));
        };
        match key.trim().to_ascii_lowercase().as_str() {
            "host" | "server" => host = Some(value.trim().to_string()),
            "port" => {
                port = value.trim().parse().map_err(|_| {
                    Error::Message(format!("PostgreSQL port is not a number: {value:?}"))
                })?;
            }
            "database" => database = Some(value.trim().to_string()),
            "username" | "user id" | "user" | "uid" => username = Some(value.trim().to_string()),
            "password" | "pwd" => password = Some(value.trim().to_string()),
            // Unknown keys (Pooling, Timeout, SSL Mode, ...) are tolerated —
            // the same connection strings must keep working as .NET's.
            _ => {}
        }
    }
    Ok(DotNetConnectionString {
        host: host
            .ok_or_else(|| Error::Message("PostgreSQL connection string lacks Host.".into()))?,
        port,
        database: database
            .ok_or_else(|| Error::Message("PostgreSQL connection string lacks Database.".into()))?,
        username: username
            .ok_or_else(|| Error::Message("PostgreSQL connection string lacks Username.".into()))?,
        password,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::super::AdminDb;
    use super::*;

    #[test]
    fn dotnet_connection_strings_parse_like_the_rest_of_this_repository() {
        let parsed = parse_dotnet_connection_string(
            "Host=127.0.0.1;Port=5433;Database=wms;Username=wms;Password=wms",
        )
        .unwrap();
        assert_eq!(parsed.host, "127.0.0.1");
        assert_eq!(parsed.port, 5433);
        assert_eq!(parsed.database, "wms");
        assert_eq!(parsed.username, "wms");
        assert_eq!(parsed.password.as_deref(), Some("wms"));

        // Alternate .NET key names and unknown keys must survive.
        let parsed = parse_dotnet_connection_string(
            "Server=db;Database=wms;User Id=wms;Pwd=secret;Pooling=true;Timeout=15",
        )
        .unwrap();
        assert_eq!(parsed.host, "db");
        assert_eq!(parsed.database, "wms");
        assert_eq!(parsed.username, "wms");
        assert_eq!(parsed.password.as_deref(), Some("secret"));
        assert_eq!(parsed.port, 5432, "the Npgsql default port applies");

        assert!(parse_dotnet_connection_string("Database=wms").is_err());
        assert!(parse_dotnet_connection_string("Host=h;Database=wms").is_err());
        assert!(parse_dotnet_connection_string("Host=h;Port=abc;Database=wms;Username=u").is_err());
        assert!(parse_dotnet_connection_string("nonsense").is_err());
    }

    #[test]
    fn both_url_forms_are_accepted_and_blank_is_refused() {
        assert!(postgres_options("postgres://wms:wms@127.0.0.1:5433/wms").is_ok());
        assert!(postgres_options("postgresql://wms:wms@127.0.0.1:5433/wms").is_ok());
        assert!(
            postgres_options("Host=127.0.0.1;Port=5433;Database=wms;Username=wms;Password=wms")
                .is_ok()
        );
        assert!(postgres_options("").is_err());
        assert!(postgres_options("   ").is_err());
        assert!(postgres_options("not-a-url-or-connection-string").is_err());
        // sqlx parses URL forms even with an empty host (its own default applies).
        assert!(postgres_options("postgres:///wms").is_ok());
    }

    #[test]
    fn json_detail_round_trips_between_the_two_processes() {
        // Manager writes a plain sentence -> panel reads `detail::text` ->
        // manager reads it back: the JSON string quoting disappears again.
        assert_eq!(
            unwrap_json_detail(Some("\"active=true,superadmin=false\"".to_string())),
            Some("active=true,superadmin=false".to_string())
        );
        // A JSON object written by the panel stays verbatim.
        assert_eq!(
            unwrap_json_detail(Some("{\"key\":\"value\"}".to_string())),
            Some("{\"key\":\"value\"}".to_string())
        );
        assert_eq!(unwrap_json_detail(None), None);
        // Non-JSON text (not producible by ::text, but defensive) passes through.
        assert_eq!(
            unwrap_json_detail(Some("plain".to_string())),
            Some("plain".to_string())
        );
    }

    #[test]
    fn embedded_admin_migrations_match_what_the_dotnet_panel_records() {
        // The checksums below are the SHA-256 of the exact files in
        // db/migrations-admin as the .NET AdminMigrationRunner records them.
        // Any edit to those files, or a changed include_str! path, breaks this
        // test BEFORE a real panel database rejects the manager's checksum.
        assert_eq!(
            checksum_hex(MIGRATION_0001_ADMIN_SQL),
            "07452C24C74BF75F3764A76998E8534F1777AB49C5B65AB7165104093DA6A227"
        );
        assert_eq!(
            checksum_hex(MIGRATION_0002_MANAGER_BACKUP_HISTORY_SQL),
            "84CDCA7A867CABA02E4D92F3B82DED4EC4DD62251BF44E8DD7BD787B41F5E26A"
        );
    }

    #[test]
    fn embedded_admin_migrations_follow_the_runner_file_rules() {
        for migration in PG_MIGRATION_FILES {
            let digits = migration.id.split('_').next().unwrap_or_default();
            assert!(
                !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()),
                "migration id '{}' must start with a number",
                migration.id
            );
            for line in migration.sql.lines() {
                let trimmed = line.trim();
                assert!(
                    !matches!(
                        trimmed.to_ascii_uppercase().as_str(),
                        "BEGIN;" | "COMMIT;" | "ROLLBACK;"
                    ),
                    "migration '{}' contains its own transaction control: {trimmed}",
                    migration.id
                );
            }
        }
        let ids: Vec<&str> = PG_MIGRATION_FILES.iter().map(|m| m.id).collect();
        let mut sorted = ids.clone();
        sorted.sort_unstable();
        assert_eq!(ids, sorted, "migration ids must be listed in sort order");
    }

    #[test]
    fn shared_admin_migrations_folder_is_fully_embedded() {
        // The manager must apply EVERY file of db/migrations-admin, not only
        // the SQLite DDL. When the .NET side adds a migration there, this test
        // fails until the manager's list gains the same file.
        let folder =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../db/migrations-admin");
        let Ok(entries) = std::fs::read_dir(&folder) else {
            eprintln!("skip: db/migrations-admin not found next to the crate (packaged build)");
            return;
        };
        let mut files: Vec<String> = entries
            .filter_map(|entry| entry.ok())
            .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "sql"))
            .filter_map(|entry| {
                entry
                    .path()
                    .file_stem()
                    .map(|stem| stem.to_string_lossy().into_owned())
            })
            .collect();
        files.sort();
        let mut embedded: Vec<&str> = PG_MIGRATION_FILES.iter().map(|m| m.id).collect();
        embedded.sort_unstable();
        assert_eq!(
            files, embedded,
            "db/migrations-admin and PG_MIGRATION_FILES disagree"
        );
    }

    #[test]
    fn weakening_guard_matches_the_sqlite_backend_expression() {
        let target = AdminUser {
            id: 7,
            username: "target".into(),
            display_name: String::new(),
            password_hash: String::new(),
            is_active: true,
            is_superadmin: true,
            failed_attempts: 0,
            locked_until: None,
            last_login_at: None,
            created_at: Utc::now(),
        };
        let actor = Session {
            id: 0,
            user_id: 9,
            username: "actor".into(),
            is_superadmin: true,
            expires_at: Utc::now() + chrono::Duration::hours(1),
        };
        // The last active SuperAdmin cannot be weakened by someone else...
        assert!(!weakening_allowed(&target, &actor, true, 1));
        assert!(weakening_allowed(&target, &actor, true, 2));
        // ...and nobody weakens their own account.
        let mut self_actor = actor.clone();
        self_actor.user_id = 7;
        assert!(!weakening_allowed(&target, &self_actor, true, 2));
    }

    // ------------------------------------------------------- integration ---
    // Gated by WMS_TEST_CONNECTION (.NET connection-string form), the same
    // variable WMS.Server.Tests uses. The test creates a scratch database
    // (the `wms` role has CREATEDB), runs the whole backend against it and
    // drops the database afterwards — real data is never touched.

    /// Scratch database guard owned by tests outside this module (`main.rs`).
    pub(crate) struct OwnedScratchDb {
        server: PgAdminStore,
        name: String,
        pub(crate) url: String,
        pub(crate) db: AdminDb,
    }

    impl Drop for OwnedScratchDb {
        fn drop(&mut self) {
            let mut connection = self.server.lock();
            let _ = self.server.ensure_connected(&mut connection);
            let _ = self.server.block_on(async {
                sqlx_core::raw_sql::raw_sql(&format!(
                    "DROP DATABASE IF EXISTS {} WITH (FORCE)",
                    self.name
                ))
                .execute(&mut *connection)
                .await?;
                Ok::<_, Error>(())
            });
        }
    }

    pub(crate) fn open_scratch_db(prefix: &str) -> Option<OwnedScratchDb> {
        let Ok(base_url) = std::env::var("WMS_TEST_CONNECTION") else {
            eprintln!("skip: WMS_TEST_CONNECTION is not set");
            return None;
        };
        let base_url = base_url.trim().to_string();
        if base_url.is_empty() {
            eprintln!("skip: WMS_TEST_CONNECTION is empty");
            return None;
        }
        let base = parse_dotnet_connection_string(&base_url)
            .expect("WMS_TEST_CONNECTION must be a connection string");
        let server = PgAdminStore::connect(&base_url).expect("connect to PostgreSQL");
        let scratch = format!(
            "{prefix}_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        run_raw(&server, &format!("CREATE DATABASE {scratch}"));
        let url = dotnet_string_with_database(&base, &scratch);
        let db = AdminDb::connect_postgres(&url).expect("connect to scratch database");
        Some(OwnedScratchDb {
            server,
            name: scratch,
            url,
            db,
        })
    }

    #[test]
    fn postgres_matches_the_shared_admin_conformance_suite() {
        let Ok(base_url) = std::env::var("WMS_TEST_CONNECTION") else {
            eprintln!("skip: WMS_TEST_CONNECTION is not set");
            return;
        };
        let base_url = base_url.trim().to_string();
        if base_url.is_empty() {
            eprintln!("skip: WMS_TEST_CONNECTION is empty");
            return;
        }
        let base = parse_dotnet_connection_string(&base_url)
            .expect("WMS_TEST_CONNECTION must be a .NET connection string");
        let server = PgAdminStore::connect(&base_url).expect("connect to PostgreSQL");
        let scratch = format!(
            "wms_manager_conf_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis()
        );
        run_raw(&server, &format!("CREATE DATABASE {scratch}"));
        let _guard = ScratchDatabase {
            server: &server,
            name: scratch.clone(),
        };
        let scratch_url = dotnet_string_with_database(&base, &scratch);
        let mut db =
            AdminDb::connect_postgres(&scratch_url).expect("connect to the scratch database");
        crate::core::conformance::admin_suite(&mut db);
    }

    #[test]
    fn postgres_backend_round_trip() {
        let Ok(base_url) = std::env::var("WMS_TEST_CONNECTION") else {
            eprintln!("skip: WMS_TEST_CONNECTION is not set");
            return;
        };
        let base_url = base_url.trim().to_string();
        if base_url.is_empty() {
            eprintln!("skip: WMS_TEST_CONNECTION is empty");
            return;
        }
        let base = parse_dotnet_connection_string(&base_url)
            .expect("WMS_TEST_CONNECTION must be a .NET connection string");
        let server = PgAdminStore::connect(&base_url).expect("connect to PostgreSQL");
        let scratch = format!(
            "wms_manager_test_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis()
        );
        run_raw(&server, &format!("CREATE DATABASE {scratch}"));
        let guard = ScratchDatabase {
            server: &server,
            name: scratch.clone(),
        };
        let scratch_url = dotnet_string_with_database(&base, &scratch);
        let mut db = AdminDb::connect_postgres(&scratch_url).expect("connect to scratch database");
        let reader = PgAdminStore::connect(&scratch_url).expect("connect for raw reads");

        // -- migrations ------------------------------------------------------
        let applied = db.migrate().unwrap();
        assert_eq!(
            applied,
            vec!["0001_admin", "0002_manager_backup_history"],
            "a fresh database receives the whole shared folder"
        );
        assert!(db.migrate().unwrap().is_empty(), "migrate is idempotent");
        assert_eq!(db.admin_count().unwrap(), 0);

        // -- setup lock ------------------------------------------------------
        let id = db
            .create_first_superadmin("WmsMgrTestAdmin", "Matkhau1@", "Test Administrator")
            .unwrap();
        assert!(
            db.create_first_superadmin("WmsMgrTestOther", "Matkhau1@", "Other")
                .is_err()
        );
        assert_eq!(
            scratch_scalar(&reader, "SELECT count(*) FROM admin_role"),
            1,
            "the SuperAdmin role is seeded with the code catalogue"
        );
        assert_eq!(
            scratch_scalar(&reader, "SELECT count(*) FROM admin_role_permission"),
            access::ALL_PERMISSIONS.len() as i64
        );

        // -- sessions --------------------------------------------------------
        assert!(
            db.authenticate(&SignInRequest {
                username: "WmsMgrTestAdmin".into(),
                password: "wrong-password".into(),
                remember: false,
            })
            .is_err()
        );
        assert_eq!(
            scratch_scalar(
                &reader,
                &format!("SELECT failed_attempts::bigint FROM admin_user WHERE id = {id}")
            ),
            1,
            "a failed sign-in counts the attempt"
        );
        assert_eq!(
            scratch_text(
                &reader,
                "SELECT action FROM admin_audit_log ORDER BY id DESC LIMIT 1"
            ),
            "sign-in-failed:wrong_password",
            "the dashboard's RecentFailedSignIns filters on this prefix"
        );
        assert!(
            db.authenticate(&SignInRequest {
                username: "no-such-admin".into(),
                password: "irrelevant".into(),
                remember: false,
            })
            .is_err()
        );
        assert_eq!(
            scratch_text(
                &reader,
                "SELECT action FROM admin_audit_log ORDER BY id DESC LIMIT 1"
            ),
            "sign-in-failed:unknown_user"
        );
        let authenticated = db
            .authenticate(&SignInRequest {
                username: "wmsmgrtestadmin".into(), // citext: any casing signs in
                password: "Matkhau1@".into(),
                remember: false,
            })
            .expect("correct password signs in");
        assert_eq!(authenticated.session.user_id, id);
        assert_eq!(
            scratch_scalar(
                &reader,
                &format!("SELECT failed_attempts::bigint FROM admin_user WHERE id = {id}")
            ),
            0,
            "a successful sign-in resets the counter"
        );
        let session = authenticated.session.clone();
        assert_eq!(
            db.resume_session(session.id, &authenticated.token)
                .unwrap()
                .id,
            session.id
        );
        assert!(db.resume_session(session.id, "wrong-token").is_err());
        assert_eq!(
            db.permissions(&session).unwrap(),
            access::ALL_PERMISSIONS
                .iter()
                .map(|key| (*key).to_string())
                .collect()
        );

        // -- admin management ------------------------------------------------
        let helper = db
            .create_admin(&session, "WmsMgrTestHelper", "Matkhau1@", "Helper", false)
            .unwrap();
        let admins = db.list_admins(&session).unwrap();
        assert_eq!(admins.len(), 2);
        assert!(admins.iter().all(|user| user.password_hash.is_empty()));
        assert!(
            db.update_admin(&session, session.user_id, "B", false, false)
                .is_err()
        );
        db.update_admin(&session, helper, "B", false, false)
            .unwrap();
        let helper_row = db.find_user(helper).unwrap().unwrap();
        assert!(!helper_row.is_active);
        assert!(
            db.authenticate(&SignInRequest {
                username: "WmsMgrTestHelper".into(),
                password: "Matkhau1@".into(),
                remember: false,
            })
            .is_err(),
            "a disabled account refuses to sign in"
        );

        // -- process state, config, backups ----------------------------------
        let state = ProcessState {
            pid: 4242,
            executable: std::path::PathBuf::from(r"D:\deploy\WMS.Server.exe"),
            started_at_unix: 1_700_000_000,
            started_at: None,
        };
        db.record_process(&state).unwrap();
        assert_eq!(db.process_state().unwrap(), Some(state.clone()));
        db.clear_process_state().unwrap();
        assert_eq!(db.process_state().unwrap(), None);

        let mut config = ManagerConfig::default();
        config.server.executable = std::path::PathBuf::from(r"D:\deploy\WMS.Server.exe");
        config.server.log_path = std::path::PathBuf::from(r"D:\deploy\logs\server.log");
        config.backup.directory = std::path::PathBuf::from(r"D:\deploy\backups");
        config.server.health_timeout_ms = 3_000;
        db.save_config(&session, &config).unwrap();
        assert_eq!(db.load_config().unwrap().server.health_timeout_ms, 3_000);

        let record = BackupRecord {
            id: 0,
            file_path: r"D:\backups\wms_test.dump".into(),
            sha256: "abc123".into(),
            size_bytes: 1024,
            database_name: "wms_test".into(),
            created_at: Utc::now(),
            actor_id: Some(session.user_id),
        };
        db.record_backup(&session, &record).unwrap();
        let backups = db.backups(&session).unwrap();
        assert_eq!(backups.len(), 1);
        assert_eq!(backups[0].sha256, "abc123");
        assert_eq!(backups[0].database_name, "wms_test");
        assert_eq!(backups[0].actor_id, Some(session.user_id));

        // -- audit -----------------------------------------------------------
        db.write_audit(&session, "server.start", Some("WMS.Server.exe"), None)
            .unwrap();
        let entries = db.audit(&session, 100).unwrap();
        let actions: Vec<&str> = entries.iter().map(|entry| entry.action.as_str()).collect();
        assert!(actions.contains(&"admin.create"));
        assert!(actions.contains(&"sign-in"));
        assert!(actions.contains(&"server.start"));
        assert!(
            actions.first() == Some(&"server.start"),
            "audit reads newest first"
        );
        let detail = entries
            .iter()
            .find(|entry| entry.action == "admin.update")
            .map(|entry| entry.detail.clone().unwrap_or_default())
            .unwrap_or_default();
        assert!(
            detail.contains("active=false"),
            "the manager's plain-sentence detail survives JSONB: {detail:?}"
        );

        // -- session verification --------------------------------------------
        // A struct whose session the database has revoked (account_changed
        // when the account is deactivated) must be refused everywhere a
        // Session is trusted — not just on resume. The admin session in
        // `session` stays live through this block; the logout test happens
        // at the very end of this test.
        let revoked_id = db
            .create_admin(&session, "WmsMgrTestRevoked", "Matkhau1@", "Revoked", false)
            .unwrap();
        let session_revoked = db
            .authenticate(&SignInRequest {
                username: "WmsMgrTestRevoked".into(),
                password: "Matkhau1@".into(),
                remember: false,
            })
            .unwrap()
            .session;
        assert!(
            db.permissions(&session_revoked).is_ok(),
            "the fresh helper session verifies live (its catalogue set is empty - non-superadmin)"
        );
        db.update_admin(&session, revoked_id, "B", false, false)
            .unwrap();
        assert!(
            db.permissions(&session_revoked).is_err(),
            "revoked session loses permissions"
        );
        assert!(db.list_admins(&session_revoked).is_err());
        assert!(db.audit(&session_revoked, 10).is_err());
        assert!(
            db.write_audit(&session_revoked, "smuggled", None, None)
                .is_err()
        );
        assert!(db.save_config(&session_revoked, &config).is_err());
        assert!(db.backups(&session_revoked).is_err());
        // logout stays permissive on the revoked struct (cleanup path).
        assert!(db.logout(&session_revoked).is_ok());

        // A struct that never existed in the database is refused too.
        let forged = Session {
            id: 987_654,
            user_id: id,
            username: "WmsMgrTestAdmin".into(),
            is_superadmin: true,
            expires_at: Utc::now() + chrono::Duration::hours(1),
        };
        assert!(db.permissions(&forged).is_err());
        assert!(
            db.create_admin(&forged, "WmsMgrGhost", "Matkhau1@", "Ghost", false)
                .is_err()
        );
        assert!(db.record_backup(&forged, &record).is_err());

        // A demoted SuperAdmin's stale struct must NOT keep the catalogue:
        // the helper account is recreated as SuperAdmin, demoted in the
        // database, and its old struct (still claiming the flag) rejected.
        let demoted_id = db
            .create_admin(&session, "WmsMgrTestDemoted", "Matkhau1@", "Demoted", true)
            .unwrap();
        let demoted = db
            .authenticate(&SignInRequest {
                username: "WmsMgrTestDemoted".into(),
                password: "Matkhau1@".into(),
                remember: false,
            })
            .unwrap();
        assert!(
            db.permissions(&demoted.session)
                .unwrap()
                .contains(access::ADMINS_MANAGE)
        );
        db.update_admin(&session, demoted_id, "B", true, false)
            .unwrap();
        let error = db
            .permissions(&demoted.session)
            .expect_err("a demoted admin's stale struct must lose the catalogue");
        assert!(
            error.to_string().contains("expired or was revoked"),
            "the flag mismatch reads as a session error: {error}"
        );

        // A duplicate username (citext, case-insensitive) is a clear message,
        // never a bare 23505.
        let duplicate = db
            .create_admin(&session, "wmsmgrtestADMIN", "Matkhau1@", "Dup", false)
            .expect_err("case-insensitive duplicate must be refused");
        assert!(
            duplicate.to_string().contains("already exists"),
            "duplicate username maps to a clear message: {duplicate}"
        );

        // -- logout (last: it ends the session the steps above rely on) ------
        db.logout(&session).unwrap();
        assert!(db.resume_session(session.id, &authenticated.token).is_err());
        // A session the database has already revoked must still be able to
        // log itself out — the revoke UPDATE simply matches nothing.
        db.logout(&session).unwrap();

        drop(db);
        drop(reader);
        drop(guard); // drops the scratch database
    }

    /// Two manager processes against ONE scratch database: concurrent
    /// migrations, a concurrent first-setup race, and a concurrent weakening
    /// of the last two SuperAdmins. Each thread drives its own connection —
    /// clones of one AdminDb share a single connection and would prove
    /// nothing about advisory or row locks.
    #[test]
    fn postgres_backend_concurrency() {
        let Ok(base_url) = std::env::var("WMS_TEST_CONNECTION") else {
            eprintln!("skip: WMS_TEST_CONNECTION is not set");
            return;
        };
        let base_url = base_url.trim().to_string();
        if base_url.is_empty() {
            eprintln!("skip: WMS_TEST_CONNECTION is empty");
            return;
        }
        let base = parse_dotnet_connection_string(&base_url)
            .expect("WMS_TEST_CONNECTION must be a .NET connection string");
        let server = PgAdminStore::connect(&base_url).expect("connect to PostgreSQL");
        let scratch = format!(
            "wms_manager_test_c{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis()
        );
        run_raw(&server, &format!("CREATE DATABASE {scratch}"));
        let guard = ScratchDatabase {
            server: &server,
            name: scratch.clone(),
        };
        let scratch_url = dotnet_string_with_database(&base, &scratch);
        let mut db_a = AdminDb::connect_postgres(&scratch_url).expect("connect A");
        let db_b = AdminDb::connect_postgres(&scratch_url).expect("connect B");
        let reader = PgAdminStore::connect(&scratch_url).expect("connect for raw reads");

        // -- concurrent migrations -------------------------------------------
        let mut a = db_a.clone();
        let mut b = db_b.clone();
        let (m1, m2) = std::thread::scope(|scope| {
            let first = scope.spawn(move || a.migrate());
            let second = scope.spawn(move || b.migrate());
            (first.join().unwrap(), second.join().unwrap())
        });
        for result in [&m1, &m2] {
            assert!(result.is_ok(), "concurrent migrate failed: {result:?}");
        }
        assert_eq!(
            m1.unwrap().len() + m2.unwrap().len(),
            2,
            "each migration file is applied exactly once across the race"
        );

        // -- concurrent first-setup race --------------------------------------
        let mut a = db_a.clone();
        let mut b = db_b.clone();
        let (s1, s2) = std::thread::scope(|scope| {
            let first =
                scope.spawn(move || a.create_first_superadmin("WmsMgrRaceA", "Matkhau1@", "A"));
            let second =
                scope.spawn(move || b.create_first_superadmin("WmsMgrRaceB", "Matkhau1@", "B"));
            (first.join().unwrap(), second.join().unwrap())
        });
        let outcomes = [s1.as_ref().ok(), s2.as_ref().ok()];
        assert_eq!(
            outcomes.iter().filter(|ok| ok.is_some()).count(),
            1,
            "exactly one first-setup wins: {s1:?} vs {s2:?}"
        );
        let loser = if let Err(error) = &s1 {
            error.to_string()
        } else {
            s2.as_ref().unwrap_err().to_string()
        };
        assert!(
            loser.contains("concurrently")
                || loser.contains("locked")
                || loser.contains("already exists"),
            "the losing setup fails with an actionable message: {loser}"
        );
        assert_eq!(
            scratch_scalar(&reader, "SELECT count(*) FROM admin_user"),
            1
        );
        let winner_name = if s1.is_ok() {
            "WmsMgrRaceA"
        } else {
            "WmsMgrRaceB"
        };

        // -- concurrent weakening of the last two SuperAdmins -----------------
        let authenticated = db_a
            .authenticate(&SignInRequest {
                username: winner_name.into(),
                password: "Matkhau1@".into(),
                remember: false,
            })
            .expect("the setup winner signs in");
        let session_w = authenticated.session.clone();
        // Exactly TWO active SuperAdmins: the race must not be allowed to
        // leave ZERO, which is what unserialized count-then-act would do.
        let helper1 = db_a
            .create_admin(&session_w, "WmsMgrRaceH1", "Matkhau1@", "H1", true)
            .unwrap();
        let session_h1 = db_a
            .authenticate(&SignInRequest {
                username: "WmsMgrRaceH1".into(),
                password: "Matkhau1@".into(),
                remember: false,
            })
            .unwrap()
            .session;

        // A deactivates H1 (actor W); B deactivates W (actor H1). Without
        // serialization both pre-transaction counts read 2 and BOTH commits
        // would land, leaving zero active SuperAdmins — the guard's whole
        // reason to exist. The advisory lock makes one of them re-count a
        // real 1 and refuse.
        let winner_id = session_w.user_id;
        // The scoped threads borrow the two sessions; the stores move in.
        let (u1, u2) = {
            let winner_ref = &session_w;
            let helper_ref = &session_h1;
            let mut sa = db_a.clone();
            let mut sb = db_b.clone();
            std::thread::scope(|scope| {
                let first =
                    scope.spawn(move || sa.update_admin(winner_ref, helper1, "B", false, false));
                let second =
                    scope.spawn(move || sb.update_admin(helper_ref, winner_id, "B", false, false));
                (first.join().unwrap(), second.join().unwrap())
            })
        };
        let outcomes = [u1.as_ref().ok(), u2.as_ref().ok()];
        assert_eq!(
            outcomes.iter().filter(|ok| ok.is_some()).count(),
            1,
            "exactly one weakening survives the race: {u1:?} vs {u2:?}"
        );
        assert_eq!(
            scratch_scalar(
                &reader,
                "SELECT count(*) FROM admin_user WHERE is_active AND is_superadmin"
            ),
            1,
            "one active SuperAdmin survives"
        );
        // Either actor's account may lose the race; keep asserting with a
        // session the database still honors.
        let session_survivor = if u1.is_ok() { session_w } else { session_h1 };
        db_a.write_audit(&session_survivor, "race.done", None, None)
            .expect("the surviving actor's session verifies live");
        assert_eq!(
            scratch_scalar(&reader, "SELECT count(*) FROM backup_history"),
            0
        );

        drop(reader);
        drop(db_a);
        drop(db_b);
        drop(guard);
    }

    fn run_raw(store: &PgAdminStore, sql: &str) {
        let mut connection = store.lock();
        store.ensure_connected(&mut connection).unwrap();
        store
            .block_on(async {
                sqlx_core::raw_sql::raw_sql(sql)
                    .execute(&mut *connection)
                    .await?;
                Ok::<_, Error>(())
            })
            .unwrap();
    }

    fn scratch_text(store: &PgAdminStore, sql: &str) -> String {
        let mut connection = store.lock();
        store.ensure_connected(&mut connection).unwrap();
        store
            .block_on(async {
                let row = sqlx_core::query::query(sql)
                    .fetch_one(&mut *connection)
                    .await?;
                Ok::<_, Error>(row.try_get::<String, _>(0)?)
            })
            .unwrap()
    }
    fn scratch_scalar(store: &PgAdminStore, sql: &str) -> i64 {
        let mut connection = store.lock();
        store.ensure_connected(&mut connection).unwrap();
        store
            .block_on(async {
                let row = sqlx_core::query::query(sql)
                    .fetch_one(&mut *connection)
                    .await?;
                Ok::<_, Error>(row.try_get::<i64, _>(0)?)
            })
            .unwrap()
    }

    fn dotnet_string_with_database(base: &DotNetConnectionString, database: &str) -> String {
        let mut text = format!(
            "Host={};Port={};Database={};Username={}",
            base.host, base.port, database, base.username
        );
        if let Some(ref password) = base.password {
            text.push_str(&format!(";Password={password}"));
        }
        text
    }

    /// Drops the scratch database when the test ends — on success AND through
    /// the unwind of a failed assertion, so a red test does not leave a
    /// `wms_manager_test_*` database behind on the shared dev server.
    struct ScratchDatabase<'a> {
        server: &'a PgAdminStore,
        name: String,
    }

    impl Drop for ScratchDatabase<'_> {
        fn drop(&mut self) {
            let mut connection = self.server.lock();
            let _ = self.server.ensure_connected(&mut connection);
            let result = self.server.block_on(async {
                sqlx_core::raw_sql::raw_sql(&format!(
                    "DROP DATABASE IF EXISTS {} WITH (FORCE)",
                    self.name
                ))
                .execute(&mut *connection)
                .await?;
                Ok::<_, Error>(())
            });
            if let Err(error) = result {
                eprintln!(
                    "warning: could not drop scratch database {}: {error}",
                    self.name
                );
            }
        }
    }
}

/// The workspace half of this store — Members / Roles / Accounts / Sessions —
/// lives in its own file and continues the same `impl PgAdminStore` there.
/// A child module reaches this file's private helpers (`verify_session_on`,
/// `write_audit`, `duplicate_username_error`, `hash_password`, `block_on`)
/// through `use super::*`, so those helpers are NOT duplicated; the DTOs come
/// from `super::super::workspace`. No re-export: callers dispatch through
/// `AdminDb`, never through this module.
#[path = "postgres_workspace.rs"]
mod workspace;
