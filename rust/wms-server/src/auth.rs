//! Sessions: the pure rules, and the service that reads one row per request.
//!
//! <para>The rules are split out for the same reason the .NET side splits them: a
//! lockout duration and an expiry boundary must be testable without a database and
//! without waiting a minute. `LoginPolicy`/`AccountLockout`/`SessionRules` in
//! `WMS.Domain` are the source of these numbers, and they are copied rather than
//! re-chosen — the two servers share one `app_user` and one `auth_session` table.</para>

use crate::db::PgPool;
use chrono::{DateTime, Duration, Utc};

use crate::error::ApiError;
use crate::security;

/// Five wrong passwords, then a sixty-second lockout. The rule is
/// `LoginPolicy.MaxAttempts`/`LockSeconds` unchanged; only the REPRESENTATION is
/// different — `locked_until` is a `TIMESTAMPTZ` here, an instant, not the local
/// wall-clock string the old app stored.
pub const MAX_ATTEMPTS: i32 = 5;
pub const LOCK_SECONDS: i64 = 60;

/// When a lockout that starts now ends.
pub fn lock_expires_at(now: DateTime<Utc>) -> DateTime<Utc> {
    now + Duration::seconds(LOCK_SECONDS)
}

/// True once the counter has reached the allowance.
pub fn should_lock(failed_attempts: i32) -> bool {
    failed_attempts >= MAX_ATTEMPTS
}

/// Is the account locked right now? A null expiry means no lockout — and there is no
/// "unreadable value" case, because the column is a typed instant, not a string.
pub fn is_locked(locked_until: Option<DateTime<Utc>>, now: DateTime<Utc>) -> bool {
    locked_until.is_some_and(|until| now < until)
}

/// Seconds left on the lockout, never below zero. The sign-in screen shows this
/// verbatim; it never recomputes the countdown from its own clock.
pub fn seconds_remaining(locked_until: Option<DateTime<Utc>>, now: DateTime<Utc>) -> i64 {
    match locked_until {
        Some(until) if now < until => {
            // .NET AccountLockout uses Math.Ceiling: a 60.4 s lock still says 61.
            let millis = (until - now).num_milliseconds().max(0);
            (millis + 999) / 1000
        }
        _ => 0,
    }
}

/// An expiry boundary belongs to the token: at the very instant it expires it is
/// still good, and a second later it is not. A clock that is a hair fast must not
/// end a session early.
pub fn is_expired(expires_at: DateTime<Utc>, now: DateTime<Utc>) -> bool {
    now > expires_at
}

/// The identity a request carries, resolved once by the middleware.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CurrentUser {
    pub id: i64,
    pub org_id: i64,
    pub username: String,
    pub display_name: String,
    /// `Admin` or `Operator` — a TEXT column with a CHECK, not a Postgres enum.
    pub role: String,
    pub project_codes: Vec<String>,
}

impl CurrentUser {
    pub fn is_admin(&self) -> bool {
        self.role == "Admin"
    }

    /// The project-scoped gate used by the .NET `ProjectsService.EnsureCanAccess`.
    /// An outsider is refused with 403 after the caller's own organisation owns the
    /// project; `RequireProject` already answers 404 for a missing or cross-org code.
    pub fn ensure_can_access(&self, project_code: &str) -> Result<(), ApiError> {
        if security::can_access_project_as(self.is_admin(), &self.project_codes, project_code) {
            return Ok(());
        }
        Err(ApiError::forbidden(format!(
            "You have not been granted access to project '{project_code}'. Ask an administrator."
        )))
    }
}

/// One row of `auth_session` as the rules see it. The token hashes are left out on
/// purpose: they are how the row was FOUND, not what the rule decides on.
#[derive(Debug, Clone)]
pub struct SessionRow {
    pub id: i64,
    pub org_id: i64,
    pub user_id: i64,
    pub access_expires_at: DateTime<Utc>,
    pub refresh_expires_at: DateTime<Utc>,
    pub revoked_at: Option<DateTime<Utc>>,
    pub revoked_reason: Option<String>,
    /// The device name chosen at sign-in survives refresh; the .NET session
    /// rotation carries it from the old row into the new one.
    pub device_label: Option<String>,
}

