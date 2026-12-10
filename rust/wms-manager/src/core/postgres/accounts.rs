use sqlx_core::connection::Connection;
use sqlx_core::row::Row;
use wms_core::security::{AppRole, can_weaken, validate_password};

use super::super::workspace::{
    AppUser, AppUserUpdateOutcome, OperatorSession, sanitized_display_name,
};
use super::super::{Error, Result, Session, access, hash_password, validate_credentials};
use super::PgAdminStore;
use super::helpers::{
    duplicate_username_error, first_org_id, map_app_user, org_user, org_user_for_update,
    verify_session_on, write_app_audit, write_audit,
};

#[allow(clippy::explicit_auto_deref)]
impl PgAdminStore {
    // ------------------------------------------------------------ accounts —

    /// The accounts screen: full rows of the manager's org, project codes
    /// included, password hashes and token hashes never included.
    pub(crate) fn list_app_users(&self, actor: &Session) -> Result<Vec<AppUser>> {
        self.ensure_permission(actor, access::USERS_MANAGE)?;
        let mut connection = self.lock();
        self.ensure_connected(&mut connection)?;
        let rows = self.block_on(async {
            let org = first_org_id(&mut *connection).await?;
            let rows = sqlx_core::query::query(
                "SELECT u.id, u.username::text, u.display_name, u.role::text, u.is_active,
                        u.failed_attempts, u.locked_until, u.last_login_at, u.version::bigint,
                        COALESCE(array_agg(p.code::text) FILTER (WHERE p.code IS NOT NULL), '{}') AS codes
                 FROM app_user u
                 LEFT JOIN project_member pm ON pm.user_id = u.id
                 LEFT JOIN project p ON p.id = pm.project_id
                 WHERE u.org_id = $1
                 GROUP BY u.id
                 ORDER BY u.username",
            )
            .bind(org)
            .fetch_all(&mut *connection)
            .await?;
            Ok::<_, Error>(rows)
        })?;
        rows.iter().map(map_app_user).collect()
    }

    /// Create an app account — the same columns WMS.Server's own
    /// AccountService writes, hashed with the SAME PBKDF2 format and
    /// iteration count, so the two tools produce interchangeable rows. The
    /// hash runs before the connection lock is taken.
    pub(crate) fn create_app_user(
        &self,
        actor: &Session,
        username: &str,
        display_name: &str,
        role: AppRole,
        password: &str,
    ) -> Result<i64> {
        self.ensure_permission(actor, access::USERS_MANAGE)?;
        validate_credentials(username, password)?;
        let display_name = sanitized_display_name(display_name)?;
        let username = username.trim();
        // Hashed before the lock: PBKDF2 must never run while the store's
        // single connection is held.
        let password_hash = hash_password(password)?;
        let mut connection = self.lock();
        self.ensure_connected(&mut connection)?;
        self.block_on(async {
            let mut tx = connection.begin().await?;
            verify_session_on(&mut *tx, actor).await?;
            let org = first_org_id(&mut *tx).await?;
            let id: i64 = sqlx_core::query::query(
                "INSERT INTO app_user (org_id, username, display_name, role, password_hash, is_active)
                 VALUES ($1, $2, $3, $4, $5, TRUE)
                 RETURNING id",
            )
            .bind(org)
            .bind(username)
            .bind(&display_name)
            .bind(role.as_str())
            .bind(&password_hash)
            .fetch_one(&mut *tx)
            .await
            .map_err(|error| duplicate_username_error(error, username))?
            .try_get(0)?;
            write_app_audit(&mut *tx, org, "app_user", &id.to_string(), "create (panel)").await?;
            write_audit(
                &mut *tx,
                Some(actor.user_id),
                &actor.username,
                "operator.create",
                Some(username),
                Some(&format!("role={role}")),
            )
            .await?;
            tx.commit().await?;
            Ok::<_, Error>(id)
        })
    }

