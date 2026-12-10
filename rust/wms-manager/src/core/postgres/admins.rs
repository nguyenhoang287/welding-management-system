use std::collections::BTreeSet;

use chrono::Utc;
use sqlx_core::connection::Connection;
use sqlx_core::row::Row;

use super::super::{
    AdminGrants, AdminRoleRecord, AdminUser, Error, Result, Session, TEST_PASSWORD_ITERATIONS,
    access, hash_password_with_iterations, validate_credentials,
};
use super::helpers::{
    USER_COLUMNS, active_superadmin_count, insert_user, map_public_user, verify_session_live,
    weakening_allowed, write_audit,
};
use super::{ADMIN_UPDATE_ADVISORY_KEY, PgAdminStore};

#[allow(clippy::explicit_auto_deref)]
impl PgAdminStore {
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