/// Why a session was revoked. The vocabulary lives here so the two halves cannot
/// disagree about a word.
pub mod reasons {
    /// The refresh token was replaced by a newer one. A row revoked for THIS reason
    /// that is presented again is the theft signal.
    pub const ROTATED: &str = "Rotated";
    pub const LOGOUT: &str = "Logout";
    pub const REVOKED: &str = "Revoked";
    pub const REUSE_DETECTED: &str = "ReuseDetected";
}

/// Must every session of this person be ended?
///
/// <para>True when the row was already revoked AND it was revoked because the refresh
/// token was rotated away — that token has already been replaced, and now it is back,
/// so two people hold it. The server cannot tell which is asking, so the only safe
/// answer is to end the lot.</para>
///
/// <para>Only ROTATED counts: a row revoked by a sign-out presented again is a STALE
/// CLIENT (a refresh in flight while the person signs out), and ending every session
/// over a race is a bigger punishment than the thing being guarded against.</para>
pub fn should_revoke_all_sessions(session: Option<&SessionRow>) -> bool {
    session.is_some_and(|row| {
        row.revoked_at.is_some() && row.revoked_reason.as_deref() == Some(reasons::ROTATED)
    })
}

/// The session service: every SQL statement that touches `auth_session` and the
/// sign-in path of `app_user`.
pub struct Sessions<'a> {
    pool: &'a PgPool,
}

/// The row the sign-in path needs. Not `UserDto`: the password hash never leaves this
/// module.
#[derive(Debug, Clone)]
struct UserRow {
    id: i64,
    org_id: i64,
    password_hash: Option<String>,
    is_active: bool,
    failed_attempts: i32,
    locked_until: Option<DateTime<Utc>>,
}

impl<'a> Sessions<'a> {
    pub fn new(pool: &'a PgPool) -> Self {
        Self { pool }
    }

