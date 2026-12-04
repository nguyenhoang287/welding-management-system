//! Application-account management — the `UsersEndpoints`/`AccountService` parity
//! port for `/api/v1/users`.
//!
//! <para>Reads and writes always fence by the caller's organisation before any
//! permission decision. A missing or foreign account is 404; an Operator asking
//! to manage another same-org account is 403. The only non-admin operations are
//! changing one's own password and reading one's own sessions, exactly as .NET
//! does.</para>
//!
//! <para>Every write stores its audit fact in the SAME transaction as the account
//! or session change. Password hashes and plaintext credentials never enter a
//! response, log or audit document. Route visibility belongs to `routes.rs`:
//! these handlers do not inspect `enable_writes` themselves.</para>

use std::collections::BTreeMap;

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderValue, StatusCode, header};
use chrono::{DateTime, Utc};
use serde_json::{Value, json};

use wms_contract::users::{
    ChangePasswordRequest, CreateUserRequest, CreateUserResponse, SessionSummary,
    UpdateUserRequest, UserSummary,
};
use wms_core::security::{AppRole, can_weaken};

use crate::auth::CurrentUser;
use crate::db::{Error as DbError, PgPool, Postgres, Row, Transaction};
use crate::error::{ApiError, ApiResult};
use crate::http_errors::{ApiJson, NumericId};
use crate::routes::require_user;
use crate::security;

const LAST_ADMIN_MESSAGE: &str =
    "At least one active administrator must remain. Ask another administrator to make this change.";

/// One org-scoped revocation statement shared by the account-update and
/// password-change paths. A second copy could drift into a statement that forgets
/// the org fence or leaves already-revoked rows alone.
const REVOKE_ALL_SESSIONS_SQL: &str = "UPDATE auth_session
             SET revoked_at = now(), revoked_reason = $3, updated_at = now(), updated_by = $4
             WHERE user_id = $1 AND org_id = $2 AND revoked_at IS NULL";

const USER_COLUMNS: &str = "u.id, u.org_id, u.username::text AS username, u.display_name, \
     u.role, u.is_active, u.failed_attempts, u.locked_until, u.last_login_at";

#[derive(Debug, Clone)]
struct UserRow {
    id: i64,
    org_id: i64,
    username: String,
    display_name: String,
    role: AppRole,
    is_active: bool,
    failed_attempts: i32,
    locked_until: Option<DateTime<Utc>>,
    last_login_at: Option<DateTime<Utc>>,
}

fn user_row(row: crate::db::PgRow) -> UserRow {
    let role: String = row.get("role");
    UserRow {
        id: row.get("id"),
        org_id: row.get("org_id"),
        username: row.get("username"),
        display_name: row.get("display_name"),
        role: role.parse().unwrap_or(AppRole::Operator),
        is_active: row.get("is_active"),
        failed_attempts: row.get("failed_attempts"),
        locked_until: row.get("locked_until"),
        last_login_at: row.get("last_login_at"),
    }
}

/// The one account fence: a cross-org or missing id is indistinguishable. This
/// lookup runs before the ManageUsers gate so a 403 never confirms another
/// organisation's account exists.
async fn find_user(pool: &PgPool, id: i64, org_id: i64) -> ApiResult<Option<UserRow>> {
    Ok(crate::db::query(&format!(
        "SELECT {USER_COLUMNS} FROM app_user u WHERE u.id = $1 AND u.org_id = $2"
    ))
    .bind(id)
    .bind(org_id)
    .fetch_optional(pool)
    .await?
    .map(user_row))
}

async fn require_user_row(pool: &PgPool, id: i64, org_id: i64) -> ApiResult<UserRow> {
    find_user(pool, id, org_id)
        .await?
        .ok_or_else(|| ApiError::not_found("No such account."))
}

fn ensure_manage_users(user: &CurrentUser) -> ApiResult<()> {
    if user.is_admin() {
        Ok(())
    } else {
        Err(ApiError::forbidden(format!(
            "Your role ({}) may not perform 'ManageUsers'. Ask an administrator if you need this.",
            user.role
        )))
    }
}

fn ensure_self_or_admin(caller: &CurrentUser, target_id: i64) -> ApiResult<()> {
    if caller.id == target_id {
        Ok(())
    } else {
        ensure_manage_users(caller)
    }
}

