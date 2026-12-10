use sqlx_core::connection::Connection;
use sqlx_core::row::Row;
use wms_core::security::role_slug;

use super::super::workspace::{AppRoleRecord, known_permissions, sanitized_role_name};
use super::super::{Error, Result, Session, access};
use super::PgAdminStore;
use super::helpers::{
    duplicate_role_name_error, find_app_role, first_org_id, map_app_role, role_key_taken,
    role_name_taken, verify_session_on, write_app_audit, write_audit,
};

#[allow(clippy::explicit_auto_deref)]
impl PgAdminStore {
    // --------------------------------------------------------------- roles —

    /// The role catalogue with permission packets and holder counts. The
    /// roles screen needs the whole packet; the members screen uses
    /// `assignable_roles` instead and never sees permissions here.
    pub(crate) fn list_app_roles(
        &self,
        actor: &Session,
        include_inactive: bool,
    ) -> Result<Vec<AppRoleRecord>> {
        self.ensure_permission(actor, access::ROLES_MANAGE)?;
        let mut connection = self.lock();
        self.ensure_connected(&mut connection)?;
        let filter = if include_inactive {
            ""
        } else {
            "WHERE r.is_active"
        };
        let sql = format!(
            "SELECT r.id, r.key, r.name::text, r.description, r.is_system, r.is_active,
                    COALESCE(array_agg(rp.permission_key) FILTER (WHERE rp.permission_key IS NOT NULL), '{{}}') AS perms,
                    (SELECT count(*) FROM project_member pm WHERE pm.role_id = r.id) AS members
             FROM app_role r
             LEFT JOIN app_role_permission rp ON rp.role_id = r.id
             {filter}
             GROUP BY r.id
             ORDER BY r.name"
        );
        let rows = self.block_on(async {
            let rows = sqlx_core::query::query(&sql)
                .fetch_all(&mut *connection)
                .await?;
            Ok::<_, Error>(rows)
        })?;
        rows.iter().map(map_app_role).collect()
    }

    /// Create a role. The KEY is derived from the name (the same slug rule as
    /// the panel: Vietnamese diacritics fold, collisions get -2, -3, ...) and
    /// made unique inside the transaction, because code looks roles up by key
    /// — it must exist and stay stable once written. Unknown permission keys
    /// are FILTERED, not stored: the catalogue lives in code and a row for an
    /// invented key would be a permission nobody ever checks.
    pub(crate) fn create_app_role(
        &self,
        actor: &Session,
        name: &str,
        description: &str,
        permissions: &[String],
    ) -> Result<i64> {
        self.ensure_permission(actor, access::ROLES_MANAGE)?;
        let name = sanitized_role_name(name)?;
        let description = description.trim();
        let permissions = known_permissions(permissions.iter().cloned());
        let mut connection = self.lock();
        self.ensure_connected(&mut connection)?;
        self.block_on(async {
            let mut tx = connection.begin().await?;
            verify_session_on(&mut *tx, actor).await?;
            let org = first_org_id(&mut *tx).await?;
            if role_name_taken(&mut *tx, &name, None).await? {
                return Err(Error::Message(format!(
                    "A role named '{name}' already exists (names ignore letter case)."
                )));
            }
            let base_key = role_slug(&name);
            let mut key = base_key.clone();
            let mut suffix = 2;
            while role_key_taken(&mut *tx, &key).await? {
                key = format!("{base_key}-{suffix}");
                suffix += 1;
            }
            let id: i64 = sqlx_core::query::query(
                "INSERT INTO app_role (key, name, description) VALUES ($1, $2, $3) RETURNING id",
            )
            .bind(&key)
            .bind(&name)
            .bind(description)
            .fetch_one(&mut *tx)
            .await
            .map_err(|error| duplicate_role_name_error(error, &name))?
            .try_get(0)?;
            for key in &permissions {
                sqlx_core::query::query(
                    "INSERT INTO app_role_permission (role_id, permission_key) VALUES ($1, $2)",
                )
                .bind(id)
                .bind(key)
                .execute(&mut *tx)
                .await?;
            }
            write_app_audit(&mut *tx, org, "app_role", &id.to_string(), "create (panel)").await?;
            // Detail as a JSON object, the same shape the panel's guard writes
            // for this action; `to_jsonb($5)` stores it as a JSON string
            // scalar the panel still reads with `detail::text`.
            write_audit(
                &mut *tx,
                Some(actor.user_id),
                &actor.username,
                "app-role.create",
                Some(&name),
                Some(&serde_json::to_string(&serde_json::json!({
                    "permissions": permissions
                }))?),
            )
            .await?;
            tx.commit().await?;
            Ok::<_, Error>(id)
        })
    }