    /// Signs in, or refuses with the SPECIFIC reason.
    ///
    /// <para>A failed sign-in costs the same whether the username exists or the
    /// password is wrong: the unknown-user path verifies against a dummy hash. Without
    /// that, "no such user" answers in microseconds while "wrong password" takes the
    /// full 600 000 iterations, and the timing says which usernames are real.</para>
    pub async fn sign_in(
        &self,
        username: &str,
        password: &str,
        device_label: Option<&str>,
    ) -> Result<wms_contract::SessionTokens, ApiError> {
        let username = username.trim();
        if username.is_empty() {
            return Err(ApiError::invalid("username", "Enter a username."));
        }

        // citext: the comparison is case-insensitive in PostgreSQL, which is the same
        // rule the .NET server gets from the column type.
        let user = crate::db::query(
            "SELECT id, org_id, password_hash, is_active,
                    failed_attempts, locked_until
             FROM app_user WHERE username = $1",
        )
        .bind(username)
        .fetch_optional(self.pool)
        .await?
        .map(user_row);

        let Some(user) = user else {
            // Burn the same time a real verification would, off the async worker.
            let _ =
                security::verify_password_async(password.to_string(), DUMMY_HASH.to_string()).await;
            self.record_sign_in_failure(None, "unknown_user").await;
            return Err(ApiError::sign_in_refused(
                "sign_in_failed",
                "Sign-in failed.",
            ));
        };

        let now = Utc::now();
        if is_locked(user.locked_until, now) {
            let remaining = seconds_remaining(user.locked_until, now);
            self.record_sign_in_failure(Some(&user), "locked").await;
            return Err(ApiError::sign_in_refused(
                "locked",
                format!("This account is locked for another {remaining} second(s)."),
            ));
        }

        if !user.is_active {
            self.record_sign_in_failure(Some(&user), "inactive").await;
            return Err(ApiError::sign_in_refused(
                "inactive",
                "This account is not active.",
            ));
        }

        let Some(hash) = user.password_hash.as_deref().filter(|h| !h.is_empty()) else {
            // An account with no local password signs in through Windows or the
            // identity provider. Saying so is more useful than "wrong password".
            self.record_sign_in_failure(Some(&user), "no_local_password")
                .await;
            return Err(ApiError::sign_in_refused(
                "no_local_password",
                "This account signs in with the company network account, not a password.",
            ));
        };

        if !security::verify_password_async(password.to_string(), hash.to_string()).await {
            self.count_failed_attempt(&user).await?;
            self.record_sign_in_failure(Some(&user), "wrong_password")
                .await;
            return Err(ApiError::sign_in_refused(
                "sign_in_failed",
                "Sign-in failed.",
            ));
        }

        // A successful sign-in upgrades a stale PBKDF2 hash in the same
        // statement that clears the lockout. The manager already does this;
        // leaving the API server behind would keep old hashes alive forever.
        let rehashed = if security::iterations_in(hash)
            .is_none_or(|iterations| iterations < security::DEFAULT_ITERATIONS)
        {
            Some(
                security::hash_password_async(password.to_string(), security::DEFAULT_ITERATIONS)
                    .await,
            )
        } else {
            None
        };
        crate::db::query(
            "UPDATE app_user
             SET last_login_at = now(), failed_attempts = 0, locked_until = NULL,
                 updated_at = now(),
                 password_hash = COALESCE($3, password_hash)
             WHERE id = $1 AND org_id = $2",
        )
        .bind(user.id)
        .bind(user.org_id)
        .bind(rehashed)
        .execute(self.pool)
        .await?;

        let tokens = self
            .open_session(user.id, user.org_id, device_label)
            .await?;
        self.write_audit(user.org_id, &user.id.to_string(), "sign-in", Some(user.id))
            .await;
        Ok(tokens)
    }

    /// Counts a wrong password and locks the account when the allowance is used up,
    /// in ONE statement so a crash between the counter and the stamp cannot leave a
    /// counter that never locks.
    async fn count_failed_attempt(&self, user: &UserRow) -> Result<(), ApiError> {
        let attempts = user.failed_attempts + 1;
        let locked_until = should_lock(attempts).then(|| lock_expires_at(Utc::now()));
        crate::db::query(
            "UPDATE app_user SET failed_attempts = $2, locked_until = $3 WHERE id = $1 AND org_id = $4",
        )
        .bind(user.id)
        .bind(attempts)
        .bind(locked_until)
        .bind(user.org_id)
        .execute(self.pool)
        .await?;
        Ok(())
    }

    /// An unknown account has no trustworthy organisation to attribute an
    /// audit row to; .NET also writes nothing in that case. Known accounts get
    /// exactly one row with the full column set audit_log requires - the old
    /// bare INSERT omitted diff_json (NOT NULL) and silently failed every time.
    async fn record_sign_in_failure(&self, user: Option<&UserRow>, failure: &str) {
        let Some(user) = user else { return };
        let entity_id = user.id.to_string();
        let action = format!("sign-in-failed:{failure}");
        self.write_audit(user.org_id, &entity_id, &action, Some(user.id))
            .await;
    }

    async fn write_audit(&self, org_id: i64, entity_id: &str, action: &str, actor_id: Option<i64>) {
        let entity_id = entity_id.to_string();
        let action = action.to_string();
        let result = crate::db::query(
            "INSERT INTO audit_log
                (org_id, entity, entity_id, action, diff_json, actor_id, created_by, updated_by)
             VALUES ($1, 'app_user', $2, $3, '{}'::jsonb, $4, $4, $4)",
        )
        .bind(org_id)
        .bind(entity_id)
        .bind(action)
        .bind(actor_id)
        .execute(self.pool)
        .await;
        if let Err(error) = result {
            tracing::warn!(error = %error, "could not write the sign-in audit row");
        }
    }