    /// Change an app account's profile/role/active flag, refusing to remove
    /// the LAST active Admin of the org. The lock order mirrors WMS.Server's
    /// `UserRepository.TryUpdate` (and the panel's `TryUpdateOperatorUser`):
    /// lock the target row, then lock every active Admin row of the SAME org
    /// in a subquery (PostgreSQL rejects `count(*) ... FOR UPDATE` directly),
    /// then count INSIDE the transaction. A concurrent demotion takes the
    /// same locks, so it cannot pass a stale count after this commits. The
    /// decision itself is `wms_core::security::can_weaken` — one rule, every
    /// caller. A deactivated account or a changed global role loses its live
    /// sessions in the same transaction.
    pub(crate) fn update_app_user(
        &self,
        actor: &Session,
        id: i64,
        display_name: &str,
        role: AppRole,
        is_active: bool,
    ) -> Result<AppUserUpdateOutcome> {
        self.ensure_permission(actor, access::USERS_MANAGE)?;
        let display_name = sanitized_display_name(display_name)?;
        let mut connection = self.lock();
        self.ensure_connected(&mut connection)?;
        self.block_on(async {
            let mut tx = connection.begin().await?;
            verify_session_on(&mut *tx, actor).await?;
            let org = first_org_id(&mut *tx).await?;
            // Org fence + row lock in one query: a foreign account reads as
            // plain NotFound, exactly like a missing one.
            let row = sqlx_core::query::query(
                "SELECT role::text, is_active, username::text FROM app_user
                 WHERE id = $1 AND org_id = $2 FOR UPDATE",
            )
            .bind(id)
            .bind(org)
            .fetch_optional(&mut *tx)
            .await?;
            let Some(row) = row else {
                return Ok::<_, Error>(AppUserUpdateOutcome::NotFound);
            };
            let current_role_text: String = row.try_get(0)?;
            let current_active: bool = row.try_get(1)?;
            let username: String = row.try_get(2)?;
            let current_role = current_role_text
                .parse::<AppRole>()
                .unwrap_or(AppRole::Operator);
            let weakens_last_admin = current_role == AppRole::Admin
                && current_active
                && (role != AppRole::Admin || !is_active);
            if weakens_last_admin {
                let admins: i64 = sqlx_core::query::query(
                    "SELECT count(*) FROM (
                         SELECT 1 FROM app_user
                         WHERE role = 'Admin' AND is_active AND org_id = $1
                         FOR UPDATE
                     ) AS locked_admins",
                )
                .bind(org)
                .fetch_one(&mut *tx)
                .await?
                .try_get(0)?;
                let admins = u32::try_from(admins).unwrap_or(u32::MAX);
                if !can_weaken(current_role, current_active, role, is_active, admins) {
                    return Ok(AppUserUpdateOutcome::WouldLockOutAdmins);
                }
            }
            sqlx_core::query::query(
                "UPDATE app_user SET display_name = $1, role = $2, is_active = $3, updated_at = now()
                 WHERE id = $4",
            )
            .bind(&display_name)
            .bind(role.as_str())
            .bind(is_active)
            .bind(id)
            .execute(&mut *tx)
            .await?;
            if !is_active || role != current_role {
                sqlx_core::query::query(
                    "UPDATE auth_session SET revoked_at = now(), revoked_reason = 'Revoked'
                     WHERE user_id = $1 AND revoked_at IS NULL",
                )
                .bind(id)
                .execute(&mut *tx)
                .await?;
            }
            write_app_audit(&mut *tx, org, "app_user", &id.to_string(), "update (panel)").await?;
            write_audit(
                &mut *tx,
                Some(actor.user_id),
                &actor.username,
                "operator.update",
                Some(&username),
                Some(&format!("display={display_name},role={role},active={is_active}")),
            )
            .await?;
            tx.commit().await?;
            Ok(AppUserUpdateOutcome::Updated)
        })
    }

    /// Reset an account's password: the new hash (600k iterations), a cleared
    /// lockout, and EVERY live session revoked — all inside one transaction,
    /// so a device that already holds a token cannot keep working with the
    /// old credential. The password itself never reaches an audit trail.
    pub(crate) fn set_app_user_password(
        &self,
        actor: &Session,
        id: i64,
        password: &str,
    ) -> Result<()> {
        self.ensure_permission(actor, access::USERS_MANAGE)?;
        validate_password(password).map_err(Error::Message)?;
        let password_hash = hash_password(password)?;
        let mut connection = self.lock();
        self.ensure_connected(&mut connection)?;
        self.block_on(async {
            let mut tx = connection.begin().await?;
            verify_session_on(&mut *tx, actor).await?;
            let org = first_org_id(&mut *tx).await?;
            let username = org_user_for_update(&mut *tx, org, id)
                .await?
                .ok_or(Error::Message("Account not found.".into()))?;
            sqlx_core::query::query(
                "UPDATE app_user SET password_hash = $1, failed_attempts = 0, locked_until = NULL,
                        updated_at = now()
                 WHERE id = $2",
            )
            .bind(&password_hash)
            .bind(id)
            .execute(&mut *tx)
            .await?;
            sqlx_core::query::query(
                "UPDATE auth_session SET revoked_at = now(), revoked_reason = 'Revoked'
                 WHERE user_id = $1 AND revoked_at IS NULL",
            )
            .bind(id)
            .execute(&mut *tx)
            .await?;
            write_app_audit(
                &mut *tx,
                org,
                "app_user",
                &id.to_string(),
                "password-reset (panel)",
            )
            .await?;
            write_audit(
                &mut *tx,
                Some(actor.user_id),
                &actor.username,
                "operator.reset-password",
                Some(&username),
                None,
            )
            .await?;
            tx.commit().await?;
            Ok::<_, Error>(())
        })
    }

    /// Clear the failed-attempt counter and the lockout stamp, and nothing
    /// else — unlocking an account must not quietly become resetting its
    /// password.
    pub(crate) fn unlock_app_user(&self, actor: &Session, id: i64) -> Result<()> {
        self.ensure_permission(actor, access::USERS_MANAGE)?;
        let mut connection = self.lock();
        self.ensure_connected(&mut connection)?;
        self.block_on(async {
            let mut tx = connection.begin().await?;
            verify_session_on(&mut *tx, actor).await?;
            let org = first_org_id(&mut *tx).await?;
            let username = org_user_for_update(&mut *tx, org, id)
                .await?
                .ok_or(Error::Message("Account not found.".into()))?;
            sqlx_core::query::query(
                "UPDATE app_user SET failed_attempts = 0, locked_until = NULL, updated_at = now()
                 WHERE id = $1",
            )
            .bind(id)
            .execute(&mut *tx)
            .await?;
            write_app_audit(
                &mut *tx,
                org,
                "app_user",
                &id.to_string(),
                "unlocked (panel)",
            )
            .await?;
            write_audit(
                &mut *tx,
                Some(actor.user_id),
                &actor.username,
                "operator.unlock",
                Some(&username),
                None,
            )
            .await?;
            tx.commit().await?;
            Ok::<_, Error>(())
        })
    }

    /// Live sessions of the operating app: not revoked and still inside the
    /// refresh window. Device labels are sensitive data, so the listing sits
    /// behind users.manage like the accounts screen itself.
    pub(crate) fn live_app_sessions(
        &self,
        actor: &Session,
        user_id: Option<i64>,
    ) -> Result<Vec<OperatorSession>> {
        self.ensure_permission(actor, access::USERS_MANAGE)?;
        let mut connection = self.lock();
        self.ensure_connected(&mut connection)?;
        let rows = self.block_on(async {
            let org = first_org_id(&mut *connection).await?;
            if let Some(user_id) = user_id {
                org_user(&mut *connection, org, user_id)
                    .await?
                    .ok_or(Error::Message("Account not found.".into()))?;
            }
            let sql = if user_id.is_some() {
                "SELECT s.id, s.user_id, u.username::text, s.device_label, s.issued_at,
                        s.last_used_at, s.access_expires_at, s.refresh_expires_at
                 FROM auth_session s
                 JOIN app_user u ON u.id = s.user_id
                 WHERE s.revoked_at IS NULL AND s.refresh_expires_at > now() AND s.user_id = $1
                 ORDER BY s.issued_at DESC
                 LIMIT 500"
            } else {
                "SELECT s.id, s.user_id, u.username::text, s.device_label, s.issued_at,
                        s.last_used_at, s.access_expires_at, s.refresh_expires_at
                 FROM auth_session s
                 JOIN app_user u ON u.id = s.user_id
                 WHERE s.revoked_at IS NULL AND s.refresh_expires_at > now()
                 ORDER BY s.issued_at DESC
                 LIMIT 500"
            };
            let mut query = sqlx_core::query::query(sql);
            if let Some(user_id) = user_id {
                query = query.bind(user_id);
            }
            let rows = query.fetch_all(&mut *connection).await?;
            Ok::<_, Error>(rows)
        })?;
        rows.iter()
            .map(|row| {
                Ok(OperatorSession {
                    id: row.try_get(0)?,
                    user_id: row.try_get(1)?,
                    username: row.try_get(2)?,
                    device_label: row.try_get(3)?,
                    issued_at: row.try_get(4)?,
                    last_used_at: row.try_get(5)?,
                    access_expires_at: row.try_get(6)?,
                    refresh_expires_at: row.try_get(7)?,
                })
            })
            .collect()
    }

    /// Revoke ONE live session. Idempotent like the panel's version: the
    /// UPDATE matches nothing when the session is already revoked, so a
    /// double click (or a retry after a lost reply) never overwrites the
    /// reason a concurrent revoke just wrote.
    pub(crate) fn revoke_app_session(&self, actor: &Session, session_id: i64) -> Result<()> {
        self.ensure_permission(actor, access::SESSIONS_VIEW)?;
        let mut connection = self.lock();
        self.ensure_connected(&mut connection)?;
        self.block_on(async {
            let mut tx = connection.begin().await?;
            verify_session_on(&mut *tx, actor).await?;
            let org = first_org_id(&mut *tx).await?;
            let row = sqlx_core::query::query(
                "SELECT u.username::text FROM auth_session s
                 JOIN app_user u ON u.id = s.user_id
                 WHERE s.id = $1 AND u.org_id = $2",
            )
            .bind(session_id)
            .bind(org)
            .fetch_optional(&mut *tx)
            .await?;
            let Some(row) = row else {
                return Err(Error::Message("Session not found.".into()));
            };
            let username: String = row.try_get(0)?;
            sqlx_core::query::query(
                "UPDATE auth_session SET revoked_at = now(), revoked_reason = 'Revoked'
                 WHERE id = $1 AND revoked_at IS NULL",
            )
            .bind(session_id)
            .execute(&mut *tx)
            .await?;
            write_app_audit(
                &mut *tx,
                org,
                "auth_session",
                &session_id.to_string(),
                "revoke (panel)",
            )
            .await?;
            write_audit(
                &mut *tx,
                Some(actor.user_id),
                &actor.username,
                "operator.revoke-session",
                Some(&username),
                Some(&format!("sessionId={session_id}")),
            )
            .await?;
            tx.commit().await?;
            Ok::<_, Error>(())
        })
    }

    /// Revoke every live session of one account — the manual counterpart of
    /// what a password reset does automatically.
    pub(crate) fn revoke_all_app_sessions(&self, actor: &Session, user_id: i64) -> Result<()> {
        self.ensure_permission(actor, access::USERS_MANAGE)?;
        let mut connection = self.lock();
        self.ensure_connected(&mut connection)?;
        self.block_on(async {
            let mut tx = connection.begin().await?;
            verify_session_on(&mut *tx, actor).await?;
            let org = first_org_id(&mut *tx).await?;
            let username = org_user(&mut *tx, org, user_id)
                .await?
                .ok_or(Error::Message("Account not found.".into()))?;
            sqlx_core::query::query(
                "UPDATE auth_session SET revoked_at = now(), revoked_reason = 'Revoked'
                 WHERE user_id = $1 AND revoked_at IS NULL",
            )
            .bind(user_id)
            .execute(&mut *tx)
            .await?;
            write_app_audit(
                &mut *tx,
                org,
                "auth_session",
                &user_id.to_string(),
                "revoke-all (panel)",
            )
            .await?;
            write_audit(
                &mut *tx,
                Some(actor.user_id),
                &actor.username,
                "operator.revoke-sessions",
                Some(&username),
                None,
            )
            .await?;
            tx.commit().await?;
            Ok::<_, Error>(())
        })
    }
}
