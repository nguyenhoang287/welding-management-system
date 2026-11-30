//! The workspace half of the SQLite rollback store: projects, memberships,
//! project roles (`app_role`), app accounts (`app_user`), their sessions
//! (`auth_session`) and the app audit paging — the same surfaces the panel's
//! Members/Roles/Accounts/Sessions pages serve from PostgreSQL, implemented
//! against the `0002_workspace_mirror` tables.
//!
//! <para>Rules mirror the panel's services one for one: every method is gated
//! by a manager permission (`members.manage`, `roles.manage`, `users.manage`,
//! `sessions.view`, `audit.view`), every write verifies the session row INSIDE
//! its transaction before touching data, and every write leaves BOTH audit
//! trails in the same transaction — `admin_audit_log` (actor = the panel
//! admin) and `audit_log` with `actor_id` NULL, because that column references
//! `app_user` and the actor is an `admin_user`. Password hashes and tokens
//! never reach a DTO or an audit detail.</para>
//!
//! <para>Org fence: this store serves ONE org — the first one, created on
//! demand as `LOCAL` when a write needs it. Reads are scoped to it; a user or
//! project outside it reads as "not found" so a foreign id leaks nothing.</para>

use super::super::workspace::*;
use super::*;
use wms_core::security::{AppRole, can_weaken, role_slug, validate_password};

/// The Sessions screen shows at most this many live rows — the same LIMIT the
/// panel's `LiveOperatorSessions` applies.
const SESSIONS_LIMIT: i64 = 500;

/// Audit page size is operator-driven; clamped so one fat request cannot pin
/// the single-writer store. The panel's page uses 50; this is the hard ceiling.
const AUDIT_MAX_PAGE_SIZE: u32 = 200;

// ------------------------------------------------------------------ helpers

/// Same check as the parent's `verify_session`, run against the OPEN
/// transaction of a write: the session must still be a live row (not revoked,
/// not expired, account active, SuperAdmin flag unchanged) at the moment the
/// data is touched. SQLite's single-writer mutex makes transaction + this
/// read the race guard; the parent function cannot be reused here because it
/// would re-lock the mutex this thread already holds.
fn verify_session_tx(transaction: &Transaction<'_>, session: &Session) -> Result<()> {
    let live: Option<i64> = transaction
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

/// The org every workspace row of this store belongs to, when one exists.
fn first_org_id(connection: &Connection) -> Result<Option<i64>> {
    connection
        .query_row("SELECT id FROM org ORDER BY id LIMIT 1", [], |row| {
            row.get(0)
        })
        .optional()
        .map_err(Error::from)
}

/// The local org, created on demand as `LOCAL` when a write needs one and the
/// store has none yet (the first app account bootstraps it, and so does the
/// first audited write). `created_by` stays NULL: it references `app_user`,
/// which cannot exist before an org does.
fn ensure_local_org_tx(transaction: &Transaction<'_>) -> Result<i64> {
    if let Some(id) = first_org_id(transaction)? {
        return Ok(id);
    }
    let now = Utc::now().to_rfc3339();
    transaction.execute(
        "INSERT INTO org(code, name, created_at, updated_at) VALUES ('LOCAL', 'Local', ?1, ?1)",
        params![now],
    )?;
    Ok(transaction.last_insert_rowid())
}

/// Org fence for projects: same org and not deleted — anything else reads as
/// "not found", the same answer the API gives for a cross-org or soft-deleted
/// id. Returns the code for audit targets.
fn local_project_tx(
    transaction: &Transaction<'_>,
    org_id: i64,
    project_id: i64,
) -> Result<(i64, String)> {
    transaction
        .query_row(
            "SELECT id, code FROM project WHERE id = ?1 AND org_id = ?2 AND deleted_at IS NULL",
            params![project_id, org_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?
        .ok_or_else(|| Error::Message("Project not found.".into()))
}

/// Org fence for accounts: the user must live in the local org.
fn local_user_tx(transaction: &Transaction<'_>, org_id: i64, user_id: i64) -> Result<String> {
    transaction
        .query_row(
            "SELECT username FROM app_user WHERE id = ?1 AND org_id = ?2",
            params![user_id, org_id],
            |row| row.get(0),
        )
        .optional()?
        .ok_or_else(|| Error::Message("Account not found.".into()))
}

/// One app-side audit line. `actor_id` stays NULL because `audit_log.actor_id`
/// references `app_user` and the actor is an `admin_user` — writing the admin
/// id would fail the foreign key or pin the change on an unrelated app user
/// whose id happens to match; the attribution lives in the admin trail written
/// next to it. No password or token ever lands here.
fn write_app_audit_tx(
    transaction: &Transaction<'_>,
    org_id: i64,
    entity: &str,
    entity_id: &str,
    action: &str,
) -> Result<()> {
    transaction.execute(
        "INSERT INTO audit_log(org_id, entity, entity_id, action, diff_json, actor_id, created_at)
         VALUES (?1, ?2, ?3, ?4, '{}', NULL, ?5)",
        params![org_id, entity, entity_id, action, Utc::now().to_rfc3339()],
    )?;
    Ok(())
}

fn required_time_column(
    row: &rusqlite::Row<'_>,
    column: usize,
) -> rusqlite::Result<chrono::DateTime<chrono::Utc>> {
    parse_time(&row.get::<_, String>(column)?).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(
            column,
            rusqlite::types::Type::Text,
            Box::new(error),
        )
    })
}

fn optional_time_column(
    row: &rusqlite::Row<'_>,
    column: usize,
) -> rusqlite::Result<Option<chrono::DateTime<chrono::Utc>>> {
    row.get::<_, Option<String>>(column)?
        .as_deref()
        .map(parse_time)
        .transpose()
        .map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(
                column,
                rusqlite::types::Type::Text,
                Box::new(error),
            )
        })
}

/// The CHECK constraint keeps `app_user.role` binary; an unexpected value
/// degrades to Operator exactly like the panel's `ParseRole`.
fn map_app_role(value: &str) -> AppRole {
    value.parse().unwrap_or(AppRole::Operator)
}

