//! The SQLite rollback backend: the original admin.db store, moved here
//! verbatim when the PostgreSQL backend arrived. Behavior, SQL and the ledger
//! (`0001_admin_foundation`, manager-owned) are untouched so a deployment can
//! switch back to this file at any time.

use std::sync::{Mutex, MutexGuard};

use chrono::Utc;
use rusqlite::{Connection, OptionalExtension, Transaction, params};

use super::access;
use super::config::validate_config;
use super::postgres_data_directory;
use super::{
    AdminUser, AuditEntry, AuthenticatedSession, BackupRecord, Error, ManagerConfig, Result,
    Session, SignInRequest,
};
use super::{MIGRATION_LOCK_KEY, PROCESS_STATE_KEY, checksum_hex, parse_time};
use super::{
    TEST_PASSWORD_ITERATIONS, hash_password, hash_password_with_iterations, hash_token,
    needs_rehash, new_token, validate_credentials, verify_password,
};
use crate::platform::ProcessState;

pub(crate) fn lock(connection: &Mutex<Connection>) -> MutexGuard<'_, Connection> {
    connection
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub(crate) fn migrate(connection: &Mutex<Connection>) -> Result<Vec<String>> {
    let mut connection = lock(connection);
    let transaction = connection.transaction()?;
    transaction.execute_batch(MIGRATIONS)?;
    transaction.execute(
        "INSERT INTO admin_state(key, value, updated_at)
         VALUES (?1, json_object('owner', 'wms-manager'), ?2)
         ON CONFLICT(key) DO NOTHING",
        params![MIGRATION_LOCK_KEY, Utc::now().to_rfc3339()],
    )?;
    let owner: String = transaction.query_row(
        "SELECT json_extract(value, '$.owner') FROM admin_state WHERE key = ?1",
        [MIGRATION_LOCK_KEY],
        |row| row.get(0),
    )?;
    if owner != "wms-manager" {
        return Err(Error::Message(
            "The manager migration lock belongs to another process.".into(),
        ));
    }
    let mut statement =
        transaction.prepare("SELECT id, checksum FROM admin_schema_migration ORDER BY id")?;
    let recorded = statement
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(statement);
    let mut applied = Vec::new();
    for migration in MIGRATION_FILES {
        if let Some((_, checksum)) = recorded.iter().find(|(id, _)| id == migration.id) {
            if !checksum.eq_ignore_ascii_case(&checksum_hex(migration.sql)) {
                return Err(Error::Message(format!(
                    "Migration '{}' has changed after it was applied; add a new migration.",
                    migration.id
                )));
            }
            continue;
        }
        transaction.execute_batch(migration.sql)?;
        transaction.execute(
            "INSERT INTO admin_schema_migration(id, applied_at, checksum) VALUES (?1, ?2, ?3)",
            params![
                migration.id,
                Utc::now().to_rfc3339(),
                checksum_hex(migration.sql)
            ],
        )?;
        applied.push(migration.id.to_string());
    }
    transaction.commit()?;
    Ok(applied)
}

pub(crate) fn admin_count(connection: &Mutex<Connection>) -> Result<i64> {
    Ok(lock(connection).query_row("SELECT count(*) FROM admin_user", [], |row| row.get(0))?)
}

pub(crate) fn create_first_superadmin(
    connection: &Mutex<Connection>,
    username: &str,
    password: &str,
    display_name: &str,
) -> Result<i64> {
    validate_credentials(username, password)?;
    if admin_count(connection)? != 0 {
        return Err(Error::Message(
            "Setup is permanently locked after the first admin account exists.".into(),
        ));
    }
    let mut connection = lock(connection);
    let transaction = connection.transaction()?;
    let count: i64 =
        transaction.query_row("SELECT count(*) FROM admin_user", [], |row| row.get(0))?;
    if count != 0 {
        return Err(Error::Message(
            "Another admin was created concurrently.".into(),
        ));
    }
    let id = insert_user(
        &transaction,
        username.trim(),
        display_name.trim(),
        &hash_password_with_iterations(password, TEST_PASSWORD_ITERATIONS)?,
        true,
        true,
        None,
    )?;
    transaction.execute(
        "INSERT INTO admin_role(name, description, is_system, created_at, updated_at)
         VALUES ('SuperAdmin', 'Full manager access', 1, ?1, ?2)",
        params![Utc::now().to_rfc3339(), Utc::now().to_rfc3339()],
    )?;
    let role_id = transaction.last_insert_rowid();
    for key in access::ALL_PERMISSIONS {
        transaction.execute(
            "INSERT INTO admin_role_permission(role_id, permission_key) VALUES (?1, ?2)",
            params![role_id, key],
        )?;
    }
    transaction.execute(
        "INSERT INTO admin_user_role(user_id, role_id) VALUES (?1, ?2)",
        params![id, role_id],
    )?;
    write_audit_tx(
        &transaction,
        None,
        "setup",
        "admin.create",
        Some(username.trim()),
        None,
    )?;
    transaction.commit()?;
    Ok(id)
}