/// .NET's PasswordRules is length-only: empty has its own message, and every
/// non-empty value shorter than eight UTF-16 characters is refused. The manager's
/// stricter 256-character policy belongs to `admin_user`, not to `app_user` —
/// but `app_user` must still have SOME ceiling: an unbounded value is accepted
/// into PBKDF2 and into the credential store. 256 UTF-16 units matches the
/// manager's limit without changing what verifies.
const MAX_PASSWORD_UTF16: usize = 256;

fn password_error(password: Option<&str>) -> Option<&'static str> {
    match password {
        None | Some("") => Some("Enter a password."),
        Some(value) if value.encode_utf16().take(8).count() < 8 => {
            Some("Use at least 8 characters.")
        }
        Some(value) if value.encode_utf16().count() > MAX_PASSWORD_UTF16 => {
            Some("Use 256 characters or fewer.")
        }
        Some(_) => None,
    }
}

fn create_validation(request: &CreateUserRequest) -> ApiResult<(String, String, String, AppRole)> {
    let mut errors = BTreeMap::new();
    let username = request.username.as_deref().unwrap_or_default().trim();
    if username.is_empty() {
        errors.insert("username".into(), "Enter a username.".into());
    }
    let display_name = request.display_name.as_deref().unwrap_or_default().trim();
    if display_name.is_empty() {
        errors.insert("displayName".into(), "Enter a name.".into());
    }
    if let Some(message) = password_error(request.password.as_deref()) {
        errors.insert("password".into(), message.into());
    }
    if !errors.is_empty() {
        return Err(ApiError::validation(errors));
    }

    // The database CHECK and .NET enum binder accept exactly these two roles. A
    // missing member must not silently create an Operator with elevated intent.
    let role = match request.role {
        Some(wms_contract::UserRole::Admin) => AppRole::Admin,
        Some(wms_contract::UserRole::Operator) => AppRole::Operator,
        None => {
            return Err(ApiError::malformed_request(
                "The request body did not contain a valid user role.",
            ));
        }
    };
    Ok((
        username.into(),
        display_name.into(),
        request.password.clone().unwrap_or_default(),
        role,
    ))
}

async fn project_codes(pool: &PgPool, user: &UserRow) -> ApiResult<Vec<String>> {
    Ok(crate::db::query_scalar::<_, String>(
        "SELECT p.code::text
         FROM project_member pm
         JOIN project p ON p.id = pm.project_id
         WHERE pm.user_id = $1 AND pm.org_id = $2 AND p.org_id = $2
         ORDER BY p.code",
    )
    .bind(user.id)
    .bind(user.org_id)
    .fetch_all(pool)
    .await?)
}

fn summary(user: &UserRow, project_codes: Vec<String>) -> UserSummary {
    UserSummary {
        id: user.id,
        username: user.username.clone(),
        display_name: user.display_name.clone(),
        role: match user.role {
            AppRole::Admin => wms_contract::UserRole::Admin,
            AppRole::Operator => wms_contract::UserRole::Operator,
        },
        is_active: user.is_active,
        failed_attempts: user.failed_attempts,
        locked_until: user.locked_until,
        last_login_at: user.last_login_at,
        project_codes,
    }
}

fn safe_audit_document(row: &crate::db::PgRow, column: &str) -> ApiResult<Value> {
    let text: String = row.get(column);
    serde_json::from_str(&text).map_err(|_| {
        ApiError::new_internal("The written account could not be read for its audit entry.")
    })
}

