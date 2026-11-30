//! The workspace half of the PostgreSQL backend: the tables of the OPERATING
//! app (projects, project roles, members, app accounts, their sessions and the
//! app-side audit trail) as the Members / Roles / Accounts / Sessions pages
//! read and write them.
//!
//! <para>This file is included from `postgres.rs` (`#[path] mod workspace`) and
//! continues the same `impl PgAdminStore`. Through `use super::*` it reaches
//! the parent's private helpers (`verify_session_on`, `write_audit`,
//! `duplicate_username_error`, `hash_password`, `block_on`, ...) instead of
//! copying them; the DTOs are the shared projections of `core::workspace`,
//! which the .NET panel's `WorkspaceRepository` fills with the same queries.</para>
//!
//! <para>Four invariants hold for every method here:</para>
//!
//! * **Permission gate first** — `ensure_permission` runs before any business
//!   IO: members.manage for the members screens and pickers, roles.manage for
//!   the role catalogue, users.manage for accounts / live sessions / reset /
//!   unlock / revoke-all, sessions.view for revoking ONE session, audit.view
//!   for the app audit. `change_own_password` is the one deliberate exception —
//!   it only verifies the session itself (everybody may change their own
//!   password), and even that verification happens before the stored hash is
//!   read so a forged Session struct cannot use the method as a password
//!   oracle.
//! * **Org fence** — the manager manages the FIRST org (`org ORDER BY id
//!   LIMIT 1`), and every target is looked up WITH that org id before use. A
//!   cross-org, missing or deleted row reads as a plain NotFound instead of
//!   leaking its existence, and a `project_member` row can only ever connect a
//!   user and a project that share the manager's org (the same fence the
//!   0021 composite foreign keys enforce at the storage layer).
//! * **Two audit trails, one transaction** — every write records BOTH the
//!   panel's own `admin_audit_log` (actor = the admin_user making the change)
//!   AND an app-side `audit_log` row with `actor_id = NULL`, because that
//!   column references app_user: an admin id would fail the foreign key or —
//!   worse — pin the change on an unrelated app user whose id happens to
//!   match. Passwords and token hashes never reach either trail.
//! * **Expensive work outside the lock** — PBKDF2 (600k iterations, the same
//!   count WMS.Server stores) runs BEFORE the store's single connection is
//!   taken, mirroring `create_admin` in the parent file.

use super::super::workspace::{
    AppRoleLite, AppRoleRecord, AppUser, AppUserLite, AppUserUpdateOutcome, Membership,
    OperatorSession, ProjectLite, UserProject, WorkspaceAudit, WorkspaceAuditPage,
    known_permissions, sanitized_display_name, sanitized_role_name,
};
use super::*;
use wms_core::security::{AppRole, can_weaken, role_slug, validate_password};

/// Maximum page size of `workspace_audit`. A client asking for more gets 200 —
/// a projection for a paged table, not a bulk export.
const AUDIT_MAX_PAGE_SIZE: u32 = 200;

#[allow(clippy::explicit_auto_deref)]
impl PgAdminStore {
    // ------------------------------------------------------------- members —

    /// Projects of the manager's org with their member counts — the gate list
    /// of the Members page. Deleted projects stay invisible: a deleted project
    /// cannot receive new members and its old ones are historical.
    pub(crate) fn list_projects(&self, actor: &Session) -> Result<Vec<ProjectLite>> {
        self.ensure_permission(actor, access::MEMBERS_MANAGE)?;
        let mut connection = self.lock();
        self.ensure_connected(&mut connection)?;
        let rows = self.block_on(async {
            let org = first_org_id(&mut *connection).await?;
            let rows = sqlx_core::query::query(
                "SELECT p.id, p.code::text, p.name,
                        (SELECT count(*) FROM project_member pm WHERE pm.project_id = p.id) AS members
                 FROM project p
                 WHERE p.deleted_at IS NULL AND p.org_id = $1
                 ORDER BY p.code",
            )
            .bind(org)
            .fetch_all(&mut *connection)
            .await?;
            Ok::<_, Error>(rows)
        })?;
        rows.iter()
            .map(|row| {
                Ok(ProjectLite {
                    id: row.try_get(0)?,
                    code: row.try_get(1)?,
                    name: row.try_get(2)?,
                    member_count: row.try_get(3)?,
                })
            })
            .collect()
    }

    /// Who holds which role at one project. The project is fenced first so a
    /// foreign id reads as NotFound rather than an empty list that looks like
    /// "nobody is a member".
    pub(crate) fn members_of(&self, actor: &Session, project_id: i64) -> Result<Vec<Membership>> {
        self.ensure_permission(actor, access::MEMBERS_MANAGE)?;
        let mut connection = self.lock();
        self.ensure_connected(&mut connection)?;
        let rows = self.block_on(async {
            let org = first_org_id(&mut *connection).await?;
            org_project(&mut *connection, org, project_id)
                .await?
                .ok_or(Error::Message("Project not found.".into()))?;
            let rows = sqlx_core::query::query(
                "SELECT pm.user_id, u.username::text, u.display_name,
                        r.id AS role_id, r.name::text AS role_name, pm.created_at
                 FROM project_member pm
                 JOIN app_user u ON u.id = pm.user_id
                 JOIN app_role r ON r.id = pm.role_id
                 WHERE pm.project_id = $1
                 ORDER BY u.username",
            )
            .bind(project_id)
            .fetch_all(&mut *connection)
            .await?;
            Ok::<_, Error>(rows)
        })?;
        rows.iter()
            .map(|row| {
                Ok(Membership {
                    user_id: row.try_get(0)?,
                    username: row.try_get(1)?,
                    display_name: row.try_get(2)?,
                    role_id: row.try_get(3)?,
                    role_name: row.try_get(4)?,
                    created_at: row.try_get(5)?,
                })
            })
            .collect()
    }

