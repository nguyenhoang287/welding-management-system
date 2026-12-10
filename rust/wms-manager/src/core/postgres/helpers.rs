use chrono::Utc;
use sqlx_core::executor::Executor;
use sqlx_core::row::Row;
use sqlx_postgres::{PgConnection, PgRow, Postgres};
use wms_core::security::AppRole;

use super::super::workspace::{AppRoleRecord, AppUser};
use super::super::{AdminUser, Error, Result, Session, access, hash_password, new_token};

/// Column list for `admin_user` reads. citext casts to text so sqlx can decode
/// it as a plain `String` (its own OID is not in sqlx's type map).
pub(super) const USER_COLUMNS: &str = "id, username::text, display_name, password_hash, is_active, is_superadmin, \
     failed_attempts, locked_until, last_login_at, created_at";

/// Guard logic of `update_admin`, factored out so both backend runs read it
/// from one place — it is exactly the SQLite backend's expression. Note the
/// target's CURRENT activity and the NEW superadmin flag drive it; the new
/// `is_active` value is decided by the caller, not judged here.
pub(super) fn weakening_allowed(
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

pub(super) async fn active_superadmin_count(executor: &mut PgConnection) -> Result<u32> {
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
pub(super) async fn verify_session_live(
    executor: &mut PgConnection,
    session: &Session,
) -> Result<bool> {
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

pub(super) async fn verify_session_on(
    executor: &mut PgConnection,
    session: &Session,
) -> Result<()> {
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
pub(super) fn duplicate_username_error(error: sqlx_core::error::Error, username: &str) -> Error {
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
pub(super) async fn insert_user<'e, E>(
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
pub(super) fn dummy_password_hash() -> &'static str {
    static HASH: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    HASH.get_or_init(|| {
        let token = new_token().unwrap_or_default();
        hash_password(&token).unwrap_or_default()
    })
}

pub(super) async fn write_audit(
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
pub(super) fn unwrap_json_detail(value: Option<String>) -> Option<String> {
    value.map(|text| serde_json::from_str::<String>(&text).unwrap_or(text))
}

pub(super) fn map_public_user(row: &PgRow) -> Result<AdminUser> {
    let mut user = map_user(row)?;
    user.password_hash.clear();
    Ok(user)
}

pub(super) fn map_user(row: &PgRow) -> Result<AdminUser> {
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

// ------------------------------------------------------------------ helpers

/// One app-side audit row: actor_id stays NULL (the column references
/// app_user; this actor is an admin_user and must not borrow an app id), and
/// the diff column holds the empty object the server's repositories write.
pub(super) async fn write_app_audit<'e, E>(
    executor: E,
    org_id: i64,
    entity: &str,
    entity_id: &str,
    action: &str,
) -> Result<()>
where
    E: Executor<'e, Database = Postgres>,
{
    sqlx_core::query::query(
        "INSERT INTO audit_log (org_id, entity, entity_id, action, diff_json, actor_id)
         VALUES ($1, $2, $3, $4, '{}'::jsonb, NULL)",
    )
    .bind(org_id)
    .bind(entity)
    .bind(entity_id)
    .bind(action)
    .execute(executor)
    .await?;
    Ok(())
}

/// The manager's org: the first one by id. Every workspace read and write is
/// scoped to it — the multi-org fence lives in the callers, which look their
/// targets up WITH this id.
pub(super) async fn first_org_id<'e, E>(executor: E) -> Result<i64>
where
    E: Executor<'e, Database = Postgres>,
{
    let row = sqlx_core::query::query("SELECT id FROM org ORDER BY id LIMIT 1")
        .fetch_optional(executor)
        .await?;
    row.map(|row| row.try_get::<i64, _>(0))
        .transpose()?
        .ok_or(Error::Message("No organization exists yet.".into()))
}

/// Username of an account OF THE MANAGER'S ORG, or None when the id is
/// missing, foreign, or simply not an account of this org — all three read
/// the same way ("Account not found.") so a foreign id is not distinguishable
/// from a typo.
pub(super) async fn org_user<'e, E>(
    executor: E,
    org_id: i64,
    user_id: i64,
) -> Result<Option<String>>
where
    E: Executor<'e, Database = Postgres>,
{
    let row = sqlx_core::query::query(
        "SELECT username::text FROM app_user WHERE id = $1 AND org_id = $2",
    )
    .bind(user_id)
    .bind(org_id)
    .fetch_optional(executor)
    .await?;
    row.map(|row| -> Result<String> { Ok(row.try_get::<String, _>(0)?) })
        .transpose()
}

/// Same fence as [`org_user`] but with the row locked — for the writes that
/// immediately update the account and must not race a concurrent delete.
pub(super) async fn org_user_for_update<'e, E>(
    executor: E,
    org_id: i64,
    user_id: i64,
) -> Result<Option<String>>
where
    E: Executor<'e, Database = Postgres>,
{
    let row = sqlx_core::query::query(
        "SELECT username::text FROM app_user WHERE id = $1 AND org_id = $2 FOR UPDATE",
    )
    .bind(user_id)
    .bind(org_id)
    .fetch_optional(executor)
    .await?;
    row.map(|row| -> Result<String> { Ok(row.try_get::<String, _>(0)?) })
        .transpose()
}

/// Code of a live project OF THE MANAGER'S ORG. `deleted_at IS NULL` keeps
/// soft-deleted projects unreachable: they cannot receive members and their
/// membership screens read them as gone.
pub(super) async fn org_project<'e, E>(
    executor: E,
    org_id: i64,
    project_id: i64,
) -> Result<Option<String>>
where
    E: Executor<'e, Database = Postgres>,
{
    let row = sqlx_core::query::query(
        "SELECT code::text FROM project WHERE id = $1 AND org_id = $2 AND deleted_at IS NULL",
    )
    .bind(project_id)
    .bind(org_id)
    .fetch_optional(executor)
    .await?;
    row.map(|row| -> Result<String> { Ok(row.try_get::<String, _>(0)?) })
        .transpose()
}

/// Name, active flag and permission packet of one role. Roles are not
/// org-scoped (`app_role` has no org_id): every org shares one catalogue, so
/// this lookup needs no fence — only the memberships do.
pub(super) async fn find_app_role<'e, E>(executor: E, role_id: i64) -> Result<Option<AppRoleRow>>
where
    E: Executor<'e, Database = Postgres>,
{
    let row = sqlx_core::query::query(
        "SELECT r.name::text, r.is_active,
                COALESCE(array_agg(rp.permission_key) FILTER (WHERE rp.permission_key IS NOT NULL), '{}') AS perms
         FROM app_role r
         LEFT JOIN app_role_permission rp ON rp.role_id = r.id
         WHERE r.id = $1
         GROUP BY r.id",
    )
    .bind(role_id)
    .fetch_optional(executor)
    .await?;
    row.map(|row| {
        Ok(AppRoleRow {
            name: row.try_get(0)?,
            is_active: row.try_get(1)?,
            permissions: {
                let mut permissions: Vec<String> = row.try_get(2)?;
                permissions.sort();
                permissions.dedup();
                permissions
            },
        })
    })
    .transpose()
}

/// The projection [`find_app_role`] decodes into — the slices the assignment
/// fence and the permission-delta audit need.
pub(super) struct AppRoleRow {
    pub(super) name: String,
    pub(super) is_active: bool,
    pub(super) permissions: Vec<String>,
}

pub(super) fn map_app_role(row: &PgRow) -> Result<AppRoleRecord> {
    let mut permissions: Vec<String> = row.try_get(6)?;
    permissions.sort();
    permissions.dedup();
    Ok(AppRoleRecord {
        id: row.try_get(0)?,
        key: row.try_get(1)?,
        name: row.try_get(2)?,
        description: row.try_get(3)?,
        is_system: row.try_get(4)?,
        is_active: row.try_get(5)?,
        permissions,
        member_count: row.try_get(7)?,
    })
}

pub(super) fn map_app_user(row: &PgRow) -> Result<AppUser> {
    let role_text: String = row.try_get(3)?;
    let mut project_codes: Vec<String> = row.try_get(9)?;
    project_codes.sort();
    Ok(AppUser {
        id: row.try_get(0)?,
        username: row.try_get(1)?,
        display_name: row.try_get(2)?,
        role: role_text.parse::<AppRole>().unwrap_or(AppRole::Operator),
        is_active: row.try_get(4)?,
        failed_attempts: row.try_get(5)?,
        locked_until: row.try_get(6)?,
        last_login_at: row.try_get(7)?,
        version: row.try_get(8)?,
        project_codes,
    })
}

/// Is a role NAME already used, case-insensitively? `name` is citext, so the
/// parameter must be cast (`$1::citext`) — a bare TEXT parameter would make
/// PostgreSQL prefer the citext→text cast and compare case-SENSITIVELY, the
/// same trap the parent file documents for sign-in.
pub(super) async fn role_name_taken<'e, E>(
    executor: E,
    name: &str,
    except_id: Option<i64>,
) -> Result<bool>
where
    E: Executor<'e, Database = Postgres>,
{
    let row = sqlx_core::query::query(
        "SELECT EXISTS (SELECT 1 FROM app_role WHERE name = $1::citext AND ($2::bigint IS NULL OR id <> $2))",
    )
    .bind(name)
    .bind(except_id)
    .fetch_one(executor)
    .await?;
    Ok(row.try_get::<bool, _>(0)?)
}

/// Is a role KEY already used? Keys are plain TEXT (code-facing), compared
/// case-sensitively on purpose.
pub(super) async fn role_key_taken<'e, E>(executor: E, key: &str) -> Result<bool>
where
    E: Executor<'e, Database = Postgres>,
{
    let row = sqlx_core::query::query("SELECT EXISTS (SELECT 1 FROM app_role WHERE key = $1)")
        .bind(key)
        .fetch_one(executor)
        .await?;
    Ok(row.try_get::<bool, _>(0)?)
}

/// Map the citext UNIQUE violation of `app_role.name` to an actionable
/// message — the pre-check inside the transaction is the fast path, this is
/// the backstop for a concurrent create that slipped between the check and
/// the INSERT.
pub(super) fn duplicate_role_name_error(error: sqlx_core::error::Error, name: &str) -> Error {
    if let sqlx_core::error::Error::Database(database) = &error
        && database.code().as_deref() == Some("23505")
    {
        return Error::Message(format!(
            "A role named '{name}' already exists (names ignore letter case)."
        ));
    }
    Error::from(error)
}