/// An account audit entry, written on the caller's transaction. Account
/// updates deliberately store only a hand-shaped diff, matching UserRepository;
/// creates store the narrow after document. Neither shape contains credentials.
async fn record_audit(
    tx: &mut Transaction<'_, Postgres>,
    org_id: i64,
    entity_id: i64,
    action: &str,
    before: Option<&Value>,
    after: Option<&Value>,
    actor_id: i64,
) -> ApiResult<()> {
    // UserRepository writes narrower, hand-shaped documents rather than a full
    // row snapshot. Keep the same fields and before/after omission as .NET.
    let (before, after, diff) = match action {
        "create" => {
            let after = after.expect("a create audit has an after state");
            let after = serde_json::json!({
                "orgId": read_i64(after, "org_id"),
                "username": after.get("username"),
                "displayName": after.get("display_name"),
                "role": after.get("role"),
                "isActive": after.get("is_active"),
            });
            (None, Some(after.clone()), serde_json::json!({}))
        }
        "update" => {
            let before = before.expect("an update audit has a before state");
            let after = after.expect("an update audit has an after state");
            let before_name = before.get("display_name");
            let after_name = after.get("display_name");
            let before_role = before.get("role");
            let after_role = after.get("role");
            let before_active = before.get("is_active");
            let after_active = after.get("is_active");
            let diff = serde_json::json!({
                "displayName": { "before": before_name, "after": after_name },
                "role": { "before": before_role, "after": after_role },
                "isActive": { "before": before_active, "after": after_active },
            });
            (None, None, diff)
        }
        _ => {
            return Err(ApiError::new_internal(
                "Unsupported application-account audit action.",
            ));
        }
    };
    crate::audit::record(
        tx,
        crate::audit::AuditRecord {
            org_id,
            project_id: None,
            operation_id: None,
            entity: "app_user",
            entity_id: Some(&entity_id.to_string()),
            action,
            before,
            after,
            diff,
            actor_id: Some(actor_id),
        },
    )
    .await
}

fn read_i64(document: &Value, key: &str) -> Value {
    document.get(key).cloned().unwrap_or(Value::Null)
}

fn username_conflict() -> ApiError {
    ApiError::validation(
        [("username".into(), "That username is already taken.".into())]
            .into_iter()
            .collect(),
    )
}

fn is_username_constraint(error: &DbError) -> bool {
    match error {
        DbError::Database(database_error) if database_error.is_unique_violation() => matches!(
            database_error.constraint(),
            Some("idx_app_user_username" | "app_user_username_key")
        ),
        _ => false,
    }
}

/// `GET /api/v1/users` — a bare JSON array, ordered by username, Admin only and
/// scoped to the caller's organisation.
pub async fn list(
    State(state): State<crate::AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
) -> ApiResult<Json<Vec<UserSummary>>> {
    let user = require_user(user.map(axum::Extension))?;
    ensure_manage_users(&user)?;
    // One statement for the whole page. Reading the codes per account made this
    // the Admin panel's worst cold start: 1 + N round trips, one project_member
    // join per row. The array subselect keeps the exact ordering and org fence
    // that `project_codes` uses for a single account.
    let rows = crate::db::query(&format!(
        "SELECT {USER_COLUMNS},
                ARRAY(
                    SELECT p.code::text
                    FROM project_member pm
                    JOIN project p ON p.id = pm.project_id
                    WHERE pm.user_id = u.id AND pm.org_id = u.org_id AND p.org_id = u.org_id
                    ORDER BY p.code) AS project_codes
         FROM app_user u WHERE u.org_id = $1 ORDER BY u.username"
    ))
    .bind(user.org_id)
    .fetch_all(&state.pool)
    .await?;
    let items = rows
        .into_iter()
        .map(|row| {
            let codes: Vec<String> = row.get("project_codes");
            let account = user_row(row);
            summary(&account, codes)
        })
        .collect();
    Ok(Json(items))
}

/// `GET /api/v1/users/{id}` — Admin only. The working-tree .NET server mounts
/// this operation in its contract, but its current UsersEndpoints class has no
/// handler; this is the missing org-fenced implementation the port supplies.
pub async fn get(
    State(state): State<crate::AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    NumericId(id): NumericId,
) -> ApiResult<Json<UserSummary>> {
    let user = require_user(user.map(axum::Extension))?;
    let account = require_user_row(&state.pool, id, user.org_id).await?;
    ensure_manage_users(&user)?;
    let codes = project_codes(&state.pool, &account).await?;
    Ok(Json(summary(&account, codes)))
}