    async fn open_session(
        &self,
        user_id: i64,
        org_id: i64,
        device_label: Option<&str>,
    ) -> Result<wms_contract::SessionTokens, ApiError> {
        let now = Utc::now();
        let access = security::new_access_token();
        let refresh = security::new_refresh_token();
        let access_expires_at = now + Duration::minutes(security::ACCESS_TOKEN_MINUTES);
        let refresh_expires_at = now + Duration::days(security::REFRESH_TOKEN_DAYS);

        crate::db::query(
            "INSERT INTO auth_session
                 (org_id, user_id, access_token_hash, refresh_token_hash,
                  access_expires_at, refresh_expires_at, device_label)
             VALUES ($1, $2, $3, $4, $5, $6, $7)",
        )
        .bind(org_id)
        .bind(user_id)
        .bind(security::hash_token(&access))
        .bind(security::hash_token(&refresh))
        .bind(access_expires_at)
        .bind(refresh_expires_at)
        .bind(
            device_label
                .map(str::trim)
                .filter(|label| !label.is_empty()),
        )
        .execute(self.pool)
        .await?;

        let (username, display_name, role) = open_session_identity(self.pool, user_id).await?;
        let project_codes = self.project_codes(user_id, org_id).await?;

        Ok(wms_contract::SessionTokens {
            access_token: access,
            refresh_token: refresh,
            access_expires_at,
            refresh_expires_at,
            org_id,
            user_id,
            username,
            display_name,
            role: if role == "Admin" {
                wms_contract::UserRole::Admin
            } else {
                wms_contract::UserRole::Operator
            },
            project_codes,
        })
    }

    /// The projects this person may see. An empty list is "not given anything", and
    /// every gate reads it that way.
    pub async fn project_codes(&self, user_id: i64, org_id: i64) -> Result<Vec<String>, ApiError> {
        let codes: Vec<String> = crate::db::query_scalar(
            "SELECT p.code FROM project_member pm
             JOIN project p ON p.id = pm.project_id
             WHERE pm.user_id = $1 AND pm.org_id = $2 AND p.org_id = $2
             ORDER BY p.code",
        )
        .bind(user_id)
        .bind(org_id)
        .fetch_all(self.pool)
        .await?;
        Ok(codes)
    }

    /// Turns a bearer token into an identity, or `None`.
    ///
    /// <para>Null is not an error: a request with a bad token is simply a request
    /// without an identity, and the endpoint decides what that means.</para>
    pub async fn resolve(&self, access_token: &str) -> Result<Option<CurrentUser>, ApiError> {
        if access_token.trim().is_empty() {
            return Ok(None);
        }
        // One round trip resolves the session and its owner. The join keeps the
        // org fence (`u.org_id = s.org_id`): a session whose user moved org is
        // treated as unknown, exactly like the two-query version did.
        let resolved = crate::db::query(
            "SELECT s.id, s.org_id, s.user_id, s.access_expires_at, s.refresh_expires_at,
                    s.revoked_at, s.revoked_reason, s.device_label,
                    u.username, u.display_name, u.role, u.is_active
             FROM auth_session s
             JOIN app_user u ON u.id = s.user_id AND u.org_id = s.org_id
             WHERE s.access_token_hash = $1",
        )
        .bind(security::hash_token(access_token))
        .fetch_optional(self.pool)
        .await?;

        let Some(row) = resolved else {
            return Ok(None);
        };
        let (username, display_name, role, is_active) = {
            use crate::db::Row;
            (
                row.get::<String, _>("username"),
                row.get::<String, _>("display_name"),
                row.get::<String, _>("role"),
                row.get::<bool, _>("is_active"),
            )
        };
        let session = session_row(row);
        let now = Utc::now();
        if !is_active || session.revoked_at.is_some() || is_expired(session.access_expires_at, now)
        {
            return Ok(None);
        }
        let org_id = session.org_id;

        // Touching `last_used_at` is a write on a read path, so it is best-effort
        // (a failure must not refuse an otherwise authenticated request) and
        // throttled in SQL: the row is only rewritten when the stamp is old, so a
        // burst of GETs no longer produces WAL and row-lock churn per request.
        let _ = crate::db::query(
            "UPDATE auth_session SET last_used_at = now()
             WHERE id = $1
               AND (last_used_at IS NULL OR last_used_at < now() - interval '5 minutes')",
        )
        .bind(session.id)
        .execute(self.pool)
        .await;

        let project_codes = self.project_codes(session.user_id, org_id).await?;

        Ok(Some(CurrentUser {
            id: session.user_id,
            org_id,
            username,
            display_name,
            role,
            project_codes,
        }))
    }

