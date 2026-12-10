use chrono::Utc;
use sqlx_core::connection::Connection;
use sqlx_core::row::Row;
use wms_core::security::validate_password;

use super::super::{
    AdminUser, AuthenticatedSession, Error, Result, Session, SignInRequest,
    TEST_PASSWORD_ITERATIONS, access, hash_password, hash_password_with_iterations, hash_token,
    needs_rehash, new_token, validate_credentials, verify_password,
};
use super::helpers::{
    USER_COLUMNS, dummy_password_hash, insert_user, map_user, verify_session_on, write_audit,
};
use super::{PgAdminStore, SETUP_ADVISORY_KEY};

#[allow(clippy::explicit_auto_deref)]
impl PgAdminStore {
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

    // --------------------------------------------------------- own account —

    /// Change the signed-in ADMIN's own password. No permission catalogue is
    /// consulted — but the session is verified BEFORE the stored hash is
    /// read (so a forged Session struct cannot brute-force a password
    /// through this method) and again inside the transaction. Every admin
    /// session of the account — including the one making the change — is
    /// revoked, which is what makes "someone else guessed my old password"
    /// recoverable and "I changed it on a shared machine" safe.
    pub(crate) fn change_own_password(
        &self,
        actor: &Session,
        current: &str,
        next: &str,
    ) -> Result<()> {
        // Verify the session and read the hash in one short lock; the PBKDF2
        // verification and the new hash both run WITHOUT the connection held.
        let stored_hash = {
            let mut connection = self.lock();
            self.ensure_connected(&mut connection)?;
            self.block_on(async {
                verify_session_on(&mut *connection, actor).await?;
                let row =
                    sqlx_core::query::query("SELECT password_hash FROM admin_user WHERE id = $1")
                        .bind(actor.user_id)
                        .fetch_optional(&mut *connection)
                        .await?;
                row.map(|row| row.try_get::<String, _>(0))
                    .transpose()?
                    .ok_or_else(|| Error::Message("Admin account not found.".into()))
            })?
        };
        if !verify_password(current, &stored_hash) {
            return Err(Error::Message("The current password is incorrect.".into()));
        }
        validate_password(next).map_err(Error::Message)?;
        let password_hash = hash_password(next)?;
        let mut connection = self.lock();
        self.ensure_connected(&mut connection)?;
        self.block_on(async {
            let mut tx = connection.begin().await?;
            verify_session_on(&mut *tx, actor).await?;
            sqlx_core::query::query(
                "UPDATE admin_user SET password_hash = $1, failed_attempts = 0, locked_until = NULL,
                        updated_at = $2, updated_by = $3
                 WHERE id = $4",
            )
            .bind(&password_hash)
            .bind(Utc::now())
            // updated_by references admin_user and the actor IS one — the
            // self-change is attributable, unlike the app_user trails above.
            .bind(actor.user_id)
            .bind(actor.user_id)
            .execute(&mut *tx)
            .await?;
            sqlx_core::query::query(
                "UPDATE admin_session SET revoked_at = $1, revoked_reason = 'PasswordChanged'
                 WHERE user_id = $2 AND revoked_at IS NULL",
            )
            .bind(Utc::now())
            .bind(actor.user_id)
            .execute(&mut *tx)
            .await?;
            write_audit(
                &mut *tx,
                Some(actor.user_id),
                &actor.username,
                "password-changed",
                None,
                None,
            )
            .await?;
            tx.commit().await?;
            Ok::<_, Error>(())
        })
    }
}