/// `POST /api/v1/users` — 201 with `{id}` and the same Location header as .NET.
/// The account, initial project memberships and create audit commit together.
pub async fn create(
    State(state): State<crate::AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    ApiJson(request): ApiJson<CreateUserRequest>,
) -> ApiResult<(
    StatusCode,
    [(header::HeaderName, HeaderValue); 1],
    Json<CreateUserResponse>,
)> {
    let user = require_user(user.map(axum::Extension))?;
    ensure_manage_users(&user)?;
    let (username, display_name, password, role) = create_validation(&request)?;

    if crate::db::query_scalar::<_, i64>("SELECT id FROM app_user WHERE username = $1")
        .bind(&username)
        .fetch_optional(&state.pool)
        .await?
        .is_some()
    {
        return Err(username_conflict());
    }

    // Hash before opening the transaction: PBKDF2 is intentionally expensive and
    // must not hold a row lock or a database connection while it runs. It also
    // runs on the blocking pool, so a burst of account creation cannot starve the
    // async workers that serve every other request.
    let password_hash = security::hash_password_async(password, security::DEFAULT_ITERATIONS).await;
    let mut tx = state.pool.begin().await?;
    let row = crate::db::query(
        "INSERT INTO app_user
             (org_id, username, display_name, role, password_hash, is_active, created_by, updated_by)
         VALUES ($1, $2, $3, $4, $5, TRUE, $6, $6)
         RETURNING id, to_jsonb(app_user)::text AS doc",
    )
    .bind(user.org_id)
    .bind(&username)
    .bind(&display_name)
    .bind(role.as_str())
    .bind(&password_hash)
    .bind(user.id)
    .fetch_one(tx.as_mut())
    .await
    .map_err(|error| {
        if is_username_constraint(&error) {
            username_conflict()
        } else {
            ApiError::from(error)
        }
    })?;
    let id: i64 = row.get("id");
    if request
        .project_codes
        .as_ref()
        .is_some_and(|codes| !codes.is_empty())
    {
        set_project_access(
            &mut tx,
            id,
            user.org_id,
            request.project_codes.as_deref().unwrap_or_default(),
        )
        .await?;
    }
    let document = safe_audit_document(&row, "doc")?;
    record_audit(
        &mut tx,
        user.org_id,
        id,
        "create",
        None,
        Some(&document),
        user.id,
    )
    .await?;
    tx.commit().await?;

    let location = format!("/api/v1/users/{id}")
        .parse::<header::HeaderValue>()
        .expect("a numeric account id forms a valid Location value");
    Ok((
        StatusCode::CREATED,
        [(header::LOCATION, location)],
        Json(CreateUserResponse { id }),
    ))
}

/// Replace the membership list exactly as `UserRepository.SetProjectAccess`:
/// unknown, foreign and deleted project codes are ignored, existing project roles
/// are preserved, and a fresh membership receives `operator-legacy`.
async fn set_project_access(
    tx: &mut Transaction<'_, Postgres>,
    user_id: i64,
    org_id: i64,
    project_codes: &[String],
) -> ApiResult<()> {
    let legacy_role_id: Option<i64> =
        crate::db::query_scalar("SELECT id FROM app_role WHERE key = 'operator-legacy'")
            .fetch_one(tx.as_mut())
            .await?;
    let legacy_role_id = legacy_role_id.ok_or_else(|| {
        ApiError::new_internal(
            "The project roles are not seeded — run --migrate (migration 0006) first.",
        )
    })?;

    // Lower-cased once: `project.code` is citext, and the membership rule has
    // always matched codes case-insensitively. Duplicates collapse here so a
    // request that names the same project twice inserts it once.
    let wanted: Vec<String> = project_codes
        .iter()
        .map(|code| code.trim().to_lowercase())
        .filter(|code| !code.is_empty())
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();

    // One INSERT ... SELECT instead of one statement per project: a request that
    // grants fifty projects held the transaction and the connection for fifty
    // sequential round trips before this.
    crate::db::query(
        "INSERT INTO project_member (org_id, user_id, project_id, role_id, created_at)
         SELECT $1, $2, p.id, $4, now()
         FROM project p
         WHERE p.org_id = $1 AND p.deleted_at IS NULL
           AND lower(p.code::text) = ANY($3::text[])
         ON CONFLICT (user_id, project_id) DO NOTHING",
    )
    .bind(org_id)
    .bind(user_id)
    .bind(&wanted)
    .bind(legacy_role_id)
    .execute(tx.as_mut())
    .await?;

    // And one DELETE ... NOT EXISTS for everything no longer wanted. A
    // membership pointing at a deleted project is dropped too, exactly as the
    // previous keep-set did.
    crate::db::query(
        "DELETE FROM project_member pm
         WHERE pm.user_id = $2 AND pm.org_id = $1
           AND NOT EXISTS (
               SELECT 1 FROM project p
               WHERE p.id = pm.project_id AND p.org_id = $1 AND p.deleted_at IS NULL
                 AND lower(p.code::text) = ANY($3::text[]))",
    )
    .bind(org_id)
    .bind(user_id)
    .bind(&wanted)
    .execute(tx.as_mut())
    .await?;
    Ok(())
}