    /// Exchanges a refresh token for a new pair, ROTATING the old row.
    ///
    /// <para>Rotation is what makes reuse detectable: without it a refresh token stays
    /// valid until it expires and no reuse can be seen at all.</para>
    pub async fn refresh(
        &self,
        refresh_token: &str,
        device_label: Option<&str>,
    ) -> Result<wms_contract::SessionTokens, ApiError> {
        // Empty JSON means no refresh token. It must fail before hashing so a malformed
        // value cannot look like a real credential whose hash happens to match.
        if refresh_token.trim().is_empty() {
            return Err(ApiError::sign_in_refused(
                "invalid_refresh",
                "The session is no longer valid.",
            ));
        }
        let session = lookup_refresh_session(self.pool, refresh_token).await?;

        let Some(session) = session else {
            return Err(ApiError::sign_in_refused(
                "invalid_refresh",
                "The session is no longer valid.",
            ));
        };

        if should_revoke_all_sessions(Some(&session)) {
            tracing::warn!(
                user_id = session.user_id,
                "refresh token reuse detected; every session of this account was revoked"
            );
            // Two holders of one token: end every session of this person.
            crate::db::query(
                "UPDATE auth_session SET revoked_at = now(), revoked_reason = $2
                 WHERE user_id = $1 AND revoked_at IS NULL",
            )
            .bind(session.user_id)
            .bind(reasons::REUSE_DETECTED)
            .execute(self.pool)
            .await?;
            return Err(ApiError::sign_in_refused(
                "reuse_detected",
                "This session was ended because its credentials may have been copied. Sign in again.",
            ));
        }

        let now = Utc::now();
        // .NET AccountService checks reuse, then RevokedAt, then expiry: a token
        // that was logged out and LATER expired is invalid_refresh, not
        // expired_refresh. The order is part of the wire contract.
        if session.revoked_at.is_some() {
            return Err(ApiError::sign_in_refused(
                "invalid_refresh",
                "The session is no longer valid.",
            ));
        }
        if is_expired(session.refresh_expires_at, now) {
            return Err(ApiError::sign_in_refused(
                "expired_refresh",
                "The session has expired. Sign in again.",
            ));
        }

        // The .NET reference ends a disabled account's sessions during refresh. Do
        // that before rotating, or deactivation would leave a usable token behind.
        let user_active: Option<(bool, i64)> =
            crate::db::query_as("SELECT is_active, org_id FROM app_user WHERE id = $1")
                .bind(session.user_id)
                .fetch_optional(self.pool)
                .await?;
        if !user_active.is_some_and(|(active, org)| active && org == session.org_id) {
            crate::db::query(
                "UPDATE auth_session SET revoked_at = now(), revoked_reason = $2 WHERE id = $1",
            )
            .bind(session.id)
            .bind(reasons::REVOKED)
            .execute(self.pool)
            .await?;
            return Err(ApiError::sign_in_refused(
                "inactive",
                "This account is not active.",
            ));
        }

        let access = security::new_access_token();
        let refresh = security::new_refresh_token();
        let access_expires_at = now + Duration::minutes(security::ACCESS_TOKEN_MINUTES);
        let refresh_expires_at = now + Duration::days(security::REFRESH_TOKEN_DAYS);

        let mut tx = self.pool.begin().await?;
        // Rotate: the old row is revoked with ROTATED (the reuse signal) and a new one
        // is written in the same transaction, so a crash cannot leave the person with
        // neither.
        crate::db::query(
            "UPDATE auth_session SET revoked_at = now(), revoked_reason = $2 WHERE id = $1",
        )
        .bind(session.id)
        .bind(reasons::ROTATED)
        .execute(&mut *tx)
        .await?;
        crate::db::query(
            "INSERT INTO auth_session
                 (org_id, user_id, access_token_hash, refresh_token_hash,
                  access_expires_at, refresh_expires_at, device_label)
             VALUES ($1, $2, $3, $4, $5, $6, $7)",
        )
        .bind(session.org_id)
        .bind(session.user_id)
        .bind(security::hash_token(&access))
        .bind(security::hash_token(&refresh))
        .bind(access_expires_at)
        .bind(refresh_expires_at)
        .bind(
            device_label
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(str::to_string)
                .or_else(|| session.device_label.clone()),
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;

        let (username, display_name, role) =
            open_session_identity(self.pool, session.user_id).await?;

        Ok(wms_contract::SessionTokens {
            access_token: access,
            refresh_token: refresh,
            access_expires_at,
            refresh_expires_at,
            org_id: session.org_id,
            user_id: session.user_id,
            username,
            display_name,
            role: if role == "Admin" {
                wms_contract::UserRole::Admin
            } else {
                wms_contract::UserRole::Operator
            },
            project_codes: self.project_codes(session.user_id, session.org_id).await?,
        })
    }

    /// Ends the session that presented this access token.
    ///
    /// <para>Signing out is idempotent in the user's terms: a token that is already
    /// gone is a success, because the state asked for ("this token cannot be used") is
    /// the state that holds.</para>
    pub async fn logout(&self, access_token: &str) -> Result<(), ApiError> {
        let identity: Option<(i64, i64)> = crate::db::query_as(
            "SELECT user_id, org_id FROM auth_session WHERE access_token_hash = $1",
        )
        .bind(security::hash_token(access_token))
        .fetch_optional(self.pool)
        .await?;
        crate::db::query(
            "UPDATE auth_session SET revoked_at = now(), revoked_reason = $2
             WHERE access_token_hash = $1 AND revoked_at IS NULL",
        )
        .bind(security::hash_token(access_token))
        .bind(reasons::LOGOUT)
        .execute(self.pool)
        .await?;
        if let Some((user_id, org_id)) = identity {
            self.write_audit(org_id, &user_id.to_string(), "sign-out", Some(user_id))
                .await;
        }
        Ok(())
    }
}

/// The three columns a fresh session needs from `app_user`, in one round trip.
async fn open_session_identity(
    pool: &PgPool,
    user_id: i64,
) -> Result<(String, String, String), ApiError> {
    use crate::db::Row;
    let row = crate::db::query("SELECT username, display_name, role FROM app_user WHERE id = $1")
        .bind(user_id)
        .fetch_one(pool)
        .await?;
    Ok((
        row.get::<String, _>("username"),
        row.get::<String, _>("display_name"),
        row.get::<String, _>("role"),
    ))
}

async fn lookup_refresh_session(
    pool: &PgPool,
    refresh_token: &str,
) -> Result<Option<SessionRow>, ApiError> {
    Ok(crate::db::query(
        "SELECT id, org_id, user_id, access_expires_at, refresh_expires_at,
                revoked_at, revoked_reason, device_label
         FROM auth_session WHERE refresh_token_hash = $1",
    )
    .bind(security::hash_token(refresh_token))
    .fetch_optional(pool)
    .await?
    .map(session_row))
}

fn session_row(row: crate::db::PgRow) -> SessionRow {
    use crate::db::Row;
    SessionRow {
        id: row.get("id"),
        org_id: row.get("org_id"),
        user_id: row.get("user_id"),
        access_expires_at: row.get("access_expires_at"),
        refresh_expires_at: row.get("refresh_expires_at"),
        revoked_at: row.get("revoked_at"),
        revoked_reason: row.get("revoked_reason"),
        device_label: row.get("device_label"),
    }
}

fn user_row(row: crate::db::PgRow) -> UserRow {
    use crate::db::Row;
    UserRow {
        id: row.get("id"),
        org_id: row.get("org_id"),
        password_hash: row.get("password_hash"),
        is_active: row.get("is_active"),
        failed_attempts: row.get("failed_attempts"),
        locked_until: row.get("locked_until"),
    }
}

/// A real PBKDF2 hash of a throwaway value, used to spend the same time on an unknown
/// username as on a wrong password. Computed once at first use.
const DUMMY_HASH: &str =
    "pbkdf2$sha256$600000$AAAAAAAAAAAAAAAAAAAAAA==$AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn five_wrong_passwords_lock_the_account_for_a_minute() {
        assert!(!should_lock(4));
        assert!(should_lock(5));
        let now = Utc::now();
        let until = lock_expires_at(now);
        assert_eq!((until - now).num_seconds(), LOCK_SECONDS);
        assert!(is_locked(Some(until), now));
        // The boundary belongs to the lock: at the instant it ends it is over.
        assert!(!is_locked(Some(until), until));
        assert!(!is_locked(Some(until), until + Duration::seconds(1)));
        assert_eq!(seconds_remaining(Some(until), now), LOCK_SECONDS);
        assert_eq!(seconds_remaining(None, now), 0);
    }

    #[test]
    fn a_session_expires_at_its_own_instant() {
        let now = Utc::now();
        assert!(
            !is_expired(now, now),
            "at the instant it expires it still works"
        );
        assert!(is_expired(now, now + Duration::seconds(1)));
    }

    #[test]
    fn lockout_countdown_rounds_up_like_dotnet() {
        let now = Utc::now();
        let until = now + chrono::Duration::milliseconds(60_400);
        assert_eq!(seconds_remaining(Some(until), now), 61);
        assert_eq!(seconds_remaining(Some(now), now), 0);
    }

    #[test]
    fn reuse_is_detected_only_after_a_rotation() {
        let row = |reason: Option<&str>| SessionRow {
            id: 1,
            org_id: 1,
            user_id: 7,
            access_expires_at: Utc::now(),
            refresh_expires_at: Utc::now(),
            revoked_at: Some(Utc::now()),
            revoked_reason: reason.map(str::to_string),
            device_label: None,
        };
        // Rotated-and-reused is theft: two holders, so end every session.
        assert!(should_revoke_all_sessions(Some(&row(Some(
            reasons::ROTATED
        )))));
        // Signed out and presented again is a stale client, not theft: ending every
        // session over a race is the bigger punishment.
        assert!(!should_revoke_all_sessions(Some(&row(Some(
            reasons::LOGOUT
        )))));
        assert!(!should_revoke_all_sessions(None));
    }

    #[test]
    fn a_project_gate_matches_the_reference_membership_refusal() {
        // RequireProject owns the 404 for missing/cross-org codes. Once the project
        // belongs to this caller's org, EnsureCanAccess refuses a non-member with 403,
        // exactly like ProjectsService on the .NET side.
        let user = CurrentUser {
            id: 1,
            org_id: 1,
            username: "operator".into(),
            display_name: "Operator".into(),
            role: "Operator".into(),
            project_codes: vec!["W2M".into()],
        };
        assert!(user.ensure_can_access("w2m").is_ok());
        let error = user.ensure_can_access("OTHER").expect_err("must refuse");
        assert_eq!(error.status, axum::http::StatusCode::FORBIDDEN);
        assert_eq!(error.code, "forbidden");

        let admin = CurrentUser {
            role: "Admin".into(),
            project_codes: vec![],
            ..user
        };
        assert!(admin.ensure_can_access("ANYTHING").is_ok());
    }
}