    /// The projects one account belongs to. The USER is fenced first: a
    /// foreign account id must read as NotFound, not as "member of nothing".
    pub(crate) fn projects_of_user(
        &self,
        actor: &Session,
        user_id: i64,
    ) -> Result<Vec<UserProject>> {
        self.ensure_permission(actor, access::MEMBERS_MANAGE)?;
        let mut connection = self.lock();
        self.ensure_connected(&mut connection)?;
        let rows = self.block_on(async {
            let org = first_org_id(&mut *connection).await?;
            org_user(&mut *connection, org, user_id)
                .await?
                .ok_or(Error::Message("Account not found.".into()))?;
            let rows = sqlx_core::query::query(
                "SELECT p.id, p.code::text, p.name, r.id AS role_id, r.name::text AS role_name
                 FROM project_member pm
                 JOIN project p ON p.id = pm.project_id
                 JOIN app_role r ON r.id = pm.role_id
                 WHERE pm.user_id = $1 AND p.deleted_at IS NULL
                 ORDER BY p.code",
            )
            .bind(user_id)
            .fetch_all(&mut *connection)
            .await?;
            Ok::<_, Error>(rows)
        })?;
        rows.iter()
            .map(|row| {
                Ok(UserProject {
                    project_id: row.try_get(0)?,
                    code: row.try_get(1)?,
                    name: row.try_get(2)?,
                    role_id: row.try_get(3)?,
                    role_name: row.try_get(4)?,
                })
            })
            .collect()
    }

    /// The account picker of the Members page: id, username, display name,
    /// active flag — and nothing else. Lockout counters and last-login stamps
    /// belong to the accounts screen (users.manage); a holder of
    /// members.manage must not read them just to fill a picker.
    pub(crate) fn assignable_users(&self, actor: &Session) -> Result<Vec<AppUserLite>> {
        self.ensure_permission(actor, access::MEMBERS_MANAGE)?;
        let mut connection = self.lock();
        self.ensure_connected(&mut connection)?;
        let rows = self.block_on(async {
            let org = first_org_id(&mut *connection).await?;
            let rows = sqlx_core::query::query(
                "SELECT u.id, u.username::text, u.display_name, u.is_active
                 FROM app_user u
                 WHERE u.org_id = $1
                 ORDER BY u.username",
            )
            .bind(org)
            .fetch_all(&mut *connection)
            .await?;
            Ok::<_, Error>(rows)
        })?;
        rows.iter()
            .map(|row| {
                Ok(AppUserLite {
                    id: row.try_get(0)?,
                    username: row.try_get(1)?,
                    display_name: row.try_get(2)?,
                    is_active: row.try_get(3)?,
                })
            })
            .collect()
    }

    /// The role picker of the Members page: ACTIVE roles only. A deactivated
    /// role grants nothing — offering it in the picker would let the operator
    /// produce an assignment the server refuses on every request.
    pub(crate) fn assignable_roles(&self, actor: &Session) -> Result<Vec<AppRoleLite>> {
        self.ensure_permission(actor, access::MEMBERS_MANAGE)?;
        let mut connection = self.lock();
        self.ensure_connected(&mut connection)?;
        let rows = self.block_on(async {
            let rows = sqlx_core::query::query(
                "SELECT r.id, r.name::text, r.is_active FROM app_role r
                 WHERE r.is_active
                 ORDER BY r.name",
            )
            .fetch_all(&mut *connection)
            .await?;
            Ok::<_, Error>(rows)
        })?;
        rows.iter()
            .map(|row| {
                Ok(AppRoleLite {
                    id: row.try_get(0)?,
                    name: row.try_get(1)?,
                    is_active: row.try_get(2)?,
                })
            })
            .collect()
    }

    /// Assign (or MOVE) one membership. Moving is a REPLACE on the
    /// (user, project) key, not a second row: one person holds exactly one
    /// role at one project. Both ends are fenced to the manager's org BEFORE
    /// the grant, and the role must be active — assigning a deactivated role
    /// would look like a successful grant while WMS.Server refuses every
    /// request the person makes.
    pub(crate) fn upsert_membership(
        &self,
        actor: &Session,
        user_id: i64,
        project_id: i64,
        role_id: i64,
    ) -> Result<()> {
        self.ensure_permission(actor, access::MEMBERS_MANAGE)?;
        let mut connection = self.lock();
        self.ensure_connected(&mut connection)?;
        self.block_on(async {
            let mut tx = connection.begin().await?;
            verify_session_on(&mut *tx, actor).await?;
            let org = first_org_id(&mut *tx).await?;
            // Org fence BEFORE the grant: user and project must both live in
            // the manager's org (which also makes u.org_id = p.org_id hold).
            // The fence doubles as the existence check: a foreign or missing
            // account both read as "Account not found." and nothing else.
            org_user(&mut *tx, org, user_id)
                .await?
                .ok_or(Error::Message("Account not found.".into()))?;
            let project_code = org_project(&mut *tx, org, project_id)
                .await?
                .ok_or(Error::Message("Project not found.".into()))?;
            let role = find_app_role(&mut *tx, role_id)
                .await?
                .ok_or(Error::Message("Role not found.".into()))?;
            if !role.is_active {
                return Err(Error::Message(format!(
                    "The role '{}' is inactive — activate it on the Roles page before assigning it.",
                    role.name
                )));
            }
            sqlx_core::query::query(
                "INSERT INTO project_member (org_id, user_id, project_id, role_id, created_by)
                 VALUES ($1, $2, $3, $4, NULL)
                 ON CONFLICT (user_id, project_id)
                 DO UPDATE SET role_id = EXCLUDED.role_id, updated_at = now(),
                               updated_by = EXCLUDED.created_by,
                               version = project_member.version + 1",
            )
            .bind(org)
            .bind(user_id)
            .bind(project_id)
            .bind(role_id)
            .execute(&mut *tx)
            .await?;
            write_app_audit(
                &mut *tx,
                org,
                "project_member",
                &format!("{project_id}:{user_id}"),
                "assign (panel)",
            )
            .await?;
            // created_by/updated_by stay NULL: those columns reference
            // app_user and this actor is an admin_user — a different table,
            // a different id space.
            write_audit(
                &mut *tx,
                Some(actor.user_id),
                &actor.username,
                "member.assign",
                Some(&format!("{project_code}:{user_id}")),
                Some(&format!("role={}", role.name)),
            )
            .await?;
            tx.commit().await?;
            Ok::<_, Error>(())
        })
    }