pub(crate) fn authenticate(
    connection: &Mutex<Connection>,
    request: &SignInRequest,
) -> Result<AuthenticatedSession> {
    let username = request.username.trim();
    let stored = lock(connection)
        .query_row(
            "SELECT id, username, display_name, password_hash, is_active, is_superadmin,
                    failed_attempts, locked_until, last_login_at, created_at
             FROM admin_user WHERE username = ?1 COLLATE NOCASE",
            [username],
            map_user,
        )
        .optional()?;
    let now = Utc::now();
    let failed = stored
        .as_ref()
        .is_none_or(|user| !verify_password(&request.password, &user.password_hash));
    if let Some(ref user) = stored {
        if !user.is_active {
            return Err(Error::Message("This admin account is disabled.".into()));
        }
        if user.locked_until.is_some_and(|until| until > now) {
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
            lock(connection).execute(
                "UPDATE admin_user SET failed_attempts = ?1, locked_until = ?2 WHERE id = ?3",
                params![
                    attempts,
                    locked_until.map(|time| time.to_rfc3339()),
                    user.id
                ],
            )?;
            write_audit_on(
                &lock(connection),
                Some(user.id),
                &user.username,
                "auth.failed",
                Some("admin_session"),
                None,
            )?;
        }
        return Err(Error::Message("Invalid username or password.".into()));
    }
    let user = stored.expect("failed sign-in returned above");
    let lifetime_days = if request.remember {
        load_config(connection)
            .unwrap_or_default()
            .security
            .remember_session_days
    } else {
        load_config(connection)
            .unwrap_or_default()
            .security
            .session_days
    };
    let token = new_token()?;
    let expires_at = now + chrono::Duration::days(lifetime_days);
    let mut connection = lock(connection);
    let transaction = connection.transaction()?;
    let id = transaction.query_row(
        "INSERT INTO admin_session(user_id, token_hash, issued_at, expires_at, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5) RETURNING id",
        params![
            user.id,
            hash_token(&token),
            now.to_rfc3339(),
            expires_at.to_rfc3339(),
            now.to_rfc3339(),
        ],
        |row| row.get(0),
    )?;
    transaction.execute(
        "UPDATE admin_user SET failed_attempts = 0, locked_until = NULL, last_login_at = ?1,
                password_hash = CASE WHEN ?2 = 1 THEN ?3 ELSE password_hash END
         WHERE id = ?4",
        params![
            now.to_rfc3339(),
            needs_rehash(&user.password_hash) as i64,
            if needs_rehash(&user.password_hash) {
                hash_password(&request.password)?
            } else {
                String::new()
            },
            user.id
        ],
    )?;
    write_audit_tx(
        &transaction,
        Some(user.id),
        &user.username,
        "auth.login",
        Some("admin_session"),
        None,
    )?;
    transaction.commit()?;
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

pub(crate) fn resume_session(
    connection: &Mutex<Connection>,
    session_id: i64,
    token: &str,
) -> Result<Session> {
    let now = Utc::now().to_rfc3339();
    let session = lock(connection)
        .query_row(
            "SELECT s.id, s.user_id, u.username, u.is_superadmin, s.expires_at
             FROM admin_session s JOIN admin_user u ON u.id = s.user_id
             WHERE s.id = ?1 AND s.token_hash = ?2 AND s.revoked_at IS NULL
               AND s.expires_at > ?3 AND u.is_active = 1",
            params![session_id, hash_token(token), now],
            |row| {
                Ok(Session {
                    id: row.get(0)?,
                    user_id: row.get(1)?,
                    username: row.get(2)?,
                    is_superadmin: row.get(3)?,
                    expires_at: parse_time(&row.get::<_, String>(4)?).map_err(|error| {
                        rusqlite::Error::FromSqlConversionFailure(
                            4,
                            rusqlite::types::Type::Text,
                            Box::new(error),
                        )
                    })?,
                })
            },
        )
        .optional()?
        .ok_or(Error::SessionInvalid)?;
    lock(connection).execute(
        "UPDATE admin_session SET last_used_at = ?1 WHERE id = ?2",
        params![Utc::now().to_rfc3339(), session.id],
    )?;
    Ok(session)
}

/// Deliberately does NOT verify the session first: logging out a session the
/// database has already revoked (or that merely expired) must stay possible —
/// it is the cleanup path of a stale CLI session file. First revocation wins
/// (`revoked_at IS NULL`), matching the panel's RevokeByTokenHash.
pub(crate) fn logout(connection: &Mutex<Connection>, session: &Session) -> Result<()> {
    lock(connection).execute(
        "UPDATE admin_session SET revoked_at = ?1, revoked_reason = 'logout'
         WHERE id = ?2 AND revoked_at IS NULL",
        params![Utc::now().to_rfc3339(), session.id],
    )?;
    write_audit_on(
        &lock(connection),
        Some(session.user_id),
        &session.username,
        "auth.logout",
        Some("admin_session"),
        None,
    )
}

/// Confirm a caller-supplied `Session` still matches a live row: same id and
/// user, not revoked, not expired, account active, SuperAdmin flag unchanged.
/// Every Session-taking operation reaches here (directly or through
/// `permissions`), so a struct from a session file cannot outlive a
/// revocation, a disabled account or a demotion.
pub(crate) fn verify_session(connection: &Mutex<Connection>, session: &Session) -> Result<()> {
    let live: Option<i64> = lock(connection)
        .query_row(
            "SELECT 1 FROM admin_session s JOIN admin_user u ON u.id = s.user_id
             WHERE s.id = ?1 AND s.user_id = ?2 AND s.revoked_at IS NULL
               AND s.expires_at > ?3 AND u.is_active = 1 AND u.is_superadmin = ?4
             LIMIT 1",
            params![
                session.id,
                session.user_id,
                Utc::now().to_rfc3339(),
                session.is_superadmin
            ],
            |row| row.get(0),
        )
        .optional()?;
    if live.is_some() {
        Ok(())
    } else {
        Err(Error::Message(
            "The admin session has expired or was revoked. Sign in again.".into(),
        ))
    }
}

pub(crate) fn permissions(
    connection: &Mutex<Connection>,
    session: &Session,
) -> Result<std::collections::BTreeSet<String>> {
    // Re-resolve the session ROW before trusting any field of the struct —
    // a stale struct claiming the SuperAdmin flag must not answer with the
    // whole catalogue after the account was demoted in the database.
    verify_session(connection, session)?;
    if session.is_superadmin {
        return Ok(access::effective_permissions(true, Vec::new(), Vec::new()));
    }
    let connection = lock(connection);
    let mut statement = connection.prepare(
        "SELECT permission_key FROM admin_role_permission rp
         JOIN admin_user_role ur ON ur.role_id = rp.role_id WHERE ur.user_id = ?1
         UNION SELECT permission_key FROM admin_user_permission WHERE user_id = ?1",
    )?;
    let keys = statement
        .query_map([session.user_id], |row| row.get(0))?
        .collect::<rusqlite::Result<Vec<String>>>()?;
    Ok(access::effective_permissions(false, keys, Vec::new()))
}

pub(crate) fn list_admins(
    connection: &Mutex<Connection>,
    actor: &Session,
) -> Result<Vec<AdminUser>> {
    ensure_permission(connection, actor, access::ADMINS_MANAGE)?;
    let connection = lock(connection);
    let mut statement = connection.prepare(
        "SELECT id, username, display_name, password_hash, is_active, is_superadmin,
                failed_attempts, locked_until, last_login_at, created_at
         FROM admin_user ORDER BY username COLLATE NOCASE",
    )?;
    users_from(&mut statement)
}

pub(crate) fn create_admin(
    connection: &Mutex<Connection>,
    actor: &Session,
    username: &str,
    password: &str,
    display_name: &str,
    is_superadmin: bool,
) -> Result<i64> {
    ensure_permission(connection, actor, access::ADMINS_MANAGE)?;
    validate_credentials(username, password)?;
    if is_superadmin && !actor.is_superadmin {
        return Err(Error::Message(
            "Only a SuperAdmin can create another SuperAdmin.".into(),
        ));
    }
    let mut connection = lock(connection);
    let transaction = connection.transaction()?;
    let id = insert_user(
        &transaction,
        username.trim(),
        display_name.trim(),
        &hash_password_with_iterations(password, TEST_PASSWORD_ITERATIONS)?,
        is_superadmin,
        true,
        Some(actor.user_id),
    )?;
    write_audit_tx(
        &transaction,
        Some(actor.user_id),
        &actor.username,
        "admin.create",
        Some(username.trim()),
        None,
    )?;
    transaction.commit()?;
    Ok(id)
}

pub(crate) fn update_admin(
    connection: &Mutex<Connection>,
    actor: &Session,
    target_id: i64,
    is_active: bool,
    is_superadmin: bool,
) -> Result<()> {
    ensure_permission(connection, actor, access::ADMINS_MANAGE)?;
    let target = find_user(connection, target_id)?
        .ok_or_else(|| Error::Message("Admin not found.".into()))?;
    if is_superadmin && !target.is_superadmin && !actor.is_superadmin {
        return Err(Error::Message(
            "Only a SuperAdmin can grant SuperAdmin.".into(),
        ));
    }
    let guard = lock(connection);
    let count: u32 = guard.query_row(
        "SELECT count(*) FROM admin_user WHERE is_active = 1 AND is_superadmin = 1",
        [],
        |row| row.get(0),
    )?;
    if !access::can_deactivate(
        target.is_superadmin,
        target.is_active,
        target.id == actor.user_id,
        count,
    ) || !access::can_drop_superadmin(target.is_superadmin, target.id == actor.user_id, count)
        || (target.is_superadmin && is_superadmin && !target.is_active && count == 0)
    {
        return Err(Error::Message(
            "Cannot disable yourself or weaken the last active SuperAdmin.".into(),
        ));
    }
    drop(guard);
    let mut connection = lock(connection);
    let transaction = connection.transaction()?;
    transaction.execute(
        "UPDATE admin_state SET value = value WHERE key = ?1",
        [MIGRATION_LOCK_KEY],
    )?;
    let actor_is_active: bool = transaction.query_row(
        "SELECT is_active = 1 FROM admin_user WHERE id = ?1",
        [actor.user_id],
        |row| row.get(0),
    )?;
    if !actor_is_active {
        return Err(Error::Message(
            "The actor account is no longer active.".into(),
        ));
    }
    let count: u32 = transaction.query_row(
        "SELECT count(*) FROM admin_user WHERE is_active = 1 AND is_superadmin = 1",
        [],
        |row| row.get(0),
    )?;
    if !access::can_deactivate(
        target.is_superadmin,
        target.is_active,
        target.id == actor.user_id,
        count,
    ) || !access::can_drop_superadmin(target.is_superadmin, target.id == actor.user_id, count)
        || (target.is_superadmin && is_superadmin && !target.is_active && count == 0)
    {
        return Err(Error::Message(
            "Cannot disable yourself or weaken the last active SuperAdmin.".into(),
        ));
    }
    transaction.execute(
        "UPDATE admin_user SET is_active = ?1, is_superadmin = ?2, updated_at = ?3, updated_by = ?4
         WHERE id = ?5",
        params![
            is_active,
            is_superadmin,
            Utc::now().to_rfc3339(),
            actor.user_id,
            target_id
        ],
    )?;
    let changed = transaction.query_row(
        "SELECT count(*) FROM admin_user WHERE id = ?1",
        [target_id],
        |row| row.get::<_, u32>(0),
    )?;
    if changed != 1 {
        return Err(Error::Message("Admin update was not applied.".into()));
    }
    transaction.execute(
        "UPDATE admin_session SET revoked_at = ?1, revoked_reason = 'account_changed'
         WHERE user_id = ?2 AND revoked_at IS NULL",
        params![Utc::now().to_rfc3339(), target_id],
    )?;
    write_audit_tx(
        &transaction,
        Some(actor.user_id),
        &actor.username,
        "admin.update",
        Some(&target.username),
        Some(&format!("active={is_active},superadmin={is_superadmin}")),
    )?;
    transaction.commit()?;
    Ok(())
}

pub(crate) fn audit(
    connection: &Mutex<Connection>,
    actor: &Session,
    limit: u32,
) -> Result<Vec<AuditEntry>> {
    ensure_permission(connection, actor, access::AUDIT_VIEW)?;
    let connection = lock(connection);
    let mut statement = connection.prepare(
        "SELECT id, actor_id, actor_name, action, target, detail, created_at
         FROM admin_audit_log ORDER BY id DESC LIMIT ?1",
    )?;
    let rows = statement.query_map([limit], |row| {
        Ok(AuditEntry {
            id: row.get(0)?,
            actor_id: row.get(1)?,
            actor_name: row.get(2)?,
            action: row.get(3)?,
            target: row.get(4)?,
            detail: row.get(5)?,
            created_at: parse_time(&row.get::<_, String>(6)?).map_err(|error| {
                rusqlite::Error::FromSqlConversionFailure(
                    6,
                    rusqlite::types::Type::Text,
                    Box::new(error),
                )
            })?,
        })
    })?;
    rows.collect::<rusqlite::Result<Vec<_>>>()
        .map_err(Error::from)
}

pub(crate) fn write_audit(
    connection: &Mutex<Connection>,
    actor: &Session,
    action: &str,
    target: Option<&str>,
    detail: Option<&str>,
) -> Result<()> {
    // Unlike the permission-gated operations this one has no
    // ensure_permission on its path, so the session row is verified here —
    // an audit line must never be written on behalf of a session the
    // database has already revoked.
    verify_session(connection, actor)?;
    write_audit_on(
        &lock(connection),
        Some(actor.user_id),
        &actor.username,
        action,
        target,
        detail,
    )
}

pub(crate) fn record_process(connection: &Mutex<Connection>, state: &ProcessState) -> Result<()> {
    lock(connection).execute(
        "INSERT INTO admin_state(key, value, updated_at) VALUES (?1, ?2, ?3)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
        params![
            PROCESS_STATE_KEY,
            serde_json::to_string(state)?,
            Utc::now().to_rfc3339()
        ],
    )?;
    Ok(())
}

pub(crate) fn process_state(connection: &Mutex<Connection>) -> Result<Option<ProcessState>> {
    let value = lock(connection)
        .query_row(
            "SELECT value FROM admin_state WHERE key = ?1",
            [PROCESS_STATE_KEY],
            |row| row.get::<_, String>(0),
        )
        .optional()?;
    value
        .map(|value| serde_json::from_str(&value).map_err(Error::from))
        .transpose()
}

pub(crate) fn clear_process_state(connection: &Mutex<Connection>) -> Result<()> {
    lock(connection).execute(
        "DELETE FROM admin_state WHERE key = ?1",
        [PROCESS_STATE_KEY],
    )?;
    Ok(())
}

pub(crate) fn load_config(connection: &Mutex<Connection>) -> Result<ManagerConfig> {
    match lock(connection)
        .query_row(
            "SELECT value FROM admin_state WHERE key = 'manager.config'",
            [],
            |row| row.get::<_, String>(0),
        )
        .optional()?
    {
        Some(value) => Ok(serde_json::from_str(&value)?),
        None => Ok(ManagerConfig::default()),
    }
}

pub(crate) fn save_config(
    connection: &Mutex<Connection>,
    actor: &Session,
    config: &ManagerConfig,
) -> Result<()> {
    ensure_permission(connection, actor, access::SETTINGS_UPDATE)?;
    validate_config(config, postgres_data_directory(config).as_deref())?;
    let mut connection = lock(connection);
    let transaction = connection.transaction()?;
    transaction.execute(
        "INSERT INTO admin_state(key, value, updated_at) VALUES ('manager.config', ?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
        params![serde_json::to_string(config)?, Utc::now().to_rfc3339()],
    )?;
    write_audit_tx(
        &transaction,
        Some(actor.user_id),
        &actor.username,
        "settings.update",
        Some("manager.config"),
        None,
    )?;
    transaction.commit()?;
    Ok(())
}

pub(crate) fn record_backup(
    connection: &Mutex<Connection>,
    actor: &Session,
    record: &BackupRecord,
) -> Result<()> {
    ensure_permission(connection, actor, access::BACKUP_MANAGE)?;
    lock(connection).execute(
        "INSERT INTO backup_history(file_path, sha256, size_bytes, database_name, created_at, actor_id)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![record.file_path, record.sha256, record.size_bytes, record.database_name, record.created_at.to_rfc3339(), actor.user_id],
    )?;
    Ok(())
}

pub(crate) fn backups(
    connection: &Mutex<Connection>,
    actor: &Session,
) -> Result<Vec<BackupRecord>> {
    ensure_permission(connection, actor, access::BACKUP_MANAGE)?;
    let connection = lock(connection);
    let mut statement = connection.prepare(
        "SELECT id, file_path, sha256, size_bytes, database_name, created_at, actor_id
         FROM backup_history ORDER BY id DESC",
    )?;
    let rows = statement.query_map([], |row| {
        Ok(BackupRecord {
            id: row.get(0)?,
            file_path: row.get(1)?,
            sha256: row.get(2)?,
            size_bytes: row.get(3)?,
            database_name: row.get(4)?,
            created_at: parse_time(&row.get::<_, String>(5)?).map_err(|error| {
                rusqlite::Error::FromSqlConversionFailure(
                    5,
                    rusqlite::types::Type::Text,
                    Box::new(error),
                )
            })?,
            actor_id: row.get(6)?,
        })
    })?;
    rows.collect::<rusqlite::Result<Vec<_>>>()
        .map_err(Error::from)
}

pub(crate) fn find_user(connection: &Mutex<Connection>, id: i64) -> Result<Option<AdminUser>> {
    lock(connection)
        .query_row(
            "SELECT id, username, display_name, password_hash, is_active, is_superadmin,
                    failed_attempts, locked_until, last_login_at, created_at
             FROM admin_user WHERE id = ?1",
            [id],
            map_public_user,
        )
        .optional()
        .map_err(Error::from)
}

fn ensure_permission(
    connection: &Mutex<Connection>,
    session: &Session,
    permission: &str,
) -> Result<()> {
    if access::can(&permissions(connection, session)?, permission) {
        Ok(())
    } else {
        Err(Error::Message(format!("Missing permission: {permission}")))
    }
}

fn users_from(statement: &mut rusqlite::Statement<'_>) -> Result<Vec<AdminUser>> {
    let rows = statement.query_map([], map_public_user)?;
    rows.collect::<rusqlite::Result<Vec<_>>>()
        .map_err(Error::from)
}

fn map_public_user(row: &rusqlite::Row<'_>) -> rusqlite::Result<AdminUser> {
    let mut user = map_user(row)?;
    user.password_hash.clear();
    Ok(user)
}

fn map_user(row: &rusqlite::Row<'_>) -> rusqlite::Result<AdminUser> {
    Ok(AdminUser {
        id: row.get(0)?,
        username: row.get(1)?,
        display_name: row.get(2)?,
        password_hash: row.get(3)?,
        is_active: row.get(4)?,
        is_superadmin: row.get(5)?,
        failed_attempts: row.get(6)?,
        locked_until: row
            .get::<_, Option<String>>(7)?
            .as_deref()
            .map(parse_time)
            .transpose()
            .map_err(|error| {
                rusqlite::Error::FromSqlConversionFailure(
                    7,
                    rusqlite::types::Type::Text,
                    Box::new(error),
                )
            })?,
        last_login_at: row
            .get::<_, Option<String>>(8)?
            .as_deref()
            .map(parse_time)
            .transpose()
            .map_err(|error| {
                rusqlite::Error::FromSqlConversionFailure(
                    8,
                    rusqlite::types::Type::Text,
                    Box::new(error),
                )
            })?,
        created_at: parse_time(&row.get::<_, String>(9)?).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(
                9,
                rusqlite::types::Type::Text,
                Box::new(error),
            )
        })?,
    })
}