/// `PATCH /api/v1/users/{id}` — 204. The target row is locked, then all active
/// Admin rows of that organisation are locked before counting, so two concurrent
/// demotions cannot both remove the last administrator.
pub async fn update(
    State(state): State<crate::AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    NumericId(id): NumericId,
    ApiJson(request): ApiJson<UpdateUserRequest>,
) -> ApiResult<StatusCode> {
    let user = require_user(user.map(axum::Extension))?;
    require_user_row(&state.pool, id, user.org_id).await?;
    ensure_manage_users(&user)?;
    // Explicit safeguard beyond the .NET app-account service: a signed-in Admin
    // cannot lock their own account out, even when another Admin remains.
    let next_is_admin = request
        .role
        .is_some_and(|role| role == wms_contract::UserRole::Admin)
        || (request.role.is_none() && user.is_admin());
    let next_is_active = request.is_active.unwrap_or(true);
    if !wms_core::can_weaken_self(user.id, id, next_is_admin, next_is_active) {
        return Err(ApiError::rejected_by_rule(
            "You cannot deactivate or demote your own account.",
        ));
    }
    let mut tx = state.pool.begin().await?;
    let row = crate::db::query(
        "SELECT role, is_active, display_name, org_id, to_jsonb(app_user)::text AS before_doc
         FROM app_user WHERE id = $1 AND org_id = $2 FOR UPDATE",
    )
    .bind(id)
    .bind(user.org_id)
    .fetch_optional(tx.as_mut())
    .await?;
    let Some(row) = row else {
        tx.rollback().await.ok();
        return Err(ApiError::not_found("No such account."));
    };
    let current_role_text: String = row.get("role");
    let current_role = current_role_text
        .parse::<AppRole>()
        .unwrap_or(AppRole::Operator);
    let current_active: bool = row.get("is_active");
    let current_display_name: String = row.get("display_name");
    let display_name = request
        .display_name
        .as_deref()
        .unwrap_or(&current_display_name)
        .to_string();
    let role = match request.role {
        Some(wms_contract::UserRole::Admin) => AppRole::Admin,
        Some(wms_contract::UserRole::Operator) => AppRole::Operator,
        None => current_role,
    };
    let is_active = request.is_active.unwrap_or(current_active);

    if current_role == AppRole::Admin && current_active && (role != AppRole::Admin || !is_active) {
        let active_admins: i64 = crate::db::query(
            "SELECT count(*) FROM (
                 SELECT id FROM app_user
                 WHERE org_id = $1 AND role = 'Admin' AND is_active
                 ORDER BY id FOR UPDATE
             ) active_admins",
        )
        .bind(user.org_id)
        .fetch_one(tx.as_mut())
        .await?
        .get(0);
        if !can_weaken(
            current_role,
            current_active,
            role,
            is_active,
            u32::try_from(active_admins).unwrap_or(u32::MAX),
        ) {
            tx.rollback().await.ok();
            return Err(ApiError::rejected_by_rule(LAST_ADMIN_MESSAGE));
        }
    }

    crate::db::query(
        "UPDATE app_user
         SET display_name = $3, role = $4, is_active = $5,
             updated_at = now(), updated_by = $6, version = version + 1
         WHERE id = $1 AND org_id = $2
         RETURNING to_jsonb(app_user)::text AS after_doc",
    )
    .bind(id)
    .bind(user.org_id)
    .bind(&display_name)
    .bind(role.as_str())
    .bind(is_active)
    .bind(user.id)
    .fetch_one(tx.as_mut())
    .await?;
    if request.project_codes.is_some() {
        set_project_access(
            &mut tx,
            id,
            user.org_id,
            request.project_codes.as_deref().unwrap_or_default(),
        )
        .await?;
    }

    // Deactivation and a global-role change invalidate already-issued tokens.
    // Both the revocation and the audit are inside this account transaction.
    if !is_active || role != current_role {
        crate::db::query(REVOKE_ALL_SESSIONS_SQL)
            .bind(id)
            .bind(user.org_id)
            .bind(crate::auth::reasons::REVOKED)
            .bind(user.id)
            .execute(tx.as_mut())
            .await?;
    }

    let after =
        crate::db::query("SELECT to_jsonb(app_user)::text AS doc FROM app_user WHERE id = $1")
            .bind(id)
            .fetch_one(tx.as_mut())
            .await?;
    let before_document = safe_audit_document(&row, "before_doc")?;
    let after_document = safe_audit_document(&after, "doc")?;
    record_audit(
        &mut tx,
        user.org_id,
        id,
        "update",
        Some(&before_document),
        Some(&after_document),
        user.id,
    )
    .await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `POST /api/v1/users/{id}/password` — 204. A successful change clears the