    /// Remove a membership. The DELETE is idempotent (the panel's version
    /// matches nothing when the row is already gone) but the PROJECT is still
    /// fenced, so the operation cannot be used to probe foreign ids.
    pub(crate) fn remove_membership(
        &self,
        actor: &Session,
        user_id: i64,
        project_id: i64,
    ) -> Result<()> {
        self.ensure_permission(actor, access::MEMBERS_MANAGE)?;
        let mut connection = self.lock();
        self.ensure_connected(&mut connection)?;
        self.block_on(async {
            let mut tx = connection.begin().await?;
            verify_session_on(&mut *tx, actor).await?;
            let org = first_org_id(&mut *tx).await?;
            let project_code = org_project(&mut *tx, org, project_id)
                .await?
                .ok_or(Error::Message("Project not found.".into()))?;
            sqlx_core::query::query(
                "DELETE FROM project_member WHERE user_id = $1 AND project_id = $2",
            )
            .bind(user_id)
            .bind(project_id)
            .execute(&mut *tx)
            .await?;
            write_app_audit(
                &mut *tx,
                org,
                "project_member",
                &format!("{project_id}:{user_id}"),
                "remove (panel)",
            )
            .await?;
            write_audit(
                &mut *tx,
                Some(actor.user_id),
                &actor.username,
                "member.remove",
                Some(&format!("{project_code}:{user_id}")),
                None,
            )
            .await?;
            tx.commit().await?;
            Ok::<_, Error>(())
        })
    }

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

    // --------------------------------------------------------------- audit —