fn insert_user(
    transaction: &Transaction<'_>,
    username: &str,
    display_name: &str,
    password_hash: &str,
    is_superadmin: bool,
    is_active: bool,
    actor_id: Option<i64>,
) -> Result<i64> {
    transaction
        .query_row(
            "INSERT INTO admin_user(username, display_name, password_hash, is_active, is_superadmin, created_at, created_by)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) RETURNING id, is_active, is_superadmin",
            params![username, display_name, password_hash, is_active, is_superadmin, Utc::now().to_rfc3339(), actor_id],
            |row| {
                let id = row.get(0)?;
                let stored_active: bool = row.get(1)?;
                let stored_superadmin: bool = row.get(2)?;
                if stored_active != is_active || stored_superadmin != is_superadmin {
                    return Err(rusqlite::Error::InvalidQuery);
                }
                Ok(id)
            },
        )
        .map_err(|error| duplicate_username_error(error, username))
}

/// The username column is `COLLATE NOCASE UNIQUE` (SQLite) / citext UNIQUE
/// (PostgreSQL): a case-insensitive duplicate is a constraint violation the
/// operator must be able to read, not a bare driver error.
fn duplicate_username_error(error: rusqlite::Error, username: &str) -> Error {
    if let rusqlite::Error::SqliteFailure(failure, _) = &error {
        if failure.code == rusqlite::ffi::ErrorCode::ConstraintViolation {
            return Error::Message(format!(
                "The username '{username}' already exists (usernames ignore letter case)."
            ));
        }
    }
    Error::from(error)
}