    /// Update name / description / active flag / permissions atomically. A
    /// role that just lost permissions still grants the old ones to its
    /// holders until the change commits — which is exactly why the replace
    /// happens in the same transaction as the rename, never in two steps.
    pub(crate) fn update_app_role(
        &self,
        actor: &Session,
        id: i64,
        name: &str,
        description: &str,
        is_active: bool,
        permissions: &[String],
    ) -> Result<()> {
        self.ensure_permission(actor, access::ROLES_MANAGE)?;
        let name = sanitized_role_name(name)?;
        let description = description.trim();
        let permissions = known_permissions(permissions.iter().cloned());
        let mut connection = self.lock();
        self.ensure_connected(&mut connection)?;
        self.block_on(async {
            let mut tx = connection.begin().await?;
            verify_session_on(&mut *tx, actor).await?;
            let org = first_org_id(&mut *tx).await?;
            let role = find_app_role(&mut *tx, id)
                .await?
                .ok_or(Error::Message("Role not found.".into()))?;
            if role_name_taken(&mut *tx, &name, Some(id)).await? {
                return Err(Error::Message(format!(
                    "A different role named '{name}' already exists (names ignore letter case)."
                )));
            }
            sqlx_core::query::query(
                "UPDATE app_role SET name = $1, description = $2, is_active = $3, updated_at = now()
                 WHERE id = $4",
            )
            .bind(&name)
            .bind(description)
            .bind(is_active)
            .bind(id)
            .execute(&mut *tx)
            .await?;
            sqlx_core::query::query("DELETE FROM app_role_permission WHERE role_id = $1")
                .bind(id)
                .execute(&mut *tx)
                .await?;
            for key in &permissions {
                sqlx_core::query::query(
                    "INSERT INTO app_role_permission (role_id, permission_key) VALUES ($1, $2)",
                )
                .bind(id)
                .bind(key)
                .execute(&mut *tx)
                .await?;
            }
            write_app_audit(&mut *tx, org, "app_role", &id.to_string(), "update (panel)").await?;
            // The permission delta gets its own trail line: an investigator
            // diffing "what could these people do yesterday" needs the exact
            // added/removed sets, not a generic "role updated". Set
            // difference by hand — both sides are already sorted and unique.
            let added: Vec<String> = permissions
                .iter()
                .filter(|key| !role.permissions.contains(key))
                .cloned()
                .collect();
            let removed: Vec<String> = role
                .permissions
                .iter()
                .filter(|key| !permissions.contains(key))
                .cloned()
                .collect();
            write_audit(
                &mut *tx,
                Some(actor.user_id),
                &actor.username,
                "app-role.update",
                Some(&role.name),
                Some(&serde_json::to_string(&serde_json::json!({
                    "name": name,
                    "isActive": is_active,
                    "permissions": permissions
                }))?),
            )
            .await?;
            if !added.is_empty() || !removed.is_empty() {
                write_audit(
                    &mut *tx,
                    Some(actor.user_id),
                    &actor.username,
                    "app-role.permissions",
                    Some(&role.name),
                    Some(&serde_json::to_string(&serde_json::json!({
                        "added": added,
                        "removed": removed
                    }))?),
                )
                .await?;
            }
            tx.commit().await?;
            Ok::<_, Error>(())
        })
    }

    /// Delete a role — refused for SYSTEM roles (the seeded catalogue is the
    /// backbone of every manual) and for roles still held by members:
    /// deleting a held role deletes the permissions of a whole group of
    /// people at once, and an operation that large must not look like a small
    /// button. Both guards run INSIDE the transaction with the row locked, so
    /// a concurrent assignment cannot slip a member in between the count and
    /// the DELETE.
    pub(crate) fn delete_app_role(&self, actor: &Session, id: i64) -> Result<()> {
        self.ensure_permission(actor, access::ROLES_MANAGE)?;
        let mut connection = self.lock();
        self.ensure_connected(&mut connection)?;
        self.block_on(async {
            let mut tx = connection.begin().await?;
            verify_session_on(&mut *tx, actor).await?;
            let org = first_org_id(&mut *tx).await?;
            let row = sqlx_core::query::query(
                "SELECT name::text, is_system FROM app_role WHERE id = $1 FOR UPDATE",
            )
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?;
            let Some(row) = row else {
                return Err(Error::Message("Role not found.".into()));
            };
            let name: String = row.try_get(0)?;
            let is_system: bool = row.try_get(1)?;
            if is_system {
                return Err(Error::Message(
                    "System roles cannot be deleted. Deactivate the role instead.".into(),
                ));
            }
            let holders: i64 =
                sqlx_core::query::query("SELECT count(*) FROM project_member WHERE role_id = $1")
                    .bind(id)
                    .fetch_one(&mut *tx)
                    .await?
                    .try_get(0)?;
            if holders > 0 {
                return Err(Error::Message(format!(
                    "The role is held by {holders} member(s) — remove every holder before deleting it."
                )));
            }
            // app_role_permission rows go with it (ON DELETE CASCADE).
            sqlx_core::query::query("DELETE FROM app_role WHERE id = $1")
                .bind(id)
                .execute(&mut *tx)
                .await?;
            write_app_audit(&mut *tx, org, "app_role", &id.to_string(), "delete (panel)").await?;
            write_audit(
                &mut *tx,
                Some(actor.user_id),
                &actor.username,
                "app-role.delete",
                Some(&name),
                None,
            )
            .await?;
            tx.commit().await?;
            Ok::<_, Error>(())
        })
    }
}