    /// The app's own audit trail, paged. `entity` filters exact,
    /// `query` matches action and entity id case-insensitively — the same
    /// shape the panel's query page sends. Newest first, id as the
    /// tie-breaker so same-timestamp rows keep a stable order.
    pub(crate) fn workspace_audit(
        &self,
        actor: &Session,
        entity: Option<&str>,
        query: Option<&str>,
        page: u32,
        page_size: u32,
    ) -> Result<WorkspaceAuditPage> {
        self.ensure_permission(actor, access::AUDIT_VIEW)?;
        // Clamp before arithmetic: page 0 or a 4-billion page size must not
        // reach the OFFSET expression.
        let page = page.max(1);
        let page_size = page_size.clamp(1, AUDIT_MAX_PAGE_SIZE);
        let limit = i64::from(page_size);
        let offset = i64::from(page - 1) * i64::from(page_size);

        // Collect the OPTIONAL filters first; the org clause is always the
        // first parameter, and every later placeholder takes its number from
        // the filters that actually exist. The WHERE clause and full SQL text
        // are assembled INSIDE the connection context — a query bound before
        // its SQL text is final would read a string it no longer points at.
        let entity_filter = entity.map(str::trim).filter(|value| !value.is_empty());
        let query_filter = query.map(str::trim).filter(|value| !value.is_empty());

        let mut connection = self.lock();
        self.ensure_connected(&mut connection)?;
        self.block_on(async {
            let org = first_org_id(&mut *connection).await?;
            // audit_log rows carry org_id — without this clause the page
            // would list other orgs' history on a multi-org server.
            let mut where_sql = String::from("a.org_id = $1");
            let mut next_index = 2usize;
            if entity_filter.is_some() {
                where_sql.push_str(&format!(" AND a.entity = ${next_index}"));
                next_index += 1;
            }
            if query_filter.is_some() {
                where_sql.push_str(&format!(
                    " AND (a.action ILIKE ${next_index} OR a.entity_id::text ILIKE ${next_index})"
                ));
                next_index += 1;
            }
            let limit_index = next_index;
            let offset_index = next_index + 1;
            let count_sql = format!("SELECT count(*) FROM audit_log a WHERE {where_sql}");
            let list_sql = format!(
                "SELECT a.id, a.entity, a.entity_id::text, a.action, u.username::text, a.created_at
                 FROM audit_log a
                 LEFT JOIN app_user u ON u.id = a.actor_id
                 WHERE {where_sql}
                 ORDER BY a.created_at DESC, a.id DESC
                 LIMIT ${limit_index} OFFSET ${offset_index}"
            );
            // Option<&str> is Copy: each bind borrows the filter text for the
            // statement it prepares, and none of them outlives this block.
            // The free-text filter becomes a %wrapped% ILIKE pattern — exact
            // match would never hit "password-reset (panel)".
            let mut count_query = sqlx_core::query::query(&count_sql).bind(org);
            if let Some(entity) = entity_filter {
                count_query = count_query.bind(entity);
            }
            if let Some(query) = &query_filter {
                count_query = count_query.bind(format!("%{query}%"));
            }
            let total: i64 = count_query.fetch_one(&mut *connection).await?.try_get(0)?;
            let mut list_query = sqlx_core::query::query(&list_sql).bind(org);
            if let Some(entity) = entity_filter {
                list_query = list_query.bind(entity);
            }
            if let Some(query) = &query_filter {
                list_query = list_query.bind(format!("%{query}%"));
            }
            let rows = list_query
                .bind(limit)
                .bind(offset)
                .fetch_all(&mut *connection)
                .await?;
            let items = rows
                .iter()
                .map(|row| {
                    Ok(WorkspaceAudit {
                        id: row.try_get(0)?,
                        entity: row.try_get(1)?,
                        entity_id: row.try_get::<Option<String>, _>(2)?.unwrap_or_default(),
                        action: row.try_get(3)?,
                        actor_name: row.try_get(4)?,
                        created_at: row.try_get(5)?,
                    })
                })
                .collect::<Result<Vec<WorkspaceAudit>>>()?;
            Ok::<_, Error>(WorkspaceAuditPage {
                items,
                page,
                page_size,
                total,
            })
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

// ------------------------------------------------------------------ helpers

/// One app-side audit row: actor_id stays NULL (the column references
/// app_user; this actor is an admin_user and must not borrow an app id), and
/// the diff column holds the empty object the server's repositories write.
async fn write_app_audit<'e, E>(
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
async fn first_org_id<'e, E>(executor: E) -> Result<i64>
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
async fn org_user<'e, E>(executor: E, org_id: i64, user_id: i64) -> Result<Option<String>>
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
async fn org_user_for_update<'e, E>(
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
async fn org_project<'e, E>(executor: E, org_id: i64, project_id: i64) -> Result<Option<String>>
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
async fn find_app_role<'e, E>(executor: E, role_id: i64) -> Result<Option<AppRoleRow>>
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
struct AppRoleRow {
    name: String,
    is_active: bool,
    permissions: Vec<String>,
}

fn map_app_role(row: &PgRow) -> Result<AppRoleRecord> {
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

fn map_app_user(row: &PgRow) -> Result<AppUser> {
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
async fn role_name_taken<'e, E>(executor: E, name: &str, except_id: Option<i64>) -> Result<bool>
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
async fn role_key_taken<'e, E>(executor: E, key: &str) -> Result<bool>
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
fn duplicate_role_name_error(error: sqlx_core::error::Error, name: &str) -> Error {
    if let sqlx_core::error::Error::Database(database) = &error {
        if database.code().as_deref() == Some("23505") {
            return Error::Message(format!(
                "A role named '{name}' already exists (names ignore letter case)."
            ));
        }
    }
    Error::from(error)
}

#[cfg(test)]
mod tests {
    use super::*;

    // ------------------------------------------------------- integration ---
    // Gated by WMS_TEST_CONNECTION, the same variable every other PostgreSQL
    // test in this repository uses. The scratch database gets BOTH halves of
    // the schema: the panel tables via `migrate()` (embedded
    // db/migrations-admin) and the operating app's tables via the REAL server
    // migrations below — not a hand-written miniature that would drift from
    // what WMS.Server actually runs. Everything is dropped again on the way
    // out, success or assertion failure alike.

    const SERVER_MIGRATION_0001: &str = include_str!("../../../../db/migrations/0001_initial.sql");
    const SERVER_MIGRATION_0002: &str = include_str!("../../../../db/migrations/0002_auth.sql");
    const SERVER_MIGRATION_0006: &str =
        include_str!("../../../../db/migrations/0006_project_roles.sql");
    const SERVER_MIGRATION_0021: &str =
        include_str!("../../../../db/migrations/0021_org_boundary.sql");

    /// A test password that satisfies every validator on the path (8-256
    /// chars). Hashes are produced by the PRODUCTION methods (600k
    /// iterations); only the panel-side fixture accounts reuse the parent
    /// file's test-iteration shortcut.
    const PASSWORD_A: &str = "Matkhau1@";
    const PASSWORD_B: &str = "Matkhau2@";
    const PASSWORD_C: &str = "Matkhau3@x";

    #[test]
    fn postgres_workspace_round_trip() {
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
            "wms_manager_test_w{}",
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
        let db = PgAdminStore::connect(&scratch_url).expect("connect to scratch database");
        let reader = PgAdminStore::connect(&scratch_url).expect("connect for raw reads");

        // -- schema: panel tables, then the operating app's real migrations --
        db.migrate().expect("panel migrations apply");
        run_raw(&reader, SERVER_MIGRATION_0001);
        run_raw(&reader, SERVER_MIGRATION_0002);
        run_raw(&reader, SERVER_MIGRATION_0006);
        run_raw(&reader, SERVER_MIGRATION_0021);

        // -- fixtures: two orgs to prove the fence, projects, role ids -------
        let org = scratch_scalar(
            &reader,
            "INSERT INTO org (code, name) VALUES ('wmstest-org', 'Workspace Test Org') RETURNING id",
        );
        let org_foreign = scratch_scalar(
            &reader,
            "INSERT INTO org (code, name) VALUES ('wmstest-other', 'Foreign Org') RETURNING id",
        );
        let project_a = scratch_scalar_bound(
            &reader,
            "INSERT INTO project (org_id, code, name) VALUES ($1, 'WMST-A', 'Project A') RETURNING id",
            org,
        );
        let project_b = scratch_scalar_bound(
            &reader,
            "INSERT INTO project (org_id, code, name) VALUES ($1, 'WMST-B', 'Project B') RETURNING id",
            org,
        );
        let project_foreign = scratch_scalar_bound(
            &reader,
            "INSERT INTO project (org_id, code, name)
             VALUES ($1, 'WMST-FOREIGN', 'Foreign Project') RETURNING id",
            org_foreign,
        );
        let foreign_user = scratch_scalar_bound(
            &reader,
            "INSERT INTO app_user (org_id, username, display_name, role)
             VALUES ($1, 'wmsmgr_foreign_user', 'Foreign User', 'Operator') RETURNING id",
            org_foreign,
        );
        // An active Admin of ANOTHER org: the last-admin guard must NOT count
        // it, or one foreign row would unlock demotion of the org's last one.
        let _foreign_admin = scratch_scalar_bound(
            &reader,
            "INSERT INTO app_user (org_id, username, display_name, role)
             VALUES ($1, 'wmsmgr_foreign_admin', 'Foreign Admin', 'Admin') RETURNING id",
            org_foreign,
        );
        let viewer_role = role_id_by_key(&reader, "viewer");
        let engineer_role = role_id_by_key(&reader, "engineer");

        // -- admin actor ------------------------------------------------------
        db.create_first_superadmin("WmsMgrWsAdmin", PASSWORD_A, "Workspace Admin")
            .expect("first superadmin");
        let authenticated = db
            .authenticate(&SignInRequest {
                username: "WmsMgrWsAdmin".into(),
                password: PASSWORD_A.into(),
                remember: false,
            })
            .expect("sign in");
        let session = authenticated.session.clone();
        let first_token = authenticated.token;

        // -- members: lists start empty of the manager's org ------------------
        let projects = db.list_projects(&session).unwrap();
        assert_eq!(
            projects.iter().map(|p| p.code.as_str()).collect::<Vec<_>>(),
            ["WMST-A", "WMST-B"],
            "only the manager's org, ordered by code"
        );
        assert!(projects.iter().all(|p| p.member_count == 0));
        assert!(db.assignable_users(&session).unwrap().is_empty());
        let roles_lite = db.assignable_roles(&session).unwrap();
        assert_eq!(roles_lite.len(), 6, "the six seeded system roles");
        assert!(roles_lite.iter().all(|role| role.is_active));

        // -- accounts ---------------------------------------------------------
        let user_a = db
            .create_app_user(
                &session,
                "wmsmgr_user_a",
                "User A",
                AppRole::Operator,
                PASSWORD_A,
            )
            .unwrap();
        let admin1 = db
            .create_app_user(
                &session,
                "wmsmgr_admin_one",
                "Admin One",
                AppRole::Admin,
                PASSWORD_A,
            )
            .unwrap();
        let admin2 = db
            .create_app_user(
                &session,
                "wmsmgr_admin_two",
                "Admin Two",
                AppRole::Admin,
                PASSWORD_A,
            )
            .unwrap();
        let operator_user = db
            .create_app_user(
                &session,
                "wmsmgr_user_op",
                "Operator User",
                AppRole::Operator,
                PASSWORD_A,
            )
            .unwrap();
        assert!(
            db.create_app_user(
                &session,
                "wmsmgr_foreign_user",
                "Foreign Impersonator",
                AppRole::Operator,
                PASSWORD_A
            )
            .is_err(),
            "a username is unique system-wide, even across orgs"
        );
        let duplicate = db
            .create_app_user(
                &session,
                "WMSMGR_USER_A",
                "Dup",
                AppRole::Operator,
                PASSWORD_A,
            )
            .expect_err("citext duplicate must be refused");
        assert!(
            duplicate.to_string().contains("already exists"),
            "duplicate username maps to a clear message: {duplicate}"
        );
        assert!(
            db.create_app_user(
                &session,
                "wmsmgr_short",
                "Short",
                AppRole::Operator,
                "short"
            )
            .is_err(),
            "password policy applies to app accounts too"
        );

        let users = db.list_app_users(&session).unwrap();
        assert_eq!(users.len(), 4, "the foreign org's accounts stay invisible");
        assert!(
            users
                .iter()
                .all(|user| user.username != "wmsmgr_foreign_user"
                    && user.username != "wmsmgr_foreign_admin")
        );
        assert!(users.iter().all(|user| user.project_codes.is_empty()));
        let pickers = db.assignable_users(&session).unwrap();
        assert_eq!(pickers.len(), 4, "picker sees the same org scope");

        // -- memberships: assign, MOVE (not duplicate), remove ----------------
        db.upsert_membership(&session, user_a, project_a, viewer_role)
            .unwrap();
        let members = db.members_of(&session, project_a).unwrap();
        assert_eq!(members.len(), 1);
        assert_eq!(members[0].user_id, user_a);
        assert_eq!(members[0].role_id, viewer_role);
        assert_eq!(members[0].role_name, "Người xem", "citext name decodes");
        let projects = db.list_projects(&session).unwrap();
        assert_eq!(
            projects
                .iter()
                .find(|p| p.id == project_a)
                .expect("project A listed")
                .member_count,
            1
        );
        // Moving to another role REPLACES the row: one person, one role, one
        // project.
        db.upsert_membership(&session, user_a, project_a, engineer_role)
            .unwrap();
        let members = db.members_of(&session, project_a).unwrap();
        assert_eq!(members.len(), 1, "the move did not duplicate the row");
        assert_eq!(members[0].role_id, engineer_role);
        let user_projects = db.projects_of_user(&session, user_a).unwrap();
        assert_eq!(user_projects.len(), 1);
        assert_eq!(user_projects[0].project_id, project_a);
        assert_eq!(user_projects[0].code, "WMST-A");
        let users = db.list_app_users(&session).unwrap();
        assert_eq!(
            users
                .iter()
                .find(|user| user.id == user_a)
                .expect("user A listed")
                .project_codes,
            ["WMST-A"],
            "the account row aggregates its project codes"
        );

        db.remove_membership(&session, user_a, project_a).unwrap();
        assert!(db.members_of(&session, project_a).unwrap().is_empty());
        db.remove_membership(&session, user_a, project_a)
            .expect("removing an absent membership stays idempotent");

        // -- org fence on every membership target -----------------------------
        let fence_user = db
            .upsert_membership(&session, foreign_user, project_a, viewer_role)
            .expect_err("a foreign account cannot join a local project");
        assert!(
            fence_user.to_string().contains("Account not found"),
            "{fence_user}"
        );
        let fence_project = db
            .upsert_membership(&session, user_a, project_foreign, viewer_role)
            .expect_err("a local account cannot join a foreign project");
        assert!(
            fence_project.to_string().contains("Project not found"),
            "{fence_project}"
        );
        let fence_missing_role = db
            .upsert_membership(&session, user_a, project_a, 99_999_999)
            .expect_err("an unknown role is refused");
        assert!(
            fence_missing_role.to_string().contains("Role not found"),
            "{fence_missing_role}"
        );
        let fence_members = db
            .members_of(&session, project_foreign)
            .expect_err("a foreign project's members are not readable");
        assert!(
            fence_members.to_string().contains("Project not found"),
            "{fence_members}"
        );
        let fence_projects = db
            .projects_of_user(&session, foreign_user)
            .expect_err("a foreign account's projects are not readable");
        assert!(
            fence_projects.to_string().contains("Account not found"),
            "{fence_projects}"
        );

        // -- roles: slug, unknown keys, duplicate names -----------------------
        let custom = db
            .create_app_role(
                &session,
                "Kỹ thuật NDE",
                "QC engineers",
                &[
                    "quality.view".into(),
                    "invented.key".into(),
                    "quality.view".into(),
                ],
            )
            .unwrap();
        let record = find_role_record(&db.list_app_roles(&session, true).unwrap(), custom);
        assert_eq!(
            record.key, "ky-thuat-nde",
            "Vietnamese slug folds like the panel's"
        );
        assert_eq!(
            record.permissions,
            ["quality.view"],
            "unknown keys are filtered, duplicates removed"
        );
        assert!(!record.is_system);
        assert_eq!(record.member_count, 0);

        // The dev cluster uses C collation: citext folds ASCII case but does
        // not promise Unicode case folding for Vietnamese diacritics. Keep the
        // Vietnamese letters identical and vary only ASCII case.
        let duplicate = db
            .create_app_role(&session, "kỹ thuật nde", "", &[])
            .expect_err("the name check is case-insensitive");
        assert!(
            duplicate.to_string().contains("already exists"),
            "{duplicate}"
        );
        // Same slug, different name: the KEY gets the -2 suffix, the name
        // stands.
        let custom2 = db
            .create_app_role(&session, "Kỹ thuật  NDE", "", &[])
            .unwrap();
        let record2 = find_role_record(&db.list_app_roles(&session, true).unwrap(), custom2);
        assert_eq!(
            record2.key, "ky-thuat-nde-2",
            "key collisions get a numeric suffix"
        );

        // -- roles: atomic update + permission delta --------------------------
        db.update_app_role(
            &session,
            custom,
            "Kỹ thuật QC",
            "revised",
            false,
            &[
                "quality.approve".into(),
                "quality.view".into(),
                "invented.x".into(),
            ],
        )
        .unwrap();
        let record = find_role_record(&db.list_app_roles(&session, true).unwrap(), custom);
        assert_eq!(record.name, "Kỹ thuật QC");
        assert_eq!(record.description, "revised");
        assert!(!record.is_active);
        assert_eq!(
            record.permissions,
            ["quality.approve", "quality.view"],
            "sorted, deduplicated, unknown filtered"
        );
        assert!(
            !db.assignable_roles(&session)
                .unwrap()
                .iter()
                .any(|role| role.id == custom),
            "a deactivated role leaves the picker"
        );
        assert!(
            !db.list_app_roles(&session, false)
                .unwrap()
                .iter()
                .any(|role| role.id == custom),
            "include_inactive=false hides it"
        );
        assert!(
            db.list_app_roles(&session, true)
                .unwrap()
                .iter()
                .any(|role| role.id == custom)
        );

        // -- roles: delete guards ---------------------------------------------
        let system_delete = db
            .delete_app_role(&session, viewer_role)
            .expect_err("a seeded system role is not deletable");
        assert!(
            system_delete
                .to_string()
                .contains("System roles cannot be deleted"),
            "{system_delete}"
        );
        // An INACTIVE role cannot be assigned — the fence the picker implies.
        let inactive_assign = db
            .upsert_membership(&session, user_a, project_b, custom)
            .expect_err("assigning a deactivated role is refused");
        assert!(
            inactive_assign.to_string().contains("inactive"),
            "{inactive_assign}"
        );
        db.update_app_role(
            &session,
            custom,
            "Kỹ thuật QC",
            "revised",
            true,
            &["quality.view".into()],
        )
        .unwrap();
        db.upsert_membership(&session, user_a, project_b, custom)
            .unwrap();
        let in_use = db
            .delete_app_role(&session, custom)
            .expect_err("a held role is not deletable");
        assert!(in_use.to_string().contains("held by 1 member"), "{in_use}");
        db.remove_membership(&session, user_a, project_b).unwrap();
        db.delete_app_role(&session, custom).unwrap();
        assert!(
            !db.list_app_roles(&session, true)
                .unwrap()
                .iter()
                .any(|role| role.id == custom)
        );
        // A clean deletion of the never-used second role.
        db.delete_app_role(&session, custom2).unwrap();

        // -- permission fence: members.manage only ----------------------------
        let helper = db
            .create_admin(&session, "WmsMgrWsHelper", PASSWORD_A, "Helper", false)
            .unwrap();
        let helper_role = scratch_scalar(
            &reader,
            "INSERT INTO admin_role (name, description) VALUES ('WsMembersOnly', '') RETURNING id",
        );
        run_raw(
            &reader,
            &format!(
                "INSERT INTO admin_role_permission (role_id, permission_key)
                 VALUES ({helper_role}, 'members.manage')"
            ),
        );
        run_raw(
            &reader,
            &format!(
                "INSERT INTO admin_user_role (user_id, role_id) VALUES ({helper}, {helper_role})"
            ),
        );
        let helper_session = db
            .authenticate(&SignInRequest {
                username: "WmsMgrWsHelper".into(),
                password: PASSWORD_A.into(),
                remember: false,
            })
            .expect("helper signs in")
            .session;
        assert!(db.list_projects(&helper_session).is_ok());
        db.upsert_membership(&helper_session, operator_user, project_a, viewer_role)
            .expect("members.manage covers the assignment");
        db.remove_membership(&helper_session, operator_user, project_a)
            .unwrap();
        let missing = db
            .list_app_roles(&helper_session, true)
            .expect_err("roles.manage was never granted");
        assert!(
            missing
                .to_string()
                .contains("Missing permission: roles.manage"),
            "{missing}"
        );
        let missing = db
            .create_app_user(
                &helper_session,
                "wmsmgr_ghost",
                "Ghost",
                AppRole::Operator,
                PASSWORD_A,
            )
            .expect_err("users.manage was never granted");
        assert!(
            missing
                .to_string()
                .contains("Missing permission: users.manage"),
            "{missing}"
        );
        let missing = db
            .live_app_sessions(&helper_session, None)
            .expect_err("live sessions sit behind users.manage");
        assert!(
            missing
                .to_string()
                .contains("Missing permission: users.manage"),
            "{missing}"
        );
        let missing = db
            .revoke_app_session(&helper_session, 1)
            .expect_err("single-session revoke sits behind sessions.view");
        assert!(
            missing
                .to_string()
                .contains("Missing permission: sessions.view"),
            "{missing}"
        );
        let missing = db
            .workspace_audit(&helper_session, None, None, 1, 10)
            .expect_err("the app audit sits behind audit.view");
        assert!(
            missing
                .to_string()
                .contains("Missing permission: audit.view"),
            "{missing}"
        );
        let missing = db
            .set_app_user_password(&helper_session, user_a, PASSWORD_B)
            .expect_err("password reset sits behind users.manage");
        assert!(
            missing
                .to_string()
                .contains("Missing permission: users.manage"),
            "{missing}"
        );
        // No permission needed — but a wrong current password is refused, and
        // a forged session never even reaches the hash comparison.
        let wrong = db
            .change_own_password(&helper_session, "definitely-wrong", PASSWORD_B)
            .expect_err("the current password must match");
        assert!(
            wrong.to_string().contains("current password is incorrect"),
            "{wrong}"
        );
        let forged = Session {
            id: 987_654,
            user_id: helper,
            username: "WmsMgrWsHelper".into(),
            is_superadmin: false,
            expires_at: Utc::now() + chrono::Duration::hours(1),
        };
        assert!(
            db.list_projects(&forged).is_err(),
            "a forged session is refused"
        );

        // -- last active Admin guard (org-scoped) ------------------------------
        assert_eq!(
            db.update_app_user(&session, admin1, "Admin One", AppRole::Operator, true)
                .unwrap(),
            AppUserUpdateOutcome::Updated,
            "two active Admins: one may step down"
        );
        assert_eq!(
            db.update_app_user(&session, admin2, "Admin Two", AppRole::Operator, true)
                .unwrap(),
            AppUserUpdateOutcome::WouldLockOutAdmins,
            "the foreign org's Admin does NOT count toward the guard"
        );
        assert_eq!(
            db.update_app_user(&session, admin2, "Admin Two", AppRole::Admin, false)
                .unwrap(),
            AppUserUpdateOutcome::WouldLockOutAdmins,
            "deactivating the last active Admin is a weakening too"
        );
        assert_eq!(
            db.update_app_user(&session, admin2, "Admin Two", AppRole::Admin, true)
                .unwrap(),
            AppUserUpdateOutcome::Updated,
            "a pure profile edit never trips the guard"
        );
        assert_eq!(
            db.update_app_user(&session, admin1, "Admin One", AppRole::Admin, true)
                .unwrap(),
            AppUserUpdateOutcome::Updated,
            "promoting back restores the second Admin"
        );
        assert_eq!(
            db.update_app_user(&session, 99_999_999, "Ghost", AppRole::Operator, true)
                .unwrap(),
            AppUserUpdateOutcome::NotFound
        );
        assert_eq!(
            db.update_app_user(
                &session,
                foreign_user,
                "Foreign User",
                AppRole::Operator,
                true
            )
            .unwrap(),
            AppUserUpdateOutcome::NotFound,
            "a foreign account reads as NotFound, never as 'Updated'"
        );

        // -- password reset clears lockout and revokes sessions ----------------
        insert_app_session(&reader, org, user_a, "a1");
        insert_app_session(&reader, org, user_a, "a2");
        assert_eq!(
            db.live_app_sessions(&session, Some(user_a)).unwrap().len(),
            2
        );
        assert_eq!(
            db.live_app_sessions(&session, None).unwrap().len(),
            2,
            "the unfiltered listing covers the org's live sessions"
        );
        assert!(
            db.live_app_sessions(&session, Some(foreign_user)).is_err(),
            "a foreign account's sessions are not listable"
        );
        db.set_app_user_password(&session, user_a, PASSWORD_B)
            .unwrap();
        assert!(
            db.live_app_sessions(&session, Some(user_a))
                .unwrap()
                .is_empty(),
            "a password reset revokes every live session"
        );
        assert_eq!(
            scratch_scalar(
                &reader,
                &format!("SELECT failed_attempts::bigint FROM app_user WHERE id = {user_a}")
            ),
            0
        );
        assert_eq!(
            scratch_scalar(
                &reader,
                &format!(
                    "SELECT count(*) FROM app_user WHERE id = {user_a} AND locked_until IS NULL"
                )
            ),
            1,
            "the reset clears the lockout stamp"
        );
        let not_found = db
            .set_app_user_password(&session, foreign_user, PASSWORD_B)
            .expect_err("a foreign account cannot be reset");
        assert!(
            not_found.to_string().contains("Account not found"),
            "{not_found}"
        );
        assert!(
            db.set_app_user_password(&session, user_a, "short").is_err(),
            "the password policy applies to resets"
        );

        // -- unlock touches ONLY the counter/stamp ------------------------------
        run_raw(
            &reader,
            &format!(
                "UPDATE app_user SET failed_attempts = 3,
                        locked_until = now() + interval '15 minutes'
                 WHERE id = {user_a}"
            ),
        );
        db.unlock_app_user(&session, user_a).unwrap();
        assert_eq!(
            scratch_scalar(
                &reader,
                &format!("SELECT failed_attempts::bigint FROM app_user WHERE id = {user_a}")
            ),
            0
        );
        assert_eq!(
            scratch_scalar(
                &reader,
                &format!(
                    "SELECT count(*) FROM app_user WHERE id = {user_a} AND locked_until IS NULL"
                )
            ),
            1
        );

        // -- deactivation revokes sessions; the guard returns are distinct -----
        insert_app_session(&reader, org, user_a, "a3");
        assert_eq!(
            db.update_app_user(&session, user_a, "User A", AppRole::Operator, false)
                .unwrap(),
            AppUserUpdateOutcome::Updated
        );
        assert!(
            db.live_app_sessions(&session, Some(user_a))
                .unwrap()
                .is_empty(),
            "a deactivated account loses its live sessions"
        );
        assert_eq!(
            db.update_app_user(&session, user_a, "User A", AppRole::Operator, true)
                .unwrap(),
            AppUserUpdateOutcome::Updated,
            "reactivating an Operator is never a weakening"
        );

        // -- single-session revoke is idempotent -------------------------------
        let sid_a4 = insert_app_session(&reader, org, user_a, "a4");
        db.revoke_app_session(&session, sid_a4).unwrap();
        db.revoke_app_session(&session, sid_a4)
            .expect("revoking twice stays a no-op, not an error");
        assert!(
            db.live_app_sessions(&session, Some(user_a))
                .unwrap()
                .is_empty()
        );
        let missing = db
            .revoke_app_session(&session, 99_999_999)
            .expect_err("an unknown session is a clear NotFound");
        assert!(
            missing.to_string().contains("Session not found"),
            "{missing}"
        );

        // -- revoke-all ---------------------------------------------------------
        insert_app_session(&reader, org, user_a, "a5");
        insert_app_session(&reader, org, user_a, "a6");
        db.revoke_all_app_sessions(&session, user_a).unwrap();
        assert!(
            db.live_app_sessions(&session, Some(user_a))
                .unwrap()
                .is_empty()
        );
        let not_found = db
            .revoke_all_app_sessions(&session, foreign_user)
            .expect_err("a foreign account's sessions cannot be revoked");
        assert!(
            not_found.to_string().contains("Account not found"),
            "{not_found}"
        );

        // -- my account: verify, hash, revoke OWN manager sessions --------------
        let second = db
            .authenticate(&SignInRequest {
                username: "WmsMgrWsAdmin".into(),
                password: PASSWORD_A.into(),
                remember: false,
            })
            .expect("a second manager session for the same admin");
        let wrong = db
            .change_own_password(&session, "not-my-password", PASSWORD_C)
            .expect_err("the current password must verify");
        assert!(
            wrong.to_string().contains("current password is incorrect"),
            "{wrong}"
        );
        assert!(
            db.change_own_password(&session, PASSWORD_A, "short")
                .is_err(),
            "the new password follows the same policy"
        );
        db.change_own_password(&session, PASSWORD_A, PASSWORD_C)
            .unwrap();
        assert!(
            db.resume_session(session.id, &first_token).is_err(),
            "the old manager session is revoked"
        );
        assert!(
            db.resume_session(second.session.id, &second.token).is_err(),
            "ALL manager sessions of the account are revoked"
        );
        let reauthenticated = db
            .authenticate(&SignInRequest {
                username: "WmsMgrWsAdmin".into(),
                password: PASSWORD_C.into(),
                remember: false,
            })
            .expect("the new password signs in");
        let fresh_session = reauthenticated.session.clone();

        // -- audit trails -------------------------------------------------------
        assert_eq!(
            scratch_scalar(
                &reader,
                "SELECT count(*) FROM audit_log WHERE actor_id IS NOT NULL"
            ),
            0,
            "every app-side audit row has actor_id NULL — the column references app_user"
        );
        assert!(
            scratch_scalar(
                &reader,
                "SELECT count(*) FROM admin_audit_log WHERE action = 'member.assign'"
            ) >= 1
        );
        assert!(
            scratch_scalar(
                &reader,
                "SELECT count(*) FROM admin_audit_log WHERE action = 'operator.reset-password'"
            ) >= 1
        );
        assert!(
            scratch_scalar(
                &reader,
                "SELECT count(*) FROM admin_audit_log WHERE action = 'password-changed'"
            ) >= 1
        );
        assert_eq!(
            scratch_scalar(
                &reader,
                "SELECT count(*) FROM admin_audit_log WHERE action = 'member.assign' AND actor_id IS NULL"
            ),
            0,
            "the panel trail attributes its rows to the admin user"
        );
        // No secret ever lands in a trail: password hashes and token hashes do
        // not appear in the detail of any row this test produced.
        assert_eq!(
            scratch_scalar(
                &reader,
                "SELECT count(*) FROM audit_log WHERE action ILIKE '%password%' AND diff_json::text ILIKE '%pbkdf2%'"
            ),
            0
        );

        let page1 = db
            .workspace_audit(&fresh_session, None, None, 1, 5)
            .unwrap();
        assert_eq!(page1.items.len(), 5, "the requested page size is honored");
        assert!(page1.total >= 10, "the workspace writes left a real trail");
        assert!(
            page1.items.iter().all(|item| item.actor_name.is_none()),
            "actor_id NULL means no app_user name to join"
        );
        let page2 = db
            .workspace_audit(&fresh_session, None, None, 2, 5)
            .unwrap();
        assert!(!page2.items.is_empty(), "a second page exists");
        assert!(
            page1
                .items
                .iter()
                .all(|first| page2.items.iter().all(|second| first.id != second.id)),
            "pages do not overlap"
        );
        let filtered = db
            .workspace_audit(&fresh_session, Some("app_user"), None, 1, 50)
            .unwrap();
        assert!(filtered.total >= 1);
        assert!(filtered.items.iter().all(|item| item.entity == "app_user"));
        let searched = db
            .workspace_audit(&fresh_session, None, Some("password-reset"), 1, 50)
            .unwrap();
        assert!(searched.total >= 1, "the action search finds the reset");
        assert!(
            searched
                .items
                .iter()
                .all(|item| item.action.contains("password-reset"))
        );
        let entity_search = db
            .workspace_audit(
                &fresh_session,
                Some("project_member"),
                Some(&format!("{project_a}:")),
                1,
                50,
            )
            .unwrap();
        assert!(
            entity_search.total >= 1,
            "entity_id matches too — the assign rows carry project:user ids"
        );
        let empty = db
            .workspace_audit(&fresh_session, None, Some("zzz-no-match"), 1, 50)
            .unwrap();
        assert_eq!(empty.total, 0);
        assert!(empty.items.is_empty());
        // Page 0 and an oversized page size are clamped, not rejected — a
        // caller sending 0 must not crash on the OFFSET arithmetic.
        let clamped = db
            .workspace_audit(&fresh_session, None, None, 0, 100_000)
            .unwrap();
        assert_eq!(clamped.page, 1);
        assert_eq!(clamped.page_size, 200);
        assert!(clamped.items.len() <= 200);

        drop(reader);
        drop(db);
        drop(guard); // drops the scratch database
    }

    // ------------------------------------------------------------ fixtures --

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

    /// Same, with one bound parameter — fixture rows that need an org id.
    fn scratch_scalar_bound(store: &PgAdminStore, sql: &str, org: i64) -> i64 {
        let mut connection = store.lock();
        store.ensure_connected(&mut connection).unwrap();
        store
            .block_on(async {
                let row = sqlx_core::query::query(sql)
                    .bind(org)
                    .fetch_one(&mut *connection)
                    .await?;
                Ok::<_, Error>(row.try_get::<i64, _>(0)?)
            })
            .unwrap()
    }

    fn role_id_by_key(store: &PgAdminStore, key: &str) -> i64 {
        let mut connection = store.lock();
        store.ensure_connected(&mut connection).unwrap();
        store
            .block_on(async {
                let row = sqlx_core::query::query("SELECT id FROM app_role WHERE key = $1")
                    .bind(key)
                    .fetch_one(&mut *connection)
                    .await?;
                Ok::<_, Error>(row.try_get::<i64, _>(0)?)
            })
            .unwrap()
    }

    /// A live auth_session row with throwaway hash strings — the manager's
    /// session listing and revocation only read columns and stamps, never the
    /// token values themselves.
    fn insert_app_session(store: &PgAdminStore, org: i64, user_id: i64, tag: &str) -> i64 {
        let mut connection = store.lock();
        store.ensure_connected(&mut connection).unwrap();
        store
            .block_on(async {
                let row = sqlx_core::query::query(
                    "INSERT INTO auth_session
                         (org_id, user_id, access_token_hash, refresh_token_hash,
                          issued_at, access_expires_at, refresh_expires_at)
                     VALUES ($1, $2, $3, $4, now(), now() + interval '1 hour', now() + interval '2 days')
                     RETURNING id",
                )
                .bind(org)
                .bind(user_id)
                .bind(format!("access-{tag}"))
                .bind(format!("refresh-{tag}"))
                .fetch_one(&mut *connection)
                .await?;
                Ok::<_, Error>(row.try_get::<i64, _>(0)?)
            })
            .unwrap()
    }

    fn find_role_record(records: &[AppRoleRecord], id: i64) -> AppRoleRecord {
        records
            .iter()
            .find(|record| record.id == id)
            .expect("the role is in the listing")
            .clone()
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