fn write_audit_on(
    connection: &Connection,
    actor_id: Option<i64>,
    actor_name: &str,
    action: &str,
    target: Option<&str>,
    detail: Option<&str>,
) -> Result<()> {
    connection.execute(
        "INSERT INTO admin_audit_log(actor_id, actor_name, action, target, detail, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            actor_id,
            actor_name,
            action,
            target,
            detail,
            Utc::now().to_rfc3339()
        ],
    )?;
    Ok(())
}

fn write_audit_tx(
    transaction: &Transaction<'_>,
    actor_id: Option<i64>,
    actor_name: &str,
    action: &str,
    target: Option<&str>,
    detail: Option<&str>,
) -> Result<()> {
    transaction.execute(
        "INSERT INTO admin_audit_log(actor_id, actor_name, action, target, detail, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            actor_id,
            actor_name,
            action,
            target,
            detail,
            Utc::now().to_rfc3339()
        ],
    )?;
    Ok(())
}

const MIGRATIONS: &str = r#"
CREATE TABLE IF NOT EXISTS admin_schema_migration (
    id TEXT PRIMARY KEY,
    applied_at TEXT NOT NULL,
    checksum TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS admin_user (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    username TEXT NOT NULL COLLATE NOCASE UNIQUE,
    display_name TEXT NOT NULL DEFAULT '',
    password_hash TEXT NOT NULL,
    is_active INTEGER NOT NULL DEFAULT 1 CHECK(is_active IN (0,1)),
    is_superadmin INTEGER NOT NULL DEFAULT 0 CHECK(is_superadmin IN (0,1)),
    failed_attempts INTEGER NOT NULL DEFAULT 0,
    locked_until TEXT,
    last_login_at TEXT,
    created_at TEXT NOT NULL,
    created_by INTEGER REFERENCES admin_user(id),
    updated_at TEXT,
    updated_by INTEGER REFERENCES admin_user(id),
    version INTEGER NOT NULL DEFAULT 1
);
CREATE TABLE IF NOT EXISTS admin_role (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT NOT NULL COLLATE NOCASE UNIQUE,
    description TEXT NOT NULL DEFAULT '',
    is_system INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    version INTEGER NOT NULL DEFAULT 1
);
CREATE TABLE IF NOT EXISTS admin_role_permission (
    role_id INTEGER NOT NULL REFERENCES admin_role(id) ON DELETE CASCADE,
    permission_key TEXT NOT NULL,
    PRIMARY KEY(role_id, permission_key)
);
CREATE TABLE IF NOT EXISTS admin_user_role (
    user_id INTEGER NOT NULL REFERENCES admin_user(id) ON DELETE CASCADE,
    role_id INTEGER NOT NULL REFERENCES admin_role(id) ON DELETE CASCADE,
    PRIMARY KEY(user_id, role_id)
);
CREATE TABLE IF NOT EXISTS admin_user_permission (
    user_id INTEGER NOT NULL REFERENCES admin_user(id) ON DELETE CASCADE,
    permission_key TEXT NOT NULL,
    PRIMARY KEY(user_id, permission_key)
);
CREATE TABLE IF NOT EXISTS admin_session (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id INTEGER NOT NULL REFERENCES admin_user(id) ON DELETE CASCADE,
    token_hash TEXT NOT NULL UNIQUE,
    issued_at TEXT NOT NULL,
    expires_at TEXT NOT NULL,
    last_used_at TEXT,
    revoked_at TEXT,
    revoked_reason TEXT,
    created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_admin_session_user ON admin_session(user_id);
CREATE INDEX IF NOT EXISTS idx_admin_session_expiry ON admin_session(expires_at);
CREATE TABLE IF NOT EXISTS admin_audit_log (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    actor_id INTEGER REFERENCES admin_user(id),
    actor_name TEXT NOT NULL,
    action TEXT NOT NULL,
    target TEXT,
    detail TEXT,
    created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_admin_audit_created ON admin_audit_log(id DESC);
CREATE TABLE IF NOT EXISTS admin_state (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS backup_history (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    file_path TEXT NOT NULL,
    sha256 TEXT NOT NULL,
    size_bytes INTEGER NOT NULL,
    database_name TEXT NOT NULL,
    created_at TEXT NOT NULL,
    actor_id INTEGER REFERENCES admin_user(id)
);
CREATE TRIGGER IF NOT EXISTS admin_audit_append_only_update
BEFORE UPDATE ON admin_audit_log BEGIN SELECT RAISE(ABORT, 'audit is append-only'); END;
CREATE TRIGGER IF NOT EXISTS admin_audit_append_only_delete
BEFORE DELETE ON admin_audit_log BEGIN SELECT RAISE(ABORT, 'audit is append-only'); END;
"#;

struct MigrationFile {
    id: &'static str,
    sql: &'static str,
}

/// The SQLite rollback store mirrors only the app-side administration tables.
/// This is a separate local store, not a replica of PostgreSQL: changes made here
/// never synchronize to the live database, and the UI says so explicitly.
const WORKSPACE_MIGRATIONS: &str = r#"
CREATE TABLE IF NOT EXISTS org (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    code TEXT NOT NULL COLLATE NOCASE UNIQUE,
    name TEXT NOT NULL,
    created_at TEXT NOT NULL,
    created_by INTEGER REFERENCES app_user(id),
    updated_at TEXT NOT NULL,
    updated_by INTEGER REFERENCES app_user(id),
    version INTEGER NOT NULL DEFAULT 1
);
CREATE TABLE IF NOT EXISTS app_user (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    org_id INTEGER NOT NULL REFERENCES org(id),
    username TEXT NOT NULL COLLATE NOCASE UNIQUE,
    display_name TEXT NOT NULL,
    role TEXT NOT NULL CHECK(role IN ('Admin','Operator')),
    password_hash TEXT NOT NULL,
    is_active INTEGER NOT NULL DEFAULT 1 CHECK(is_active IN (0,1)),
    failed_attempts INTEGER NOT NULL DEFAULT 0,
    locked_until TEXT,
    last_login_at TEXT,
    created_at TEXT NOT NULL,
    created_by INTEGER REFERENCES app_user(id),
    updated_at TEXT NOT NULL,
    updated_by INTEGER REFERENCES app_user(id),
    version INTEGER NOT NULL DEFAULT 1
);
CREATE INDEX IF NOT EXISTS idx_app_user_org ON app_user(org_id);
CREATE TABLE IF NOT EXISTS app_role (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    key TEXT NOT NULL UNIQUE,
    name TEXT NOT NULL COLLATE NOCASE UNIQUE,
    description TEXT NOT NULL DEFAULT '',
    is_system INTEGER NOT NULL DEFAULT 0 CHECK(is_system IN (0,1)),
    is_active INTEGER NOT NULL DEFAULT 1 CHECK(is_active IN (0,1)),
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    updated_by INTEGER REFERENCES app_user(id),
    version INTEGER NOT NULL DEFAULT 1
);
CREATE TABLE IF NOT EXISTS app_role_permission (
    role_id INTEGER NOT NULL REFERENCES app_role(id) ON DELETE CASCADE,
    permission_key TEXT NOT NULL,
    PRIMARY KEY(role_id, permission_key)
);
CREATE TABLE IF NOT EXISTS project (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    org_id INTEGER NOT NULL REFERENCES org(id),
    code TEXT NOT NULL COLLATE NOCASE UNIQUE,
    name TEXT NOT NULL DEFAULT '',
    client TEXT NOT NULL DEFAULT '',
    location TEXT NOT NULL DEFAULT '',
    site TEXT NOT NULL DEFAULT '',
    id_prefix TEXT NOT NULL DEFAULT '',
    id_width INTEGER NOT NULL DEFAULT 4,
    cert_no_prefix TEXT NOT NULL DEFAULT '',
    cert_no_width INTEGER NOT NULL DEFAULT 4,
    rev INTEGER NOT NULL DEFAULT 0,
    qac_settings TEXT NOT NULL DEFAULT '{}',
    form_templates TEXT NOT NULL DEFAULT '{}',
    weld_map TEXT NOT NULL DEFAULT '{}',
    register_template TEXT NOT NULL DEFAULT '{}',
    branding TEXT NOT NULL DEFAULT '{}',
    deleted_at TEXT,
    deleted_by INTEGER REFERENCES app_user(id),
    created_at TEXT NOT NULL,
    created_by INTEGER REFERENCES app_user(id),
    updated_at TEXT NOT NULL,
    updated_by INTEGER REFERENCES app_user(id),
    version INTEGER NOT NULL DEFAULT 1
);
CREATE INDEX IF NOT EXISTS idx_project_org ON project(org_id);
CREATE TABLE IF NOT EXISTS project_member (
    org_id INTEGER NOT NULL REFERENCES org(id),
    user_id INTEGER NOT NULL REFERENCES app_user(id),
    project_id INTEGER NOT NULL REFERENCES project(id),
    role_id INTEGER NOT NULL REFERENCES app_role(id),
    created_at TEXT NOT NULL,
    created_by INTEGER REFERENCES app_user(id),
    updated_at TEXT NOT NULL,
    updated_by INTEGER REFERENCES app_user(id),
    version INTEGER NOT NULL DEFAULT 1,
    PRIMARY KEY(user_id, project_id)
);
CREATE INDEX IF NOT EXISTS idx_project_member_project ON project_member(project_id);
CREATE INDEX IF NOT EXISTS idx_project_member_role ON project_member(role_id);
CREATE TABLE IF NOT EXISTS auth_session (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    org_id INTEGER NOT NULL REFERENCES org(id),
    user_id INTEGER NOT NULL REFERENCES app_user(id),
    access_token_hash TEXT NOT NULL UNIQUE,
    refresh_token_hash TEXT NOT NULL UNIQUE,
    issued_at TEXT NOT NULL,
    access_expires_at TEXT NOT NULL,
    refresh_expires_at TEXT NOT NULL,
    last_used_at TEXT,
    revoked_at TEXT,
    revoked_reason TEXT,
    device_label TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    updated_by INTEGER REFERENCES app_user(id),
    version INTEGER NOT NULL DEFAULT 1
);
CREATE INDEX IF NOT EXISTS idx_auth_session_user ON auth_session(user_id);
CREATE INDEX IF NOT EXISTS idx_auth_session_revoked ON auth_session(revoked_at);
CREATE INDEX IF NOT EXISTS idx_auth_session_refresh_expiry ON auth_session(refresh_expires_at);
CREATE TABLE IF NOT EXISTS audit_log (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    org_id INTEGER NOT NULL REFERENCES org(id),
    entity TEXT NOT NULL,
    entity_id TEXT NOT NULL,
    action TEXT NOT NULL,
    diff_json TEXT NOT NULL DEFAULT '{}',
    before_json TEXT,
    after_json TEXT,
    actor_id INTEGER REFERENCES app_user(id),
    created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_audit_log_created ON audit_log(created_at DESC, id DESC);
CREATE INDEX IF NOT EXISTS idx_audit_log_org_created ON audit_log(org_id, created_at DESC, id DESC);
CREATE TRIGGER IF NOT EXISTS audit_log_append_only_update
BEFORE UPDATE ON audit_log BEGIN SELECT RAISE(ABORT, 'audit is append-only'); END;
CREATE TRIGGER IF NOT EXISTS audit_log_append_only_delete
BEFORE DELETE ON audit_log BEGIN SELECT RAISE(ABORT, 'audit is append-only'); END;
"#;

const MIGRATION_FILES: &[MigrationFile] = &[
    MigrationFile {
        id: "0001_admin_foundation",
        sql: MIGRATIONS,
    },
    MigrationFile {
        id: "0002_workspace_mirror",
        sql: WORKSPACE_MIGRATIONS,
    },
];

#[cfg(test)]
mod tests {
    use super::super::ADMIN_DB_FILE;
    use super::super::AdminDb;
    use super::super::PASSWORD_ITERATIONS;
    use super::*;
    use tempfile::tempdir;

    /// Sessions used to act must come from `authenticate` — the session
    /// verification rejects hand-built structs, which is exactly the
    /// property under test.
    fn sign_in(db: &mut AdminDb, username: &str) -> Session {
        db.authenticate(&SignInRequest {
            username: username.into(),
            password: "Matkhau1@".into(),
            remember: false,
        })
        .unwrap()
        .session
    }

    #[test]
    fn setup_is_locked_and_password_format_is_dotnet_compatible() {
        let directory = tempdir().unwrap();
        let mut db = AdminDb::open(&directory.path().join(ADMIN_DB_FILE)).unwrap();
        db.migrate().unwrap();
        let id = db
            .create_first_superadmin("Admin", "Matkhau1@", "Administrator")
            .unwrap();
        let stored: String = db
            .connection()
            .query_row(
                "SELECT password_hash FROM admin_user WHERE id = ?1",
                [id],
                |row| row.get(0),
            )
            .unwrap();
        assert!(stored.starts_with(&format!("pbkdf2$sha256${TEST_PASSWORD_ITERATIONS}$")));
        assert!(verify_password("Matkhau1@", &stored));
        assert!(!verify_password("wrong", &stored));
        // A successful sign-in re-hashes the setup-time test-count hash up to
        // the production iteration count (needs_rehash), like the panel does.
        let session = sign_in(&mut db, "Admin");
        assert_eq!(session.user_id, id);
        let rehashed: String = db
            .connection()
            .query_row(
                "SELECT password_hash FROM admin_user WHERE id = ?1",
                [id],
                |row| row.get(0),
            )
            .unwrap();
        assert!(
            rehashed.starts_with(&format!("pbkdf2$sha256${PASSWORD_ITERATIONS}$")),
            "sign-in re-hashes to {PASSWORD_ITERATIONS} iterations: {rehashed}"
        );
        assert!(verify_password("Matkhau1@", &rehashed));
        let users = db.list_admins(&session).unwrap();
        assert!(users[0].password_hash.is_empty());
        assert!(
            db.create_first_superadmin("Other", "Matkhau1@", "Other")
                .is_err()
        );
    }

    #[test]
    fn session_tokens_are_hashed_and_logout_revokes_them() {
        let directory = tempdir().unwrap();
        let mut db = AdminDb::open(&directory.path().join(ADMIN_DB_FILE)).unwrap();
        db.migrate().unwrap();
        db.create_first_superadmin("Admin", "Matkhau1@", "Admin")
            .unwrap();
        let authenticated = db
            .authenticate(&SignInRequest {
                username: "Admin".into(),
                password: "Matkhau1@".into(),
                remember: false,
            })
            .unwrap();
        let stored: String = db
            .connection()
            .query_row(
                "SELECT token_hash FROM admin_session WHERE id = ?1",
                [authenticated.session.id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(stored, hash_token(&authenticated.token));
        assert_ne!(stored, authenticated.token);
        assert_eq!(
            db.resume_session(authenticated.session.id, &authenticated.token)
                .unwrap()
                .id,
            authenticated.session.id
        );
        assert!(
            db.resume_session(authenticated.session.id, "wrong")
                .is_err()
        );
        db.logout(&authenticated.session).unwrap();
        assert!(
            db.resume_session(authenticated.session.id, &authenticated.token)
                .is_err()
        );
    }

    #[test]
    fn failed_signins_lock_the_admin_account() {
        let directory = tempdir().unwrap();
        let mut db = AdminDb::open(&directory.path().join(ADMIN_DB_FILE)).unwrap();
        db.migrate().unwrap();
        db.create_first_superadmin("Admin", "Matkhau1@", "Admin")
            .unwrap();
        for _ in 0..access::MAX_FAILED_ATTEMPTS {
            assert!(
                db.authenticate(&SignInRequest {
                    username: "Admin".into(),
                    password: "wrong-password".into(),
                    remember: false,
                })
                .is_err()
            );
        }
        let error = db
            .authenticate(&SignInRequest {
                username: "Admin".into(),
                password: "Matkhau1@".into(),
                remember: false,
            })
            .unwrap_err()
            .to_string();
        assert!(error.contains("Too many failed sign-ins"));
    }

    #[test]
    fn audit_rows_cannot_be_updated_or_deleted() {
        let directory = tempdir().unwrap();
        let mut db = AdminDb::open(&directory.path().join(ADMIN_DB_FILE)).unwrap();
        db.migrate().unwrap();
        db.create_first_superadmin("Admin", "Matkhau1@", "Admin")
            .unwrap();
        assert!(
            db.connection()
                .execute("UPDATE admin_audit_log SET action = 'tampered'", [])
                .is_err()
        );
        assert!(
            db.connection()
                .execute("DELETE FROM admin_audit_log", [])
                .is_err()
        );
        let count: u32 = db
            .connection()
            .query_row("SELECT count(*) FROM admin_audit_log", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 1);
    }

    #[test]
    fn config_is_versioned_and_permission_checked() {
        let directory = tempdir().unwrap();
        let mut db = AdminDb::open(&directory.path().join(ADMIN_DB_FILE)).unwrap();
        db.migrate().unwrap();
        db.create_first_superadmin("Admin", "Matkhau1@", "Admin")
            .unwrap();
        let actor = sign_in(&mut db, "Admin");
        let mut config = ManagerConfig::default();
        config.server.executable = directory.path().join("WMS.Server.exe");
        config.server.log_path = directory.path().join("logs").join("server.log");
        config.server.health_timeout_ms = 2_500;
        db.save_config(&actor, &config).unwrap();
        assert_eq!(db.load_config().unwrap().server.health_timeout_ms, 2_500);
        // A hand-built session (id 0 exists in no session row) is refused —
        // the verification reads the database, not the struct's claims.
        let guest = Session {
            id: 0,
            user_id: 0,
            username: "guest".into(),
            is_superadmin: false,
            expires_at: Utc::now() + chrono::Duration::hours(1),
        };
        assert!(db.save_config(&guest, &config).is_err());
        config.version = 999;
        assert!(db.save_config(&actor, &config).is_err());
    }

    #[test]
    fn last_superadmin_guard_runs_inside_the_database() {
        let directory = tempdir().unwrap();
        let mut db = AdminDb::open(&directory.path().join(ADMIN_DB_FILE)).unwrap();
        db.migrate().unwrap();
        db.create_first_superadmin("Admin", "Matkhau1@", "Admin")
            .unwrap();
        let session = sign_in(&mut db, "Admin");
        let target = db
            .list_admins(&session)
            .unwrap()
            .into_iter()
            .find(|user| user.username == "Admin")
            .unwrap();
        assert!(db.update_admin(&session, target.id, false, false).is_err());
        assert!(db.update_admin(&session, target.id, true, false).is_err());
        db.create_admin(&session, "Helper", "Matkhau1@", "Helper", true)
            .unwrap();
        let session = sign_in(&mut db, "Helper");
        let admin = db.find_user(target.id).unwrap().unwrap();
        assert_eq!(
            db.connection()
                .query_row(
                    "SELECT count(*) FROM admin_user WHERE is_active = 1 AND is_superadmin = 1",
                    [],
                    |row| row.get::<_, u32>(0),
                )
                .unwrap(),
            2
        );
        let result = db.update_admin(&session, admin.id, false, false);
        assert!(result.is_ok(), "{result:?}");
    }

    #[test]
    fn stale_forged_and_demoted_sessions_are_refused() {
        let directory = tempdir().unwrap();
        let mut db = AdminDb::open(&directory.path().join(ADMIN_DB_FILE)).unwrap();
        db.migrate().unwrap();
        let id = db
            .create_first_superadmin("Admin", "Matkhau1@", "Admin")
            .unwrap();
        let session = sign_in(&mut db, "Admin");

        // Revoked: update_admin ends the TARGET's sessions, so acting with the
        // target's old struct fails everywhere a Session is trusted.
        db.create_admin(&session, "Helper", "Matkhau1@", "Helper", false)
            .unwrap();
        let helper_session = sign_in(&mut db, "Helper");
        assert!(
            db.write_audit(&helper_session, "helper.action", None, None)
                .is_ok()
        );
        let helper_id = db
            .list_admins(&session)
            .unwrap()
            .into_iter()
            .find(|user| user.username == "Helper")
            .unwrap()
            .id;
        db.update_admin(&session, helper_id, false, false).unwrap();
        let error = db
            .write_audit(&helper_session, "smuggled", None, None)
            .expect_err("a revoked session must not write audit lines");
        assert!(error.to_string().contains("expired or was revoked"));
        assert!(db.permissions(&helper_session).is_err());
        assert!(db.audit(&helper_session, 10).is_err());
        assert!(db.list_admins(&helper_session).is_err());
        // Logout stays permissive for the cleanup path.
        assert!(db.logout(&helper_session).is_ok());

        // Forged: an id that exists in no session row.
        let forged = Session {
            id: 654_321,
            user_id: id,
            username: "Admin".into(),
            is_superadmin: true,
            expires_at: Utc::now() + chrono::Duration::hours(1),
        };
        assert!(db.permissions(&forged).is_err());
        assert!(db.write_audit(&forged, "forged", None, None).is_err());

        // Demoted: a SuperAdmin whose flag was removed in the database keeps
        // NO catalogue through the stale struct (the flag is checked against
        // the row, not trusted).
        let demoted = db
            .create_admin(&session, "Demoted", "Matkhau1@", "Demoted", true)
            .unwrap();
        let demoted_session = sign_in(&mut db, "Demoted");
        assert!(
            db.permissions(&demoted_session)
                .unwrap()
                .contains(access::ADMINS_MANAGE)
        );
        db.update_admin(&session, demoted, true, false).unwrap();
        assert!(db.permissions(&demoted_session).is_err());

        // Duplicate username (COLLATE NOCASE UNIQUE) is a clear message.
        let duplicate = db
            .create_admin(&session, "ADMIN", "Matkhau1@", "Dup", false)
            .expect_err("case-insensitive duplicate must be refused");
        assert!(duplicate.to_string().contains("already exists"));
    }
}

/// The workspace half of this backend — projects, memberships, project roles
/// (app_role), app accounts (app_user), their sessions and the app audit
/// paging — lives in its own file next to this one and reaches the private
/// helpers above through `use super::*`. `pub(crate)` because the `AdminDb`
/// dispatch in core.rs reaches these functions from the parent module.
#[allow(dead_code)]
#[path = "sqlite_workspace.rs"]
pub(crate) mod workspace;