/// lockout, revokes every live session and records only a non-secret audit fact.
pub async fn change_password(
    State(state): State<crate::AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    NumericId(id): NumericId,
    ApiJson(request): ApiJson<ChangePasswordRequest>,
) -> ApiResult<StatusCode> {
    let user = require_user(user.map(axum::Extension))?;
    require_user_row(&state.pool, id, user.org_id).await?;
    ensure_self_or_admin(&user, id)?;

    let password_hash: Option<String> =
        crate::db::query_scalar("SELECT password_hash FROM app_user WHERE id = $1 AND org_id = $2")
            .bind(id)
            .bind(user.org_id)
            .fetch_optional(&state.pool)
            .await?;
    let Some(password_hash) = password_hash.filter(|hash| !hash.is_empty()) else {
        return Err(ApiError::invalid(
            "currentPassword",
            "This account signs in with the company network account.",
        ));
    };
    if !security::verify_password_async(
        request
            .current_password
            .as_deref()
            .unwrap_or_default()
            .to_string(),
        password_hash.clone(),
    )
    .await
    {
        return Err(ApiError::invalid(
            "currentPassword",
            "That is not the current password.",
        ));
    }
    if let Some(message) = password_error(request.new_password.as_deref()) {
        return Err(ApiError::invalid("newPassword", message));
    }

    let new_hash = security::hash_password_async(
        request
            .new_password
            .as_deref()
            .unwrap_or_default()
            .to_string(),
        security::DEFAULT_ITERATIONS,
    )
    .await;
    let mut tx = state.pool.begin().await?;
    // The account could have changed between verification and this transaction.
    // Re-lock and re-check so a concurrent password change cannot be overwritten
    // using a credential that was valid only a moment ago.
    let current_hash: String = crate::db::query(
        "SELECT password_hash FROM app_user WHERE id = $1 AND org_id = $2 FOR UPDATE",
    )
    .bind(id)
    .bind(user.org_id)
    .fetch_one(tx.as_mut())
    .await?
    .get(0);
    if current_hash != password_hash
        || !security::verify_password_async(
            request
                .current_password
                .as_deref()
                .unwrap_or_default()
                .to_string(),
            current_hash.clone(),
        )
        .await
    {
        tx.rollback().await.ok();
        return Err(ApiError::invalid(
            "currentPassword",
            "That is not the current password.",
        ));
    }

    crate::db::query(
        "UPDATE app_user
         SET password_hash = $3, failed_attempts = 0, locked_until = NULL,
             updated_at = now(), updated_by = $4, version = version + 1
         WHERE id = $1 AND org_id = $2",
    )
    .bind(id)
    .bind(user.org_id)
    .bind(&new_hash)
    .bind(user.id)
    .execute(tx.as_mut())
    .await?;
    crate::db::query(REVOKE_ALL_SESSIONS_SQL)
        .bind(id)
        .bind(user.org_id)
        .bind(crate::auth::reasons::REVOKED)
        .bind(user.id)
        .execute(tx.as_mut())
        .await?;

    crate::audit::record(
        &mut tx,
        crate::audit::AuditRecord {
            org_id: user.org_id,
            project_id: None,
            operation_id: None,
            entity: "app_user",
            entity_id: Some(&id.to_string()),
            action: "password-changed",
            before: None,
            after: None,
            diff: json!({}),
            actor_id: Some(user.id),
        },
    )
    .await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `GET /api/v1/users/{id}/sessions` — a bare array of non-revoked sessions. The
/// current .NET endpoint passes `currentSessionId = 0`, so every `isCurrent` is
/// false; preserving that observable shape matters more than improving it here.
pub async fn list_sessions(
    State(state): State<crate::AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    NumericId(id): NumericId,
) -> ApiResult<Json<Vec<SessionSummary>>> {
    let user = require_user(user.map(axum::Extension))?;
    require_user_row(&state.pool, id, user.org_id).await?;
    ensure_self_or_admin(&user, id)?;
    let rows = crate::db::query(
        "SELECT id, device_label, issued_at, access_expires_at, refresh_expires_at, last_used_at
         FROM auth_session
         WHERE user_id = $1 AND org_id = $2 AND revoked_at IS NULL
         ORDER BY issued_at DESC",
    )
    .bind(id)
    .bind(user.org_id)
    .fetch_all(&state.pool)
    .await?;
    let sessions = rows
        .into_iter()
        .map(|row| SessionSummary {
            id: row.get("id"),
            device_label: row
                .get::<Option<String>, _>("device_label")
                .unwrap_or_else(|| "Unknown device".into()),
            issued_at: row.get("issued_at"),
            access_expires_at: row.get("access_expires_at"),
            refresh_expires_at: row.get("refresh_expires_at"),
            last_used_at: row.get("last_used_at"),
            is_current: false,
        })
        .collect();
    Ok(Json(sessions))
}

#[cfg(test)]
mod tests {
    use super::*;
    use wms_contract::UserRole;

    #[test]
    fn account_changes_share_one_org_scoped_revocation_statement() {
        let source = include_str!("users.rs");
        // Built in two pieces so the assertion's own source line is not counted.
        let needle = concat!("crate::db::query(", "REVOKE_ALL_SESSIONS_SQL)");
        assert_eq!(
            source.matches(needle).count(),
            2,
            "update and password change must use the same revocation statement"
        );
        assert!(REVOKE_ALL_SESSIONS_SQL.contains("org_id = $2"));
        assert!(REVOKE_ALL_SESSIONS_SQL.contains("revoked_at IS NULL"));
        assert!(REVOKE_ALL_SESSIONS_SQL.contains("revoked_reason = $3"));
        assert_eq!(crate::auth::reasons::REVOKED, "Revoked");
    }

    #[test]
    fn the_password_rule_matches_dotnet_instead_of_the_admin_panel_policy() {
        assert_eq!(password_error(None), Some("Enter a password."));
        assert_eq!(password_error(Some("")), Some("Enter a password."));
        assert_eq!(
            password_error(Some("1234567")),
            Some("Use at least 8 characters.")
        );
        assert_eq!(password_error(Some("12345678")), None);
        assert_eq!(
            password_error(Some("a very long passphrase with spaces")),
            None
        );
        // .NET counts UTF-16 code units, not scalar values. An emoji takes two,
        // so six ASCII characters plus one emoji already reaches the minimum.
        assert_eq!(password_error(Some("123456😀")), None);
        assert_eq!(
            password_error(Some("12345😀")),
            Some("Use at least 8 characters.")
        );
    }

    #[test]
    fn create_validation_reports_every_empty_field_together() {
        let error = create_validation(&CreateUserRequest {
            username: Some("  ".into()),
            display_name: None,
            password: Some("short".into()),
            role: Some(UserRole::Operator),
            project_codes: None,
        })
        .expect_err("validation");
        let fields = error.field_errors.expect("field errors");
        assert_eq!(fields["username"], "Enter a username.");
        assert_eq!(fields["displayName"], "Enter a name.");
        assert_eq!(fields["password"], "Use at least 8 characters.");
    }

    #[test]
    fn a_foreign_target_is_not_disclosed_before_the_permission_gate() {
        let caller = CurrentUser {
            id: 1,
            org_id: 10,
            username: "operator".into(),
            display_name: "Operator".into(),
            role: "Operator".into(),
            project_codes: vec![],
        };
        assert!(ensure_self_or_admin(&caller, 1).is_ok());
        let error = ensure_self_or_admin(&caller, 2).expect_err("same-org other user");
        assert_eq!(error.status, StatusCode::FORBIDDEN);
    }

    #[test]
    fn the_last_admin_rule_rejects_only_a_real_weakening() {
        assert!(!can_weaken(
            AppRole::Admin,
            true,
            AppRole::Operator,
            true,
            1
        ));
        assert!(!can_weaken(AppRole::Admin, true, AppRole::Admin, false, 1));
        assert!(can_weaken(AppRole::Admin, true, AppRole::Operator, true, 2));
        assert!(can_weaken(
            AppRole::Operator,
            true,
            AppRole::Operator,
            false,
            1
        ));
    }
}
