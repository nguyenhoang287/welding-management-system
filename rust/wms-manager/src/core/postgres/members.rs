use sqlx_core::connection::Connection;
use sqlx_core::row::Row;

use super::super::workspace::{AppRoleLite, AppUserLite, Membership, ProjectLite, UserProject};
use super::super::{Error, Result, Session, access};
use super::PgAdminStore;
use super::helpers::{
    find_app_role, first_org_id, org_project, org_user, verify_session_on, write_app_audit,
    write_audit,
};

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
}