fn role_permissions(connection: &Connection, role_id: i64) -> Result<Vec<String>> {
    let mut statement = connection.prepare(
        "SELECT permission_key FROM app_role_permission WHERE role_id = ?1 ORDER BY permission_key",
    )?;
    let rows = statement.query_map([role_id], |row| row.get(0))?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

// ----------------------------------------------------------------- projects

pub(crate) fn list_projects(
    connection: &Mutex<Connection>,
    actor: &Session,
) -> Result<Vec<ProjectLite>> {
    ensure_permission(connection, actor, access::MEMBERS_MANAGE)?;
    let connection = lock(connection);
    let Some(org_id) = first_org_id(&connection)? else {
        return Ok(Vec::new());
    };
    let mut statement = connection.prepare(
        "SELECT p.id, p.code, p.name,
                (SELECT count(*) FROM project_member pm WHERE pm.project_id = p.id) AS members
         FROM project p
         WHERE p.org_id = ?1 AND p.deleted_at IS NULL
         ORDER BY p.code COLLATE NOCASE",
    )?;
    let rows = statement.query_map([org_id], |row| {
        Ok(ProjectLite {
            id: row.get(0)?,
            code: row.get(1)?,
            name: row.get(2)?,
            member_count: row.get(3)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

// --------------------------------------------------------------- memberships

pub(crate) fn members_of(
    connection: &Mutex<Connection>,
    actor: &Session,
    project_id: i64,
) -> Result<Vec<Membership>> {
    ensure_permission(connection, actor, access::MEMBERS_MANAGE)?;
    let connection = lock(connection);
    let Some(org_id) = first_org_id(&connection)? else {
        return Err(Error::Message("Project not found.".into()));
    };
    let exists: Option<i64> = connection
        .query_row(
            "SELECT id FROM project WHERE id = ?1 AND org_id = ?2 AND deleted_at IS NULL",
            params![project_id, org_id],
            |row| row.get(0),
        )
        .optional()?;
    if exists.is_none() {
        return Err(Error::Message("Project not found.".into()));
    }
    let mut statement = connection.prepare(
        "SELECT pm.user_id, u.username, u.display_name, r.id, r.name, pm.created_at
         FROM project_member pm
         JOIN app_user u ON u.id = pm.user_id
         JOIN app_role r ON r.id = pm.role_id
         WHERE pm.project_id = ?1
         ORDER BY u.username COLLATE NOCASE",
    )?;
    let rows = statement.query_map([project_id], |row| {
        Ok(Membership {
            user_id: row.get(0)?,
            username: row.get(1)?,
            display_name: row.get(2)?,
            role_id: row.get(3)?,
            role_name: row.get(4)?,
            created_at: required_time_column(row, 5)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

pub(crate) fn projects_of_user(
    connection: &Mutex<Connection>,
    actor: &Session,
    user_id: i64,
) -> Result<Vec<UserProject>> {
    ensure_permission(connection, actor, access::MEMBERS_MANAGE)?;
    let connection = lock(connection);
    let Some(org_id) = first_org_id(&connection)? else {
        return Err(Error::Message("Account not found.".into()));
    };
    let exists: Option<i64> = connection
        .query_row(
            "SELECT id FROM app_user WHERE id = ?1 AND org_id = ?2",
            params![user_id, org_id],
            |row| row.get(0),
        )
        .optional()?;
    if exists.is_none() {
        return Err(Error::Message("Account not found.".into()));
    }
    let mut statement = connection.prepare(
        "SELECT p.id, p.code, p.name, r.id, r.name
         FROM project_member pm
         JOIN project p ON p.id = pm.project_id
         JOIN app_role r ON r.id = pm.role_id
         WHERE pm.user_id = ?1 AND p.deleted_at IS NULL
         ORDER BY p.code COLLATE NOCASE",
    )?;
    let rows = statement.query_map([user_id], |row| {
        Ok(UserProject {
            project_id: row.get(0)?,
            code: row.get(1)?,
            name: row.get(2)?,
            role_id: row.get(3)?,
            role_name: row.get(4)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

/// The account picker's data: id, username, display name, active flag — and
/// nothing else. Lockout counters and project lists belong to the accounts
/// screen (`users.manage`), not to a members picker.
pub(crate) fn assignable_users(
    connection: &Mutex<Connection>,
    actor: &Session,
) -> Result<Vec<AppUserLite>> {
    ensure_permission(connection, actor, access::MEMBERS_MANAGE)?;
    let connection = lock(connection);
    let Some(org_id) = first_org_id(&connection)? else {
        return Ok(Vec::new());
    };
    let mut statement = connection.prepare(
        "SELECT id, username, display_name, is_active FROM app_user
         WHERE org_id = ?1
         ORDER BY username COLLATE NOCASE",
    )?;
    let rows = statement.query_map([org_id], |row| {
        Ok(AppUserLite {
            id: row.get(0)?,
            username: row.get(1)?,
            display_name: row.get(2)?,
            is_active: row.get(3)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

/// The role picker's data: active roles only. Managing the catalogue itself is
/// `roles.manage`'s business, not this screen's.
pub(crate) fn assignable_roles(
    connection: &Mutex<Connection>,
    actor: &Session,
) -> Result<Vec<AppRoleLite>> {
    ensure_permission(connection, actor, access::MEMBERS_MANAGE)?;
    let connection = lock(connection);
    let mut statement = connection.prepare(
        "SELECT id, name, is_active FROM app_role
         WHERE is_active = 1
         ORDER BY name COLLATE NOCASE",
    )?;
    let rows = statement.query_map([], |row| {
        Ok(AppRoleLite {
            id: row.get(0)?,
            name: row.get(1)?,
            is_active: row.get(2)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

/// Assign or MOVE a membership. Moving is a REPLACE, not a second row: one
/// person holds exactly one role at one project. The user, the project and the
/// role are fenced BEFORE the write — same org, project alive, role active —
/// because a grant that looks successful in the UI while the server refuses
/// every request is worse than a refusal.
pub(crate) fn upsert_membership(
    connection: &Mutex<Connection>,
    actor: &Session,
    user_id: i64,
    project_id: i64,
    role_id: i64,
) -> Result<()> {
    ensure_permission(connection, actor, access::MEMBERS_MANAGE)?;
    let mut connection = lock(connection);
    let transaction = connection.transaction()?;
    verify_session_tx(&transaction, actor)?;
    let org_id = ensure_local_org_tx(&transaction)?;
    let (_, project_code) = local_project_tx(&transaction, org_id, project_id)?;
    local_user_tx(&transaction, org_id, user_id)?;
    let (role_name, role_active): (String, bool) = transaction
        .query_row(
            "SELECT name, is_active FROM app_role WHERE id = ?1",
            [role_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?
        .ok_or_else(|| Error::Message("Role not found.".into()))?;
    if !role_active {
        return Err(Error::Message(format!(
            "The role '{role_name}' is inactive — activate it on the Roles page before assigning it."
        )));
    }
    let now = Utc::now().to_rfc3339();
    transaction.execute(
        "INSERT INTO project_member(org_id, user_id, project_id, role_id, created_at, created_by, updated_at, updated_by)
         VALUES (?1, ?2, ?3, ?4, ?5, NULL, ?5, NULL)
         ON CONFLICT(user_id, project_id) DO UPDATE SET
             role_id = excluded.role_id,
             updated_at = excluded.updated_at,
             updated_by = excluded.updated_by,
             version = project_member.version + 1",
        params![org_id, user_id, project_id, role_id, now],
    )?;
    write_audit_tx(
        &transaction,
        Some(actor.user_id),
        &actor.username,
        "member.assign",
        Some(&format!("{project_code}:{user_id}")),
        Some(&format!("role={role_name}")),
    )?;
    write_app_audit_tx(
        &transaction,
        org_id,
        "project_member",
        &format!("{project_id}:{user_id}"),
        "assign (panel)",
    )?;
    transaction.commit()?;
    Ok(())
}

pub(crate) fn remove_membership(
    connection: &Mutex<Connection>,
    actor: &Session,
    user_id: i64,
    project_id: i64,
) -> Result<()> {
    ensure_permission(connection, actor, access::MEMBERS_MANAGE)?;
    let mut connection = lock(connection);
    let transaction = connection.transaction()?;
    verify_session_tx(&transaction, actor)?;
    let org_id = ensure_local_org_tx(&transaction)?;
    let (_, project_code) = local_project_tx(&transaction, org_id, project_id)?;
    transaction.execute(
        "DELETE FROM project_member WHERE user_id = ?1 AND project_id = ?2",
        params![user_id, project_id],
    )?;
    write_audit_tx(
        &transaction,
        Some(actor.user_id),
        &actor.username,
        "member.remove",
        Some(&format!("{project_code}:{user_id}")),
        None,
    )?;
    write_app_audit_tx(
        &transaction,
        org_id,
        "project_member",
        &format!("{project_id}:{user_id}"),
        "remove (panel)",
    )?;
    transaction.commit()?;
    Ok(())
}

// ---------------------------------------------------------------- app roles

pub(crate) fn list_app_roles(
    connection: &Mutex<Connection>,
    actor: &Session,
    include_inactive: bool,
) -> Result<Vec<AppRoleRecord>> {
    ensure_permission(connection, actor, access::ROLES_MANAGE)?;
    let connection = lock(connection);
    let sql = if include_inactive {
        "SELECT id, key, name, description, is_system, is_active FROM app_role
         ORDER BY name COLLATE NOCASE"
    } else {
        "SELECT id, key, name, description, is_system, is_active FROM app_role
         WHERE is_active = 1
         ORDER BY name COLLATE NOCASE"
    };
    let mut statement = connection.prepare(sql)?;
    let mut roles = statement
        .query_map([], |row| {
            Ok(AppRoleRecord {
                id: row.get(0)?,
                key: row.get(1)?,
                name: row.get(2)?,
                description: row.get(3)?,
                is_system: row.get(4)?,
                is_active: row.get(5)?,
                permissions: Vec::new(),
                member_count: 0,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(statement);
    for role in &mut roles {
        role.permissions = role_permissions(&connection, role.id)?;
        role.member_count = connection.query_row(
            "SELECT count(*) FROM project_member WHERE role_id = ?1",
            [role.id],
            |row| row.get(0),
        )?;
    }
    Ok(roles)
}

/// Create a role. The KEY is derived from the name (`role_slug`) and made
/// unique with a suffix — code looks roles up by key, so it must exist and be
/// stable once written; the name is what people read. Unknown permission keys
/// are discarded by `known_permissions`, not stored to become phantom grants.
pub(crate) fn create_app_role(
    connection: &Mutex<Connection>,
    actor: &Session,
    name: &str,
    description: &str,
    permissions: &[String],
) -> Result<i64> {
    ensure_permission(connection, actor, access::ROLES_MANAGE)?;
    let name = sanitized_role_name(name)?;
    let description = description.trim();
    let permissions = known_permissions(permissions.iter().cloned());
    let mut connection = lock(connection);
    let transaction = connection.transaction()?;
    verify_session_tx(&transaction, actor)?;
    let org_id = ensure_local_org_tx(&transaction)?;
    let taken: Option<i64> = transaction
        .query_row("SELECT id FROM app_role WHERE name = ?1", [&name], |row| {
            row.get(0)
        })
        .optional()?;
    if taken.is_some() {
        return Err(Error::Message(format!(
            "A role named '{name}' already exists (names ignore letter case)."
        )));
    }
    let base_key = role_slug(&name);
    let mut key = base_key.clone();
    let mut suffix = 2;
    while transaction
        .query_row("SELECT 1 FROM app_role WHERE key = ?1", [&key], |row| {
            row.get::<_, i64>(0)
        })
        .optional()?
        .is_some()
    {
        key = format!("{base_key}-{suffix}");
        suffix += 1;
    }
    let now = Utc::now().to_rfc3339();
    transaction.execute(
        "INSERT INTO app_role(key, name, description, is_system, is_active, created_at, updated_at, updated_by)
         VALUES (?1, ?2, ?3, 0, 1, ?4, ?4, NULL)",
        params![key, name, description, now],
    )?;
    let id = transaction.last_insert_rowid();
    for permission in &permissions {
        transaction.execute(
            "INSERT INTO app_role_permission(role_id, permission_key) VALUES (?1, ?2)",
            params![id, permission],
        )?;
    }
    write_audit_tx(
        &transaction,
        Some(actor.user_id),
        &actor.username,
        "app-role.create",
        Some(&name),
        Some(&serde_json::to_string(&serde_json::json!({
            "permissions": permissions
        }))?),
    )?;
    write_app_audit_tx(
        &transaction,
        org_id,
        "app_role",
        &id.to_string(),
        "create (panel)",
    )?;
    transaction.commit()?;
    Ok(id)
}

/// Update name/description/active flag and REPLACE the permission packet in
/// the SAME transaction — a role half-updated (new name, old grants) must not
/// be observable. System roles are editable (only their deletion is refused).
pub(crate) fn update_app_role(
    connection: &Mutex<Connection>,
    actor: &Session,
    id: i64,
    name: &str,
    description: &str,
    is_active: bool,
    permissions: &[String],
) -> Result<()> {
    ensure_permission(connection, actor, access::ROLES_MANAGE)?;
    let name = sanitized_role_name(name)?;
    let description = description.trim();
    let permissions = known_permissions(permissions.iter().cloned());
    let mut connection = lock(connection);
    let transaction = connection.transaction()?;
    verify_session_tx(&transaction, actor)?;
    let org_id = ensure_local_org_tx(&transaction)?;
    let old_name: String = transaction
        .query_row("SELECT name FROM app_role WHERE id = ?1", [id], |row| {
            row.get(0)
        })
        .optional()?
        .ok_or_else(|| Error::Message("Role not found.".into()))?;
    let duplicate: Option<i64> = transaction
        .query_row(
            "SELECT id FROM app_role WHERE name = ?1 AND id <> ?2",
            params![name, id],
            |row| row.get(0),
        )
        .optional()?;
    if duplicate.is_some() {
        return Err(Error::Message(format!(
            "A different role named '{name}' already exists (names ignore letter case)."
        )));
    }
    let previous = role_permissions(&transaction, id)?;
    let now = Utc::now().to_rfc3339();
    transaction.execute(
        "UPDATE app_role SET name = ?1, description = ?2, is_active = ?3, updated_at = ?4, updated_by = NULL
         WHERE id = ?5",
        params![name, description, is_active, now, id],
    )?;
    transaction.execute("DELETE FROM app_role_permission WHERE role_id = ?1", [id])?;
    for permission in &permissions {
        transaction.execute(
            "INSERT INTO app_role_permission(role_id, permission_key) VALUES (?1, ?2)",
            params![id, permission],
        )?;
    }
    write_audit_tx(
        &transaction,
        Some(actor.user_id),
        &actor.username,
        "app-role.update",
        Some(&old_name),
        Some(&serde_json::to_string(&serde_json::json!({
            "name": name, "isActive": is_active, "permissions": permissions
        }))?),
    )?;
    // A role that just lost or gained keys changes real access on the NEXT
    // request; the delta deserves its own line for whoever investigates later.
    let removed: Vec<String> = previous
        .iter()
        .filter(|key| !permissions.contains(key))
        .cloned()
        .collect();
    let added: Vec<String> = permissions
        .iter()
        .filter(|key| !previous.contains(key))
        .cloned()
        .collect();
    if !removed.is_empty() || !added.is_empty() {
        write_audit_tx(
            &transaction,
            Some(actor.user_id),
            &actor.username,
            "app-role.permissions",
            Some(&old_name),
            Some(&serde_json::to_string(&serde_json::json!({
                "added": added, "removed": removed
            }))?),
        )?;
    }
    write_app_audit_tx(
        &transaction,
        org_id,
        "app_role",
        &id.to_string(),
        "update (panel)",
    )?;
    transaction.commit()?;
    Ok(())
}

/// Delete a role: never a system role, never one still held. Both guards are
/// re-read INSIDE the transaction so a membership added between the list
/// screen and this call cannot slip past them.
pub(crate) fn delete_app_role(
    connection: &Mutex<Connection>,
    actor: &Session,
    id: i64,
) -> Result<()> {
    ensure_permission(connection, actor, access::ROLES_MANAGE)?;
    let mut connection = lock(connection);
    let transaction = connection.transaction()?;
    verify_session_tx(&transaction, actor)?;
    let org_id = ensure_local_org_tx(&transaction)?;
    let (name, is_system): (String, bool) = transaction
        .query_row(
            "SELECT name, is_system FROM app_role WHERE id = ?1",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?
        .ok_or_else(|| Error::Message("Role not found.".into()))?;
    if is_system {
        return Err(Error::Message(
            "System roles cannot be deleted. Deactivate the role instead.".into(),
        ));
    }
    let holders: i64 = transaction.query_row(
        "SELECT count(*) FROM project_member WHERE role_id = ?1",
        [id],
        |row| row.get(0),
    )?;
    if holders > 0 {
        return Err(Error::Message(format!(
            "The role is held by {holders} member(s) — remove every holder before deleting it."
        )));
    }
    transaction.execute("DELETE FROM app_role WHERE id = ?1", [id])?;
    write_audit_tx(
        &transaction,
        Some(actor.user_id),
        &actor.username,
        "app-role.delete",
        Some(&name),
        None,
    )?;
    write_app_audit_tx(
        &transaction,
        org_id,
        "app_role",
        &id.to_string(),
        "delete (panel)",
    )?;
    transaction.commit()?;
    Ok(())
}

// ---------------------------------------------------------------- app users

pub(crate) fn list_app_users(
    connection: &Mutex<Connection>,
    actor: &Session,
) -> Result<Vec<AppUser>> {
    ensure_permission(connection, actor, access::USERS_MANAGE)?;
    let connection = lock(connection);
    let Some(org_id) = first_org_id(&connection)? else {
        return Ok(Vec::new());
    };
    let mut statement = connection.prepare(
        "SELECT id, username, display_name, role, is_active, failed_attempts,
                locked_until, last_login_at, version
         FROM app_user
         WHERE org_id = ?1
         ORDER BY username COLLATE NOCASE",
    )?;
    let mut users = statement
        .query_map([org_id], |row| {
            Ok(AppUser {
                id: row.get(0)?,
                username: row.get(1)?,
                display_name: row.get(2)?,
                role: map_app_role(&row.get::<_, String>(3)?),
                is_active: row.get(4)?,
                failed_attempts: row.get(5)?,
                locked_until: optional_time_column(row, 6)?,
                last_login_at: optional_time_column(row, 7)?,
                version: row.get(8)?,
                project_codes: Vec::new(),
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(statement);
    for user in &mut users {
        let mut statement = connection.prepare(
            "SELECT p.code FROM project_member pm
             JOIN project p ON p.id = pm.project_id
             WHERE pm.user_id = ?1 AND p.deleted_at IS NULL
             ORDER BY p.code COLLATE NOCASE",
        )?;
        user.project_codes = statement
            .query_map([user.id], |row| row.get(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
    }
    Ok(users)
}

/// Create an app account — the same columns the server's own AccountService
/// writes, plus both audit trails. The local org is bootstrapped here when the
/// store has none. The production hash runs BEFORE the lock: 600k PBKDF2 must
/// not hold the single-writer mutex hostage.
pub(crate) fn create_app_user(
    connection: &Mutex<Connection>,
    actor: &Session,
    username: &str,
    display_name: &str,
    role: AppRole,
    password: &str,
) -> Result<i64> {
    ensure_permission(connection, actor, access::USERS_MANAGE)?;
    let username = username.trim();
    validate_credentials(username, password)?;
    let display_name = sanitized_display_name(display_name)?;
    let password_hash = hash_password(password)?;
    let mut connection = lock(connection);
    let transaction = connection.transaction()?;
    verify_session_tx(&transaction, actor)?;
    let org_id = ensure_local_org_tx(&transaction)?;
    let now = Utc::now().to_rfc3339();
    let id = transaction
        .query_row(
            "INSERT INTO app_user(org_id, username, display_name, role, password_hash, is_active, created_at, updated_at, created_by, updated_by)
             VALUES (?1, ?2, ?3, ?4, ?5, 1, ?6, ?6, NULL, NULL) RETURNING id",
            params![org_id, username, display_name, role.as_str(), password_hash, now],
            |row| row.get::<_, i64>(0),
        )
        .map_err(|error| duplicate_username_error(error, username))?;
    write_audit_tx(
        &transaction,
        Some(actor.user_id),
        &actor.username,
        "operator.create",
        Some(username),
        Some(&format!("role={role}")),
    )?;
    write_app_audit_tx(
        &transaction,
        org_id,
        "app_user",
        &id.to_string(),
        "create (panel)",
    )?;
    transaction.commit()?;
    Ok(id)
}

/// Change an app account's profile/role/active flag, refusing to remove the
/// LAST active Admin. The decision is `can_weaken`'s — the same rule the API
/// and the panel use — and the count is read INSIDE the transaction; SQLite's
/// single writer plus that read is the race guard, the same shape as the
/// panel's `TryUpdateOperatorUser`. A deactivated account, or one whose global
/// role just changed, loses every session it already handed out.
pub(crate) fn update_app_user(
    connection: &Mutex<Connection>,
    actor: &Session,
    id: i64,
    display_name: &str,
    role: AppRole,
    is_active: bool,
) -> Result<AppUserUpdateOutcome> {
    ensure_permission(connection, actor, access::USERS_MANAGE)?;
    let display_name = sanitized_display_name(display_name)?;
    let mut connection = lock(connection);
    let transaction = connection.transaction()?;
    verify_session_tx(&transaction, actor)?;
    let org_id = ensure_local_org_tx(&transaction)?;
    let target = transaction
        .query_row(
            "SELECT username, role, is_active FROM app_user WHERE id = ?1 AND org_id = ?2",
            params![id, org_id],
            |row| {
                let username: String = row.get(0)?;
                let current_role = map_app_role(&row.get::<_, String>(1)?);
                let current_active: bool = row.get(2)?;
                Ok((username, current_role, current_active))
            },
        )
        .optional()?;
    let Some((username, current_role, current_active)) = target else {
        return Ok(AppUserUpdateOutcome::NotFound);
    };
    // Only an ACTIVE Admin whose change weakens it needs the count; this
    // mirrors the panel so the guard fires on exactly the same operations.
    let weakens =
        current_role == AppRole::Admin && current_active && (role != AppRole::Admin || !is_active);
    if weakens {
        let active_admins: u32 = transaction.query_row(
            "SELECT count(*) FROM app_user WHERE role = 'Admin' AND is_active = 1",
            [],
            |row| row.get(0),
        )?;
        if !can_weaken(current_role, current_active, role, is_active, active_admins) {
            return Ok(AppUserUpdateOutcome::WouldLockOutAdmins);
        }
    }
    let now = Utc::now().to_rfc3339();
    let changed = transaction.execute(
        "UPDATE app_user SET display_name = ?1, role = ?2, is_active = ?3, updated_at = ?4, updated_by = NULL
         WHERE id = ?5",
        params![display_name, role.as_str(), is_active, now, id],
    )?;
    if changed != 1 {
        return Ok(AppUserUpdateOutcome::NotFound);
    }
    if !is_active || current_role != role {
        transaction.execute(
            "UPDATE auth_session SET revoked_at = ?1, revoked_reason = 'Revoked'
             WHERE user_id = ?2 AND revoked_at IS NULL",
            params![now, id],
        )?;
    }
    write_audit_tx(
        &transaction,
        Some(actor.user_id),
        &actor.username,
        "operator.update",
        Some(&username),
        Some(&format!(
            "display={display_name},role={role},active={is_active}"
        )),
    )?;
    write_app_audit_tx(
        &transaction,
        org_id,
        "app_user",
        &id.to_string(),
        "update (panel)",
    )?;
    transaction.commit()?;
    Ok(AppUserUpdateOutcome::Updated)
}

/// Reset an account's password: production hash, lockout cleared, every app
/// session revoked — a password changed while a stolen token still works is a
/// rename, not a change. The hash runs before the lock, as everywhere.
pub(crate) fn set_app_user_password(
    connection: &Mutex<Connection>,
    actor: &Session,
    id: i64,
    password: &str,
) -> Result<()> {
    ensure_permission(connection, actor, access::USERS_MANAGE)?;
    validate_password(password)?;
    let password_hash = hash_password(password)?;
    let mut connection = lock(connection);
    let transaction = connection.transaction()?;
    verify_session_tx(&transaction, actor)?;
    let org_id = ensure_local_org_tx(&transaction)?;
    let username = local_user_tx(&transaction, org_id, id)?;
    let now = Utc::now().to_rfc3339();
    transaction.execute(
        "UPDATE app_user SET password_hash = ?1, failed_attempts = 0, locked_until = NULL, updated_at = ?2, updated_by = NULL
         WHERE id = ?3",
        params![password_hash, now, id],
    )?;
    transaction.execute(
        "UPDATE auth_session SET revoked_at = ?1, revoked_reason = 'Revoked'
         WHERE user_id = ?2 AND revoked_at IS NULL",
        params![now, id],
    )?;
    write_audit_tx(
        &transaction,
        Some(actor.user_id),
        &actor.username,
        "operator.reset-password",
        Some(&username),
        None,
    )?;
    write_app_audit_tx(
        &transaction,
        org_id,
        "app_user",
        &id.to_string(),
        "password-reset (panel)",
    )?;
    transaction.commit()?;
    Ok(())
}

/// Clear the failed-attempt counter and the lockout stamp, and NOTHING else —
/// unlocking an account must not quietly become resetting its password or
/// revoking the sessions a legitimate holder still has.
pub(crate) fn unlock_app_user(
    connection: &Mutex<Connection>,
    actor: &Session,
    id: i64,
) -> Result<()> {
    ensure_permission(connection, actor, access::USERS_MANAGE)?;
    let mut connection = lock(connection);
    let transaction = connection.transaction()?;
    verify_session_tx(&transaction, actor)?;
    let org_id = ensure_local_org_tx(&transaction)?;
    let username = local_user_tx(&transaction, org_id, id)?;
    transaction.execute(
        "UPDATE app_user SET failed_attempts = 0, locked_until = NULL, updated_at = ?1, updated_by = NULL
         WHERE id = ?2",
        params![Utc::now().to_rfc3339(), id],
    )?;
    write_audit_tx(
        &transaction,
        Some(actor.user_id),
        &actor.username,
        "operator.unlock",
        Some(&username),
        None,
    )?;
    write_app_audit_tx(
        &transaction,
        org_id,
        "app_user",
        &id.to_string(),
        "unlocked (panel)",
    )?;
    transaction.commit()?;
    Ok(())
}

// ----------------------------------------------------------------- sessions

/// Live app sessions: not revoked, refresh window still open, at most 500 —
/// the same shape the panel serves. Scoped to the local org through the join.
pub(crate) fn live_app_sessions(
    connection: &Mutex<Connection>,
    actor: &Session,
    user_id: Option<i64>,
) -> Result<Vec<OperatorSession>> {
    ensure_permission(connection, actor, access::USERS_MANAGE)?;
    let connection = lock(connection);
    let Some(org_id) = first_org_id(&connection)? else {
        return Ok(Vec::new());
    };
    let mut statement = connection.prepare(
        "SELECT s.id, s.user_id, u.username, s.device_label, s.issued_at, s.last_used_at,
                s.access_expires_at, s.refresh_expires_at
         FROM auth_session s
         JOIN app_user u ON u.id = s.user_id AND u.org_id = ?1
         WHERE s.revoked_at IS NULL AND s.refresh_expires_at > ?2
           AND (?3 IS NULL OR s.user_id = ?3)
         ORDER BY s.issued_at DESC
         LIMIT ?4",
    )?;
    let rows = statement.query_map(
        params![org_id, Utc::now().to_rfc3339(), user_id, SESSIONS_LIMIT],
        |row| {
            Ok(OperatorSession {
                id: row.get(0)?,
                user_id: row.get(1)?,
                username: row.get(2)?,
                device_label: row.get(3)?,
                issued_at: required_time_column(row, 4)?,
                last_used_at: optional_time_column(row, 5)?,
                access_expires_at: required_time_column(row, 6)?,
                refresh_expires_at: required_time_column(row, 7)?,
            })
        },
    )?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

/// Revoke ONE app session. First revocation wins (`revoked_at IS NULL`), so a
/// second call is a no-op, not an error. The session must belong to a local
/// org account, else it reads as not found.
pub(crate) fn revoke_app_session(
    connection: &Mutex<Connection>,
    actor: &Session,
    session_id: i64,
) -> Result<()> {
    ensure_permission(connection, actor, access::SESSIONS_VIEW)?;
    let mut connection = lock(connection);
    let transaction = connection.transaction()?;
    verify_session_tx(&transaction, actor)?;
    let org_id = ensure_local_org_tx(&transaction)?;
    let username: String = transaction
        .query_row(
            "SELECT u.username FROM auth_session s
             JOIN app_user u ON u.id = s.user_id AND u.org_id = ?2
             WHERE s.id = ?1",
            params![session_id, org_id],
            |row| row.get(0),
        )
        .optional()?
        .ok_or_else(|| Error::Message("Session not found.".into()))?;
    transaction.execute(
        "UPDATE auth_session SET revoked_at = ?1, revoked_reason = 'Revoked'
         WHERE id = ?2 AND revoked_at IS NULL",
        params![Utc::now().to_rfc3339(), session_id],
    )?;
    write_audit_tx(
        &transaction,
        Some(actor.user_id),
        &actor.username,
        "operator.revoke-session",
        Some(&username),
        Some(&format!("sessionId={session_id}")),
    )?;
    write_app_audit_tx(
        &transaction,
        org_id,
        "auth_session",
        &session_id.to_string(),
        "revoke (panel)",
    )?;
    transaction.commit()?;
    Ok(())
}

pub(crate) fn revoke_all_app_sessions(
    connection: &Mutex<Connection>,
    actor: &Session,
    user_id: i64,
) -> Result<()> {
    ensure_permission(connection, actor, access::USERS_MANAGE)?;
    let mut connection = lock(connection);
    let transaction = connection.transaction()?;
    verify_session_tx(&transaction, actor)?;
    let org_id = ensure_local_org_tx(&transaction)?;
    let username = local_user_tx(&transaction, org_id, user_id)?;
    transaction.execute(
        "UPDATE auth_session SET revoked_at = ?1, revoked_reason = 'Revoked'
         WHERE user_id = ?2 AND revoked_at IS NULL",
        params![Utc::now().to_rfc3339(), user_id],
    )?;
    write_audit_tx(
        &transaction,
        Some(actor.user_id),
        &actor.username,
        "operator.revoke-sessions",
        Some(&username),
        None,
    )?;
    write_app_audit_tx(
        &transaction,
        org_id,
        "auth_session",
        &user_id.to_string(),
        "revoke-all (panel)",
    )?;
    transaction.commit()?;
    Ok(())
}

// -------------------------------------------------------------------- audit

/// The app audit trail, read-only: the panel is a viewer here, never a writer.
/// Paging is bounded, the free-text filter is a case-insensitive LIKE over
/// action and entity id, newest first.
pub(crate) fn workspace_audit(
    connection: &Mutex<Connection>,
    actor: &Session,
    entity: Option<&str>,
    query: Option<&str>,
    page: u32,
    page_size: u32,
) -> Result<WorkspaceAuditPage> {
    ensure_permission(connection, actor, access::AUDIT_VIEW)?;
    let page = page.max(1);
    let page_size = page_size.clamp(1, AUDIT_MAX_PAGE_SIZE);
    let connection = lock(connection);
    let Some(org_id) = first_org_id(&connection)? else {
        return Ok(WorkspaceAuditPage {
            items: Vec::new(),
            page,
            page_size,
            total: 0,
        });
    };
    let mut clauses: Vec<String> = vec!["a.org_id = ?1".into()];
    let mut parameters: Vec<rusqlite::types::Value> = vec![org_id.into()];
    let entity = entity.map(str::trim).filter(|value| !value.is_empty());
    if let Some(entity) = entity {
        let index = parameters.len() + 1;
        clauses.push(format!("a.entity = ?{index}"));
        parameters.push(entity.to_string().into());
    }
    let query = query.map(str::trim).filter(|value| !value.is_empty());
    if let Some(query) = query {
        // upper() on both sides: SQLite's LIKE folds ASCII case only, and the
        // mirror must behave the same on every host, not only ASCII ones.
        let index = parameters.len() + 1;
        clauses.push(format!(
            "(upper(a.action) LIKE upper(?{index}) OR upper(a.entity_id) LIKE upper(?{index}))"
        ));
        parameters.push(format!("%{}%", query).into());
    }
    let where_sql = clauses.join(" AND ");
    let total: i64 = connection.query_row(
        &format!("SELECT count(*) FROM audit_log a WHERE {where_sql}"),
        rusqlite::params_from_iter(parameters.clone()),
        |row| row.get(0),
    )?;
    let offset = (page - 1) as i64 * page_size as i64;
    let mut item_parameters = parameters;
    let limit_index = item_parameters.len() + 1;
    let offset_index = limit_index + 1;
    item_parameters.push((page_size as i64).into());
    item_parameters.push(offset.into());
    let mut statement = connection.prepare(&format!(
        "SELECT a.id, a.entity, a.entity_id, a.action, u.username, a.created_at
         FROM audit_log a
         LEFT JOIN app_user u ON u.id = a.actor_id
         WHERE {where_sql}
         ORDER BY a.created_at DESC, a.id DESC
         LIMIT ?{limit_index} OFFSET ?{offset_index}"
    ))?;
    let rows = statement.query_map(rusqlite::params_from_iter(item_parameters), |row| {
        Ok(WorkspaceAudit {
            id: row.get(0)?,
            entity: row.get(1)?,
            entity_id: row.get(2)?,
            action: row.get(3)?,
            actor_name: row.get(4)?,
            created_at: required_time_column(row, 5)?,
        })
    })?;
    let items = rows.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(WorkspaceAuditPage {
        items,
        page,
        page_size,
        total,
    })
}

// -------------------------------------------------------------- my account

/// Change one's own ADMIN password, after proving the current one. Every admin
/// session of the account dies with it — including the one that made the
/// change; the page tells the operator to sign in again. No permission key on
/// this path: the session row itself is the proof, verified first.
pub(crate) fn change_own_password(
    connection: &Mutex<Connection>,
    actor: &Session,
    current: &str,
    next: &str,
) -> Result<()> {
    verify_session(connection, actor)?;
    validate_password(next)?;
    // Production hash BEFORE the lock, same as every password write.
    let password_hash = hash_password(next)?;
    let mut connection = lock(connection);
    let transaction = connection.transaction()?;
    let stored: String = transaction
        .query_row(
            "SELECT password_hash FROM admin_user WHERE id = ?1",
            [actor.user_id],
            |row| row.get(0),
        )
        .optional()?
        .ok_or_else(|| Error::Message("Admin account not found.".into()))?;
    if !verify_password(current, &stored) {
        return Err(Error::Message("The current password is incorrect.".into()));
    }
    let now = Utc::now().to_rfc3339();
    transaction.execute(
        "UPDATE admin_user SET password_hash = ?1, failed_attempts = 0, locked_until = NULL, updated_at = ?2, updated_by = ?3
         WHERE id = ?4",
        params![password_hash, now, actor.user_id, actor.user_id],
    )?;
    transaction.execute(
        "UPDATE admin_session SET revoked_at = ?1, revoked_reason = 'PasswordChanged'
         WHERE user_id = ?2 AND revoked_at IS NULL",
        params![now, actor.user_id],
    )?;
    write_audit_tx(
        &transaction,
        Some(actor.user_id),
        &actor.username,
        "password-changed",
        None,
        None,
    )?;
    transaction.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{ADMIN_DB_FILE, PASSWORD_ITERATIONS};
    use tempfile::tempdir;

    /// A store with the migrations applied and the first SuperAdmin in place —
    /// the standing setup for every workspace test. The raw `Mutex<Connection>`
    /// is what the free functions take, so the tests drive the exact
    /// signatures the service wiring will.
    fn open_store() -> (tempfile::TempDir, Mutex<Connection>) {
        let directory = tempdir().unwrap();
        let connection = Connection::open(directory.path().join(ADMIN_DB_FILE)).unwrap();
        connection
            .execute_batch("PRAGMA foreign_keys=ON; PRAGMA busy_timeout=5000;")
            .unwrap();
        let connection = Mutex::new(connection);
        migrate(&connection).unwrap();
        create_first_superadmin(&connection, "Admin", "Matkhau1@", "Admin").unwrap();
        (directory, connection)
    }

    fn sign_in(connection: &Mutex<Connection>, username: &str) -> Session {
        authenticate(
            connection,
            &SignInRequest {
                username: username.into(),
                password: "Matkhau1@".into(),
                remember: false,
            },
        )
        .unwrap()
        .session
    }

    struct Fixture {
        org: i64,
        project: i64,
        role_qc: i64,
        role_welder: i64,
        role_inactive: i64,
        user: i64,
        session: i64,
    }

    /// org + project + three roles (QC, Welder, one inactive) + an app account
    /// + one live session. Account and session hashes are the CHEAP test count;
    ///
    /// Only the production paths under test hash at 600k.
    fn workspace_fixture(connection: &Mutex<Connection>) -> Fixture {
        let connection = lock(connection);
        let now = Utc::now().to_rfc3339();
        connection
            .execute(
                "INSERT INTO org(code, name, created_at, updated_at) VALUES ('LOCAL', 'Local', ?1, ?1)",
                params![now],
            )
            .unwrap();
        let org = connection.last_insert_rowid();
        connection
            .execute(
                "INSERT INTO project(org_id, code, name, created_at, updated_at)
                 VALUES (?1, 'P-1', 'Project One', ?2, ?2)",
                params![org, now],
            )
            .unwrap();
        let project = connection.last_insert_rowid();
        connection
            .execute(
                "INSERT INTO app_role(key, name, description, is_system, is_active, created_at, updated_at)
                 VALUES ('qc', 'QC', 'Quality', 0, 1, ?1, ?1)",
                params![now],
            )
            .unwrap();
        let role_qc = connection.last_insert_rowid();
        connection
            .execute(
                "INSERT INTO app_role(key, name, description, is_system, is_active, created_at, updated_at)
                 VALUES ('welder', 'Welder', '', 0, 1, ?1, ?1)",
                params![now],
            )
            .unwrap();
        let role_welder = connection.last_insert_rowid();
        connection
            .execute(
                "INSERT INTO app_role(key, name, description, is_system, is_active, created_at, updated_at)
                 VALUES ('old', 'Old Role', '', 0, 0, ?1, ?1)",
                params![now],
            )
            .unwrap();
        let role_inactive = connection.last_insert_rowid();
        let user = insert_app_user(&connection, org, "operator", "Operator One", "Operator", 1);
        let session = insert_app_session(&connection, org, user, "1", true, false);
        Fixture {
            org,
            project,
            role_qc,
            role_welder,
            role_inactive,
            user,
            session,
        }
    }

    /// Fast fixture account: hash at the test iteration count, not 600k.
    fn insert_app_user(
        connection: &Connection,
        org: i64,
        username: &str,
        display_name: &str,
        role: &str,
        is_active: i64,
    ) -> i64 {
        let hash = hash_password_with_iterations("Matkhau1@", TEST_PASSWORD_ITERATIONS).unwrap();
        let now = Utc::now().to_rfc3339();
        connection
            .execute(
                "INSERT INTO app_user(org_id, username, display_name, role, password_hash, is_active, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7)",
                params![org, username, display_name, role, hash, is_active, now],
            )
            .unwrap();
        connection.last_insert_rowid()
    }

    /// Fast fixture session: token hashes are fake (never verified here), the
    /// refresh window decides whether the session counts as live.
    fn insert_app_session(
        connection: &Connection,
        org: i64,
        user_id: i64,
        suffix: &str,
        refresh_alive: bool,
        revoked: bool,
    ) -> i64 {
        let now = Utc::now();
        let alive = (now + chrono::Duration::days(1)).to_rfc3339();
        let expired = (now - chrono::Duration::days(1)).to_rfc3339();
        let now = now.to_rfc3339();
        connection
            .execute(
                "INSERT INTO auth_session(org_id, user_id, access_token_hash, refresh_token_hash, issued_at, access_expires_at, refresh_expires_at, revoked_at, revoked_reason, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?5, ?5)",
                params![
                    org,
                    user_id,
                    format!("access-{suffix}"),
                    format!("refresh-{suffix}"),
                    now,
                    alive,
                    if refresh_alive { alive.clone() } else { expired },
                    if revoked { Some(now.clone()) } else { None },
                    if revoked { Some("Test".to_string()) } else { None },
                ],
            )
            .unwrap();
        connection.last_insert_rowid()
    }

    fn admin_audit_count(connection: &Connection, action: &str) -> u32 {
        connection
            .query_row(
                "SELECT count(*) FROM admin_audit_log WHERE action = ?1",
                [action],
                |row| row.get(0),
            )
            .unwrap()
    }

    fn app_audit_count(connection: &Connection, entity: &str, action: &str) -> u32 {
        connection
            .query_row(
                "SELECT count(*) FROM audit_log WHERE entity = ?1 AND action = ?2 AND actor_id IS NULL",
                params![entity, action],
                |row| row.get(0),
            )
            .unwrap()
    }

    #[test]
    fn workspace_migration_is_idempotent_and_ledger_checksums_hold() {
        let (_dir, connection) = open_store();
        // Second migrate: everything applied, nothing new.
        let applied = migrate(&connection).unwrap();
        assert!(applied.is_empty());
        let connection = lock(&connection);
        let rows: Vec<(String, String)> = connection
            .prepare("SELECT id, checksum FROM admin_schema_migration ORDER BY id")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].0, "0001_admin_foundation");
        // 0001's checksum must stay exactly what it was — the workspace work
        // may not touch a migration the ledger already recorded.
        assert_eq!(rows[0].1, checksum_hex(MIGRATIONS));
        assert_eq!(rows[1].0, "0002_workspace_mirror");
        assert_eq!(rows[1].1, checksum_hex(WORKSPACE_MIGRATIONS));
    }

    #[test]
    fn workspace_operations_are_permission_fenced() {
        let (_dir, connection) = open_store();
        let admin = sign_in(&connection, "Admin");
        let fixture = workspace_fixture(&connection);
        create_admin(
            &connection,
            &admin,
            "Limited",
            "Matkhau1@",
            "Limited",
            false,
        )
        .unwrap();
        let limited_id: i64 = lock(&connection)
            .query_row(
                "SELECT id FROM admin_user WHERE username = 'Limited'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        // One unrelated permission, nothing the workspace pages need.
        lock(&connection)
            .execute(
                "INSERT INTO admin_user_permission(user_id, permission_key) VALUES (?1, 'dashboard.view')",
                params![limited_id],
            )
            .unwrap();
        let limited = sign_in(&connection, "Limited");
        assert_eq!(
            list_projects(&connection, &limited)
                .unwrap_err()
                .to_string(),
            "Missing permission: members.manage"
        );
        assert_eq!(
            members_of(&connection, &limited, fixture.project)
                .unwrap_err()
                .to_string(),
            "Missing permission: members.manage"
        );
        assert_eq!(
            upsert_membership(
                &connection,
                &limited,
                fixture.user,
                fixture.project,
                fixture.role_qc
            )
            .unwrap_err()
            .to_string(),
            "Missing permission: members.manage"
        );
        assert_eq!(
            list_app_roles(&connection, &limited, true)
                .unwrap_err()
                .to_string(),
            "Missing permission: roles.manage"
        );
        assert_eq!(
            create_app_role(&connection, &limited, "X", "", &[])
                .unwrap_err()
                .to_string(),
            "Missing permission: roles.manage"
        );
        assert_eq!(
            list_app_users(&connection, &limited)
                .unwrap_err()
                .to_string(),
            "Missing permission: users.manage"
        );
        assert_eq!(
            live_app_sessions(&connection, &limited, None)
                .unwrap_err()
                .to_string(),
            "Missing permission: users.manage"
        );
        assert_eq!(
            revoke_all_app_sessions(&connection, &limited, fixture.user)
                .unwrap_err()
                .to_string(),
            "Missing permission: users.manage"
        );
        assert_eq!(
            revoke_app_session(&connection, &limited, fixture.session)
                .unwrap_err()
                .to_string(),
            "Missing permission: sessions.view"
        );
        assert_eq!(
            workspace_audit(&connection, &limited, None, None, 1, 50)
                .unwrap_err()
                .to_string(),
            "Missing permission: audit.view"
        );
        // Forged: a session id that exists in no row. The permission check
        // runs first, but both paths refuse.
        let forged = Session {
            id: 987_654,
            user_id: admin.user_id,
            username: "Admin".into(),
            is_superadmin: true,
            expires_at: Utc::now() + chrono::Duration::hours(1),
        };
        assert!(list_projects(&connection, &forged).is_err());
        assert!(list_app_users(&connection, &forged).is_err());
        // Revoked: after logout the same struct must stop working everywhere.
        logout(&connection, &limited).unwrap();
        let error = list_projects(&connection, &limited)
            .unwrap_err()
            .to_string();
        assert!(error.contains("expired or was revoked"), "{error}");
    }

    #[test]
    fn roles_follow_the_catalogue_and_deletion_rules() {
        let (_dir, connection) = open_store();
        let admin = sign_in(&connection, "Admin");
        let fixture = workspace_fixture(&connection);

        // Vietnamese name folds to an ASCII slug key; unknown permission keys
        // are discarded; duplicates collapse; the rest sorts.
        let id = create_app_role(
            &connection,
            &admin,
            "  Kỹ thuật  ",
            " Engineering ",
            &[
                "made.up.grant".into(),
                "quality.view".into(),
                "quality.view".into(),
                "production.edit".into(),
            ],
        )
        .unwrap();
        let key: String = {
            let connection = lock(&connection);
            connection
                .query_row("SELECT key FROM app_role WHERE id = ?1", [id], |row| {
                    row.get(0)
                })
                .unwrap()
        };
        assert_eq!(key, "ky-thuat");
        let stored = {
            let connection = lock(&connection);
            role_permissions(&connection, id).unwrap()
        };
        assert_eq!(stored, vec!["production.edit", "quality.view"]);

        // Duplicate name is read the NOCASE way (SQLite folds ASCII case) and
        // said in plain words.
        let _lead = create_app_role(&connection, &admin, "QC Lead", "", &[]).unwrap();
        let duplicate = create_app_role(&connection, &admin, "qc lead", "", &[]).unwrap_err();
        assert!(
            duplicate.to_string().contains("already exists"),
            "{duplicate}"
        );

        // Same slug from a different name gains a suffix — the key stays unique.
        let second = create_app_role(&connection, &admin, "Thợ hàn", "", &[]).unwrap();
        let second_key: String = lock(&connection)
            .query_row("SELECT key FROM app_role WHERE id = ?1", [second], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(second_key, "tho-han");
        let third = create_app_role(&connection, &admin, "Thợ-hàn", "", &[]).unwrap();
        let third_key: String = lock(&connection)
            .query_row("SELECT key FROM app_role WHERE id = ?1", [third], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(third_key, "tho-han-2");

        // Update renames and REPLACES the permission packet atomically; the
        // key does not move (code looks roles up by it).
        update_app_role(
            &connection,
            &admin,
            id,
            "Kỹ thuật trưởng",
            "",
            true,
            &["quality.view".into(), "quality.edit".into()],
        )
        .unwrap();
        let roles = list_app_roles(&connection, &admin, true).unwrap();
        let updated = roles.iter().find(|role| role.id == id).unwrap();
        assert_eq!(updated.name, "Kỹ thuật trưởng");
        assert_eq!(updated.key, "ky-thuat");
        assert_eq!(updated.permissions, vec!["quality.edit", "quality.view"]);
        assert!(updated.is_active);
        // Both audit trails moved.
        assert_eq!(admin_audit_count(&lock(&connection), "app-role.update"), 1);
        assert_eq!(
            app_audit_count(&lock(&connection), "app_role", "update (panel)"),
            1
        );

        // Renaming into a name another role holds (ASCII case-insensitively)
        // is refused.
        let conflict =
            update_app_role(&connection, &admin, second, "QC LEAD", "", true, &[]).unwrap_err();
        assert!(
            conflict.to_string().contains("already exists"),
            "{conflict}"
        );

        // Unknown id refused.
        assert_eq!(
            update_app_role(&connection, &admin, 999_999, "X", "", true, &[])
                .unwrap_err()
                .to_string(),
            "Role not found."
        );

        // System roles: deletable never.
        lock(&connection)
            .execute(
                "INSERT INTO app_role(key, name, description, is_system, is_active, created_at, updated_at)
                 VALUES ('system-role', 'System Role', '', 1, 1, ?1, ?1)",
                params![Utc::now().to_rfc3339()],
            )
            .unwrap();
        let system_id: i64 = lock(&connection)
            .query_row(
                "SELECT id FROM app_role WHERE key = 'system-role'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let error = delete_app_role(&connection, &admin, system_id)
            .unwrap_err()
            .to_string();
        assert!(error.contains("System roles cannot be deleted"), "{error}");

        // In use: refusal names the holder count; after the holder leaves, the
        // deletion goes through and the cascade clears the permission rows.
        upsert_membership(
            &connection,
            &admin,
            fixture.user,
            fixture.project,
            fixture.role_qc,
        )
        .unwrap();
        let error = delete_app_role(&connection, &admin, fixture.role_qc)
            .unwrap_err()
            .to_string();
        assert!(error.contains("held by 1 member"), "{error}");
        remove_membership(&connection, &admin, fixture.user, fixture.project).unwrap();
        delete_app_role(&connection, &admin, fixture.role_qc).unwrap();
        let remaining = list_app_roles(&connection, &admin, true).unwrap();
        assert!(remaining.iter().all(|role| role.id != fixture.role_qc));
        assert_eq!(admin_audit_count(&lock(&connection), "app-role.delete"), 1);
        assert_eq!(
            app_audit_count(&lock(&connection), "app_role", "delete (panel)"),
            1
        );
    }

    #[test]
    fn memberships_move_remove_and_respect_org_fences() {
        let (_dir, connection) = open_store();
        let admin = sign_in(&connection, "Admin");
        let fixture = workspace_fixture(&connection);

        // Pickers: accounts of THIS org, roles that are still active.
        let users = assignable_users(&connection, &admin).unwrap();
        assert_eq!(users.len(), 1);
        assert_eq!(users[0].username, "operator");
        let roles = assignable_roles(&connection, &admin).unwrap();
        assert_eq!(
            roles.iter().map(|role| role.id).collect::<Vec<_>>(),
            vec![fixture.role_qc, fixture.role_welder],
            "the inactive role stays out of the picker"
        );

        upsert_membership(
            &connection,
            &admin,
            fixture.user,
            fixture.project,
            fixture.role_qc,
        )
        .unwrap();
        let members = members_of(&connection, &admin, fixture.project).unwrap();
        assert_eq!(members.len(), 1);
        assert_eq!(members[0].username, "operator");
        assert_eq!(members[0].role_id, fixture.role_qc);
        assert_eq!(members[0].role_name, "QC");

        // MOVE, not a second row: same (user, project), new role, version bumped.
        upsert_membership(
            &connection,
            &admin,
            fixture.user,
            fixture.project,
            fixture.role_welder,
        )
        .unwrap();
        let members = members_of(&connection, &admin, fixture.project).unwrap();
        assert_eq!(members.len(), 1);
        assert_eq!(members[0].role_id, fixture.role_welder);
        let version: i64 = lock(&connection)
            .query_row(
                "SELECT version FROM project_member WHERE user_id = ?1 AND project_id = ?2",
                params![fixture.user, fixture.project],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(version, 2);
        let projects = projects_of_user(&connection, &admin, fixture.user).unwrap();
        assert_eq!(projects.len(), 1);
        assert_eq!(projects[0].code, "P-1");
        assert_eq!(projects[0].role_name, "Welder");

        // A deactivated role grants nothing — refused where the message can
        // explain it, not silently written.
        let error = upsert_membership(
            &connection,
            &admin,
            fixture.user,
            fixture.project,
            fixture.role_inactive,
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("inactive"), "{error}");

        // Org fences: a project of another org and a user of another org both
        // read as not found.
        let foreign_user: i64 = {
            let connection = lock(&connection);
            connection
                .execute(
                    "INSERT INTO org(code, name, created_at, updated_at) VALUES ('OTHER', 'Other', ?1, ?1)",
                    params![Utc::now().to_rfc3339()],
                )
                .unwrap();
            let org = connection.last_insert_rowid();
            connection
                .execute(
                    "INSERT INTO project(org_id, code, name, created_at, updated_at)
                     VALUES (?1, 'P-OTHER', 'Foreign', ?2, ?2)",
                    params![org, Utc::now().to_rfc3339()],
                )
                .unwrap();
            insert_app_user(&connection, org, "foreigner", "Foreigner", "Operator", 1)
        };
        let foreign_project: i64 = lock(&connection)
            .query_row("SELECT id FROM project WHERE code = 'P-OTHER'", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(
            upsert_membership(
                &connection,
                &admin,
                fixture.user,
                foreign_project,
                fixture.role_qc
            )
            .unwrap_err()
            .to_string(),
            "Project not found."
        );
        assert_eq!(
            upsert_membership(
                &connection,
                &admin,
                foreign_user,
                fixture.project,
                fixture.role_qc
            )
            .unwrap_err()
            .to_string(),
            "Account not found."
        );
        assert_eq!(
            members_of(&connection, &admin, foreign_project)
                .unwrap_err()
                .to_string(),
            "Project not found."
        );
        assert_eq!(
            projects_of_user(&connection, &admin, foreign_user)
                .unwrap_err()
                .to_string(),
            "Account not found."
        );

        // Lists stay scoped to the local org.
        let projects = list_projects(&connection, &admin).unwrap();
        assert_eq!(projects.len(), 1);
        assert_eq!(projects[0].code, "P-1");
        assert_eq!(projects[0].member_count, 1);
        let users = list_app_users(&connection, &admin).unwrap();
        assert_eq!(users.len(), 1);
        assert_eq!(users[0].project_codes, vec!["P-1"]);

        // Remove: the row is gone.
        remove_membership(&connection, &admin, fixture.user, fixture.project).unwrap();
        assert!(
            members_of(&connection, &admin, fixture.project)
                .unwrap()
                .is_empty()
        );
        assert!(
            projects_of_user(&connection, &admin, fixture.user)
                .unwrap()
                .is_empty()
        );

        // Soft-deleted project: the same not-found answer.
        lock(&connection)
            .execute(
                "UPDATE project SET deleted_at = ?1 WHERE id = ?2",
                params![Utc::now().to_rfc3339(), fixture.project],
            )
            .unwrap();
        assert_eq!(
            members_of(&connection, &admin, fixture.project)
                .unwrap_err()
                .to_string(),
            "Project not found."
        );
        assert_eq!(
            upsert_membership(
                &connection,
                &admin,
                fixture.user,
                fixture.project,
                fixture.role_qc
            )
            .unwrap_err()
            .to_string(),
            "Project not found."
        );

        // Both trails recorded the whole story (two assigns = the move).
        assert_eq!(admin_audit_count(&lock(&connection), "member.assign"), 2);
        assert_eq!(admin_audit_count(&lock(&connection), "member.remove"), 1);
        assert_eq!(
            app_audit_count(&lock(&connection), "project_member", "assign (panel)"),
            2
        );
        assert_eq!(
            app_audit_count(&lock(&connection), "project_member", "remove (panel)"),
            1
        );
    }

    #[test]
    fn creating_an_app_account_boots_the_local_org_and_hashes_at_production_cost() {
        let (_dir, connection) = open_store();
        let admin = sign_in(&connection, "Admin");
        // No org exists yet — the first account bootstraps 'LOCAL'.
        let id = create_app_user(
            &connection,
            &admin,
            "  operator  ",
            "Operator One",
            AppRole::Operator,
            "Matkhau1@",
        )
        .unwrap();
        {
            let connection = lock(&connection);
            let org_code: String = connection
                .query_row("SELECT code FROM org ORDER BY id LIMIT 1", [], |row| {
                    row.get(0)
                })
                .unwrap();
            assert_eq!(org_code, "LOCAL");
            let hash: String = connection
                .query_row(
                    "SELECT password_hash FROM app_user WHERE id = ?1",
                    [id],
                    |row| row.get(0),
                )
                .unwrap();
            // The production path hashes at the .NET iteration count — the
            // server must be able to verify this account's password.
            assert!(
                hash.starts_with(&format!("pbkdf2$sha256${PASSWORD_ITERATIONS}$")),
                "production hash expected, got {hash}"
            );
            assert!(verify_password("Matkhau1@", &hash));
            assert_eq!(admin_audit_count(&connection, "operator.create"), 1);
            assert_eq!(
                app_audit_count(&connection, "app_user", "create (panel)"),
                1
            );
        }
        // Case-insensitive duplicate reads as a clear message.
        let duplicate = create_app_user(
            &connection,
            &admin,
            "OPERATOR",
            "Dup",
            AppRole::Operator,
            "Matkhau1@",
        )
        .unwrap_err();
        assert!(
            duplicate.to_string().contains("already exists"),
            "{duplicate}"
        );
        // Validation: weak password, oversized display name, control characters.
        assert!(
            create_app_user(&connection, &admin, "weak", "W", AppRole::Operator, "short").is_err()
        );
        assert!(
            create_app_user(
                &connection,
                &admin,
                "long",
                &"x".repeat(201),
                AppRole::Operator,
                "Matkhau1@"
            )
            .is_err()
        );
        assert!(
            create_app_user(
                &connection,
                &admin,
                "bad\nname",
                "Bad",
                AppRole::Operator,
                "Matkhau1@"
            )
            .is_err()
        );
        assert!(
            create_app_user(
                &connection,
                &admin,
                "",
                "Empty",
                AppRole::Operator,
                "Matkhau1@"
            )
            .is_err()
        );
        let users = list_app_users(&connection, &admin).unwrap();
        assert_eq!(users.len(), 1);
        assert_eq!(users[0].role, AppRole::Operator);
        assert!(users[0].is_active);
    }

    #[test]
    fn the_last_active_admin_cannot_be_weakened_and_updates_revoke_sessions() {
        let (_dir, connection) = open_store();
        let admin = sign_in(&connection, "Admin");
        let fixture = workspace_fixture(&connection);
        let boss = insert_app_user(&lock(&connection), fixture.org, "boss", "Boss", "Admin", 1);
        let boss_session =
            insert_app_session(&lock(&connection), fixture.org, boss, "boss", true, false);

        // One active Admin in the store: neither demotion nor deactivation.
        assert_eq!(
            update_app_user(&connection, &admin, boss, "Boss", AppRole::Operator, true).unwrap(),
            AppUserUpdateOutcome::WouldLockOutAdmins
        );
        assert_eq!(
            update_app_user(&connection, &admin, boss, "Boss", AppRole::Admin, false).unwrap(),
            AppUserUpdateOutcome::WouldLockOutAdmins
        );
        // Nothing was written, no session died.
        let live: i64 = lock(&connection)
            .query_row(
                "SELECT count(*) FROM auth_session WHERE id = ?1 AND revoked_at IS NULL",
                [boss_session],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(live, 1);

        // A second Admin makes the change possible.
        insert_app_user(
            &lock(&connection),
            fixture.org,
            "chief",
            "Chief",
            "Admin",
            1,
        );
        assert_eq!(
            update_app_user(
                &connection,
                &admin,
                boss,
                "Boss Two",
                AppRole::Operator,
                true
            )
            .unwrap(),
            AppUserUpdateOutcome::Updated
        );
        // Role change ends every session the account had handed out.
        let revoked: i64 = lock(&connection)
            .query_row(
                "SELECT count(*) FROM auth_session WHERE id = ?1 AND revoked_at IS NOT NULL",
                [boss_session],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(revoked, 1);

        // boss is now an Operator — deactivation is allowed and revokes again.
        assert_eq!(
            update_app_user(
                &connection,
                &admin,
                boss,
                "Boss Two",
                AppRole::Operator,
                false
            )
            .unwrap(),
            AppUserUpdateOutcome::Updated
        );
        // chief is the last ACTIVE Admin now — deactivation refused again.
        let chief: i64 = lock(&connection)
            .query_row(
                "SELECT id FROM app_user WHERE username = 'chief'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            update_app_user(&connection, &admin, chief, "Chief", AppRole::Admin, false).unwrap(),
            AppUserUpdateOutcome::WouldLockOutAdmins
        );
        // Unknown or foreign id reads as NotFound, not as an error.
        assert_eq!(
            update_app_user(
                &connection,
                &admin,
                999_999,
                "Ghost",
                AppRole::Operator,
                true
            )
            .unwrap(),
            AppUserUpdateOutcome::NotFound
        );
        assert_eq!(admin_audit_count(&lock(&connection), "operator.update"), 2);
        assert_eq!(
            app_audit_count(&lock(&connection), "app_user", "update (panel)"),
            2
        );
    }

    #[test]
    fn password_reset_unlock_clear_lockout_and_revoke() {
        let (_dir, connection) = open_store();
        let admin = sign_in(&connection, "Admin");
        let fixture = workspace_fixture(&connection);
        {
            let connection = lock(&connection);
            connection
                .execute(
                    "UPDATE app_user SET failed_attempts = 3, locked_until = ?1 WHERE id = ?2",
                    params![
                        (Utc::now() + chrono::Duration::minutes(10)).to_rfc3339(),
                        fixture.user
                    ],
                )
                .unwrap();
        }
        // Unlock clears counter and stamp and NOTHING else: the password
        // still verifies, the live session survives.
        unlock_app_user(&connection, &admin, fixture.user).unwrap();
        {
            let connection = lock(&connection);
            let (attempts, locked): (i32, Option<String>) = connection
                .query_row(
                    "SELECT failed_attempts, locked_until FROM app_user WHERE id = ?1",
                    [fixture.user],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .unwrap();
            assert_eq!(attempts, 0);
            assert!(locked.is_none());
            let hash: String = connection
                .query_row(
                    "SELECT password_hash FROM app_user WHERE id = ?1",
                    [fixture.user],
                    |row| row.get(0),
                )
                .unwrap();
            assert!(verify_password("Matkhau1@", &hash));
            let live: i64 = connection
                .query_row(
                    "SELECT count(*) FROM auth_session WHERE id = ?1 AND revoked_at IS NULL",
                    [fixture.session],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(live, 1);
            assert_eq!(admin_audit_count(&connection, "operator.unlock"), 1);
            assert_eq!(
                app_audit_count(&connection, "app_user", "unlocked (panel)"),
                1
            );
        }
        // Reset: production-cost hash, lockout cleared, sessions gone.
        set_app_user_password(&connection, &admin, fixture.user, "Matkhau2@").unwrap();
        {
            let connection = lock(&connection);
            let hash: String = connection
                .query_row(
                    "SELECT password_hash FROM app_user WHERE id = ?1",
                    [fixture.user],
                    |row| row.get(0),
                )
                .unwrap();
            assert!(hash.starts_with(&format!("pbkdf2$sha256${PASSWORD_ITERATIONS}$")));
            assert!(verify_password("Matkhau2@", &hash));
            assert!(!verify_password("Matkhau1@", &hash));
            let (attempts, locked): (i32, Option<String>) = connection
                .query_row(
                    "SELECT failed_attempts, locked_until FROM app_user WHERE id = ?1",
                    [fixture.user],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .unwrap();
            assert_eq!(attempts, 0);
            assert!(locked.is_none());
        }
        assert!(
            live_app_sessions(&connection, &admin, None)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            admin_audit_count(&lock(&connection), "operator.reset-password"),
            1
        );
        assert_eq!(
            app_audit_count(&lock(&connection), "app_user", "password-reset (panel)"),
            1
        );
        // Weak password refused before anything is written.
        assert!(set_app_user_password(&connection, &admin, fixture.user, "short").is_err());
        // Unknown or foreign id refused clearly.
        assert_eq!(
            set_app_user_password(&connection, &admin, 999_999, "Matkhau2@")
                .unwrap_err()
                .to_string(),
            "Account not found."
        );
        assert_eq!(
            unlock_app_user(&connection, &admin, 999_999)
                .unwrap_err()
                .to_string(),
            "Account not found."
        );
    }

    #[test]
    fn live_sessions_filter_revoke_and_stay_idempotent() {
        let (_dir, connection) = open_store();
        let admin = sign_in(&connection, "Admin");
        let fixture = workspace_fixture(&connection);
        // An expired session and an already-revoked one for the same account.
        insert_app_session(
            &lock(&connection),
            fixture.org,
            fixture.user,
            "expired",
            false,
            false,
        );
        insert_app_session(
            &lock(&connection),
            fixture.org,
            fixture.user,
            "revoked",
            true,
            true,
        );
        // A live session of a second account.
        let other = insert_app_user(
            &lock(&connection),
            fixture.org,
            "second",
            "Second",
            "Operator",
            1,
        );
        let other_session =
            insert_app_session(&lock(&connection), fixture.org, other, "other", true, false);

        let live = live_app_sessions(&connection, &admin, None).unwrap();
        let mut ids: Vec<i64> = live.iter().map(|session| session.id).collect();
        ids.sort();
        let mut expected = vec![fixture.session, other_session];
        expected.sort();
        assert_eq!(ids, expected);
        let filtered = live_app_sessions(&connection, &admin, Some(other)).unwrap();
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].id, other_session);
        assert_eq!(filtered[0].username, "second");
        assert!(
            live_app_sessions(&connection, &admin, Some(999_999))
                .unwrap()
                .is_empty()
        );

        // Revoke one: idempotent, and the second call changes nothing.
        revoke_app_session(&connection, &admin, fixture.session).unwrap();
        let revoked_at: Option<String> = lock(&connection)
            .query_row(
                "SELECT revoked_at FROM auth_session WHERE id = ?1",
                [fixture.session],
                |row| row.get(0),
            )
            .unwrap();
        assert!(revoked_at.is_some());
        let first_stamp = revoked_at.unwrap();
        revoke_app_session(&connection, &admin, fixture.session).unwrap();
        let stamp_after: String = lock(&connection)
            .query_row(
                "SELECT revoked_at FROM auth_session WHERE id = ?1",
                [fixture.session],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(stamp_after, first_stamp, "a second revoke must not restamp");
        assert!(
            live_app_sessions(&connection, &admin, Some(fixture.user))
                .unwrap()
                .is_empty()
        );
        // Unknown id refused clearly.
        assert_eq!(
            revoke_app_session(&connection, &admin, 999_999)
                .unwrap_err()
                .to_string(),
            "Session not found."
        );

        // Revoke all of one account: the other account's session survives.
        revoke_all_app_sessions(&connection, &admin, other).unwrap();
        let remaining = live_app_sessions(&connection, &admin, None).unwrap();
        assert!(remaining.is_empty());
        assert_eq!(
            admin_audit_count(&lock(&connection), "operator.revoke-session"),
            2
        );
        assert_eq!(
            admin_audit_count(&lock(&connection), "operator.revoke-sessions"),
            1
        );
        assert_eq!(
            app_audit_count(&lock(&connection), "auth_session", "revoke (panel)"),
            2
        );
        assert_eq!(
            app_audit_count(&lock(&connection), "auth_session", "revoke-all (panel)"),
            1
        );
    }

    #[test]
    fn workspace_audit_pages_filters_and_stays_append_only() {
        let (_dir, connection) = open_store();
        let admin = sign_in(&connection, "Admin");
        let fixture = workspace_fixture(&connection);
        // Three app-trail writes: role create, membership assign, remove.
        let role =
            create_app_role(&connection, &admin, "QC Lead", "", &["quality.view".into()]).unwrap();
        upsert_membership(&connection, &admin, fixture.user, fixture.project, role).unwrap();
        remove_membership(&connection, &admin, fixture.user, fixture.project).unwrap();

        let page = workspace_audit(&connection, &admin, None, None, 1, 50).unwrap();
        assert_eq!(page.total, 3);
        assert_eq!(page.items.len(), 3);
        // Newest first, and the actor is the NULL app-side attribution — the
        // name would come from a join that finds no app_user.
        assert_eq!(page.items[0].action, "remove (panel)");
        assert_eq!(page.items[0].actor_name, None);
        assert_eq!(page.items[1].action, "assign (panel)");
        assert_eq!(page.items[1].entity, "project_member");
        assert_eq!(
            page.items[1].entity_id,
            format!("{}:{}", fixture.project, fixture.user)
        );
        assert_eq!(page.items[2].action, "create (panel)");

        let entity_page =
            workspace_audit(&connection, &admin, Some("app_role"), None, 1, 50).unwrap();
        assert_eq!(entity_page.total, 1);
        assert_eq!(entity_page.items[0].action, "create (panel)");

        // Free-text filter is case-insensitive over action and entity id.
        let lower = workspace_audit(&connection, &admin, None, Some("assign"), 1, 50).unwrap();
        let upper = workspace_audit(&connection, &admin, None, Some("ASSIGN"), 1, 50).unwrap();
        assert_eq!(lower.total, 1);
        assert_eq!(upper.total, 1);
        let by_id = workspace_audit(
            &connection,
            &admin,
            None,
            Some(&format!("{}:{}", fixture.project, fixture.user)),
            1,
            50,
        )
        .unwrap();
        assert_eq!(by_id.total, 2);

        // Bounded paging: page 1 of size 1 and page 2 share the total but not
        // the item; the clamped size comes back to the caller.
        let first = workspace_audit(&connection, &admin, None, None, 1, 1).unwrap();
        let second = workspace_audit(&connection, &admin, None, None, 2, 1).unwrap();
        assert_eq!(first.items.len(), 1);
        assert_eq!(second.items.len(), 1);
        assert_ne!(first.items[0].id, second.items[0].id);
        assert_eq!(first.total, second.total);
        let zero = workspace_audit(&connection, &admin, None, None, 0, 0).unwrap();
        assert_eq!(zero.page, 1);
        assert_eq!(zero.page_size, 1, "page size clamps to at least 1");

        // Append-only: the mirror keeps the same triggers the server relies on.
        assert!(
            lock(&connection)
                .execute("UPDATE audit_log SET action = 'tampered'", [])
                .is_err()
        );
        assert!(
            lock(&connection)
                .execute("DELETE FROM audit_log", [])
                .is_err()
        );
        assert_eq!(
            workspace_audit(&connection, &admin, None, None, 1, 50)
                .unwrap()
                .total,
            3
        );
    }

    #[test]
    fn my_account_change_password_verifies_current_and_revokes_every_admin_session() {
        let (_dir, connection) = open_store();
        // Two sessions of the same admin account; keep the raw tokens.
        let first = authenticate(
            &connection,
            &SignInRequest {
                username: "Admin".into(),
                password: "Matkhau1@".into(),
                remember: false,
            },
        )
        .unwrap();
        let second = authenticate(
            &connection,
            &SignInRequest {
                username: "Admin".into(),
                password: "Matkhau1@".into(),
                remember: false,
            },
        )
        .unwrap();

        // Wrong current password: said in plain words, nothing written.
        let wrong = change_own_password(&connection, &first.session, "wrong-pass", "Matkhau2@")
            .unwrap_err();
        assert!(
            wrong.to_string().contains("current password is incorrect"),
            "{wrong}"
        );
        // Weak next password refused before the store is touched.
        assert!(change_own_password(&connection, &first.session, "Matkhau1@", "short").is_err());

        change_own_password(&connection, &first.session, "Matkhau1@", "Matkhau2@").unwrap();
        {
            let connection = lock(&connection);
            let hash: String = connection
                .query_row(
                    "SELECT password_hash FROM admin_user WHERE id = ?1",
                    [first.session.user_id],
                    |row| row.get(0),
                )
                .unwrap();
            assert!(hash.starts_with(&format!("pbkdf2$sha256${PASSWORD_ITERATIONS}$")));
            assert!(verify_password("Matkhau2@", &hash));
            // EVERY admin session died, including the one that made the change.
            let live: i64 = connection
                .query_row(
                    "SELECT count(*) FROM admin_session WHERE user_id = ?1 AND revoked_at IS NULL",
                    [first.session.user_id],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(live, 0);
            assert_eq!(admin_audit_count(&connection, "password-changed"), 1);
        }
        // Both old tokens stop resolving — the resume path is what a stolen
        // cookie would use.
        assert!(resume_session(&connection, first.session.id, &first.token).is_err());
        assert!(resume_session(&connection, second.session.id, &second.token).is_err());
        // And the revoked struct cannot act any more, not even read a list.
        assert!(list_projects(&connection, &first.session).is_err());
    }
}
