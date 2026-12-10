use chrono::Utc;
use sqlx_core::connection::Connection;
use sqlx_core::row::Row;
use wms_core::manager::config::validate_config;

use super::super::workspace::{WorkspaceAudit, WorkspaceAuditPage};
use super::super::{
    ActiveProject, AdminAuditPage, AuditEntry, BackupRecord, DashboardStats, DayPoint, Error,
    FailedSignIn, ManagerConfig, PROCESS_STATE_KEY, Result, Session, access,
    postgres_data_directory,
};
use super::PgAdminStore;
use super::helpers::{first_org_id, unwrap_json_detail, verify_session_on, write_audit};
use crate::platform::ProcessState;

/// Maximum page size of `workspace_audit`.
const AUDIT_MAX_PAGE_SIZE: u32 = 200;

#[allow(clippy::explicit_auto_deref)]
impl PgAdminStore {
    pub(crate) fn stats(&self, actor: &Session, days: u32, limit: u32) -> Result<DashboardStats> {
        self.ensure_permission(actor, access::DASHBOARD_VIEW)?;
        let mut connection = self.lock();
        self.ensure_connected(&mut connection)?;
        let anchor = chrono::Local::now().date_naive();
        let mut result = DashboardStats {
            projects: None,
            members: None,
            app_users: None,
            active_users: None,
            welders: None,
            items: None,
            welds: None,
            drawings: None,
            ndt: None,
            open_punch: None,
            audit_series: Vec::new(),
            weld_series: Vec::new(),
            sign_in_series: Vec::new(),
            active_projects: Vec::new(),
            failed_sign_ins: Vec::new(),
            unavailable: Vec::new(),
        };
        let counters: [(&str, &str); 10] = [
            (
                "projects",
                "SELECT count(*) FROM project WHERE deleted_at IS NULL",
            ),
            ("members", "SELECT count(*) FROM project_member"),
            ("app_users", "SELECT count(*) FROM app_user"),
            (
                "active_users",
                "SELECT count(*) FROM app_user WHERE is_active = TRUE",
            ),
            (
                "welders",
                "SELECT count(*) FROM welder WHERE deleted_at IS NULL",
            ),
            ("items", "SELECT count(*) FROM joint"),
            (
                "welds",
                "SELECT count(*) FROM joint_stage_event WHERE stage = 'Welding' AND status = 'Passed'",
            ),
            (
                "drawings",
                "SELECT count(*) FROM drawing WHERE deleted_at IS NULL",
            ),
            ("ndt", "SELECT count(*) FROM qc_inspection_result"),
            (
                "open_punch",
                "SELECT count(*) FROM punch_item WHERE deleted_at IS NULL AND status NOT IN ('Closed','Void')",
            ),
        ];
        self.block_on(async {
            for (field, sql) in counters {
                match sqlx_core::query::query(sql)
                    .fetch_one(&mut *connection)
                    .await
                    .and_then(|row| row.try_get::<i64, _>(0))
                {
                    Ok(value) => match field {
                        "projects" => result.projects = Some(value),
                        "members" => result.members = Some(value),
                        "app_users" => result.app_users = Some(value),
                        "active_users" => result.active_users = Some(value),
                        "welders" => result.welders = Some(value),
                        "items" => result.items = Some(value),
                        "welds" => result.welds = Some(value),
                        "drawings" => result.drawings = Some(value),
                        "ndt" => result.ndt = Some(value),
                        "open_punch" => result.open_punch = Some(value),
                        _ => {}
                    },
                    Err(error) => result.unavailable.push(format!("{field}: {error}")),
                }
            }
            let series: [(&str, &str); 3] = [
                ("audit", "SELECT (created_at AT TIME ZONE 'UTC')::date::text AS day, count(*)::bigint AS n FROM audit_log GROUP BY 1"),
                ("weld", "SELECT event_date::text AS day, count(*)::bigint AS n FROM joint_stage_event WHERE stage = 'Welding' AND status = 'Passed' GROUP BY 1"),
                ("sign_in", "SELECT (issued_at AT TIME ZONE 'UTC')::date::text AS day, count(*)::bigint AS n FROM auth_session GROUP BY 1"),
            ];
            for (field, sql) in series {
                let rows = sqlx_core::query::query(sql)
                    .fetch_all(&mut *connection)
                    .await
                    .unwrap_or_default();
                let observed = rows
                    .iter()
                    .filter_map(|row| {
                        let text: String = row.get::<String, _>("day");
                        Some((
                            chrono::NaiveDate::parse_from_str(&text, "%Y-%m-%d").ok()?,
                            row.get::<i64, _>("n"),
                        ))
                    })
                    .collect::<Vec<_>>();
                let points = wms_core::manager::zero_fill(anchor, days, &observed)
                    .into_iter()
                    .map(|(day, count)| DayPoint { day, count })
                    .collect::<Vec<_>>();
                match field {
                    "audit" => result.audit_series = points,
                    "weld" => result.weld_series = points,
                    "sign_in" => result.sign_in_series = points,
                    _ => {}
                }
            }
            let rows = sqlx_core::query::query(
                "SELECT p.code::text AS code, p.name, count(w.id)::bigint AS welds
                 FROM project p LEFT JOIN joint_stage_event w ON w.project_id = p.id AND w.stage = 'Welding' AND w.status = 'Passed'
                 WHERE p.deleted_at IS NULL GROUP BY p.id ORDER BY 3 DESC, p.code LIMIT $1",
            )
            .bind(limit as i64)
            .fetch_all(&mut *connection)
            .await
            .unwrap_or_default();
            result.active_projects = rows
                .iter()
                .map(|row| ActiveProject {
                    code: row.get("code"),
                    name: row.get("name"),
                    welds: row.get("welds"),
                })
                .collect();
            let rows = sqlx_core::query::query(
                "SELECT COALESCE(entity_id, actor_name, '?') AS who, action, created_at
                 FROM admin_audit_log WHERE action LIKE 'sign-in-failed:%'
                 ORDER BY created_at DESC LIMIT $1",
            )
            .bind(limit as i64)
            .fetch_all(&mut *connection)
            .await
            .unwrap_or_default();
            result.failed_sign_ins = rows
                .iter()
                .map(|row| FailedSignIn {
                    who: row.get("who"),
                    reason: row
                        .get::<String, _>("action")
                        .trim_start_matches("sign-in-failed:")
                        .to_string(),
                    at: row.get("created_at"),
                })
                .collect();
            Ok::<_, Error>(())
        })?;
        Ok(result)
    }

    pub(crate) fn admin_audit_page(
        &self,
        actor: &Session,
        actor_id: Option<i64>,
        query: Option<&str>,
        page: u32,
        page_size: u32,
    ) -> Result<AdminAuditPage> {
        self.ensure_permission(actor, access::AUDIT_VIEW)?;
        let page = page.max(1);
        let size = page_size.clamp(1, 200);
        let pattern = query.unwrap_or_default().trim().to_string();
        let mut connection = self.lock();
        self.ensure_connected(&mut connection)?;
        let (total, rows) = self.block_on(async {
            let total: i64 = sqlx_core::query::query(
                "SELECT count(*) FROM admin_audit_log
                 WHERE ($1::bigint IS NULL OR actor_id = $1)
                   AND ($2 = '' OR action ILIKE '%' || $2 || '%'
                        OR COALESCE(target, '') ILIKE '%' || $2 || '%'
                        OR actor_name ILIKE '%' || $2 || '%')",
            )
            .bind(actor_id)
            .bind(&pattern)
            .fetch_one(&mut *connection)
            .await?
            .try_get(0)?;
            let rows = sqlx_core::query::query(
                "SELECT id, actor_id, actor_name, action, target, detail::text, created_at
                 FROM admin_audit_log
                 WHERE ($1::bigint IS NULL OR actor_id = $1)
                   AND ($2 = '' OR action ILIKE '%' || $2 || '%'
                        OR COALESCE(target, '') ILIKE '%' || $2 || '%'
                        OR actor_name ILIKE '%' || $2 || '%')
                 ORDER BY id DESC LIMIT $3 OFFSET $4",
            )
            .bind(actor_id)
            .bind(&pattern)
            .bind(size as i64)
            .bind((page - 1) as i64 * size as i64)
            .fetch_all(&mut *connection)
            .await?;
            Ok::<_, Error>((total, rows))
        })?;
        let items = rows
            .iter()
            .map(|row| {
                Ok(AuditEntry {
                    id: row.try_get(0)?,
                    actor_id: row.try_get(1)?,
                    actor_name: row.try_get(2)?,
                    action: row.try_get(3)?,
                    target: row.try_get(4)?,
                    detail: unwrap_json_detail(row.try_get(5)?),
                    created_at: row.try_get(6)?,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(AdminAuditPage {
            items,
            total,
            page,
            page_count: (total as u64).div_ceil(size as u64) as u32,
        })
    }

    pub(crate) fn audit(&self, actor: &Session, limit: u32) -> Result<Vec<AuditEntry>> {
        self.ensure_permission(actor, access::AUDIT_VIEW)?;
        let mut connection = self.lock();
        self.ensure_connected(&mut connection)?;
        let rows = self.block_on(async {
            let rows = sqlx_core::query::query(
                "SELECT id, actor_id, actor_name, action, target, detail::text, created_at
                 FROM admin_audit_log ORDER BY id DESC LIMIT $1",
            )
            .bind(limit as i64)
            .fetch_all(&mut *connection)
            .await?;
            Ok::<_, Error>(rows)
        })?;
        rows.iter()
            .map(|row| {
                Ok(AuditEntry {
                    id: row.try_get(0)?,
                    actor_id: row.try_get(1)?,
                    actor_name: row.try_get(2)?,
                    action: row.try_get(3)?,
                    target: row.try_get(4)?,
                    detail: unwrap_json_detail(row.try_get(5)?),
                    created_at: row.try_get(6)?,
                })
            })
            .collect()
    }

    pub(crate) fn write_audit(
        &self,
        actor: &Session,
        action: &str,
        target: Option<&str>,
        detail: Option<&str>,
    ) -> Result<()> {
        let mut connection = self.lock();
        self.ensure_connected(&mut connection)?;
        self.block_on(async {
            // Unlike the permission-gated operations this one has no
            // ensure_permission on its path, so the session row is verified
            // here — an audit line must never be written on behalf of a
            // session the database has already revoked.
            verify_session_on(&mut *connection, actor).await?;
            write_audit(
                &mut *connection,
                Some(actor.user_id),
                &actor.username,
                action,
                target,
                detail,
            )
            .await
        })
    }

    pub(crate) fn record_process(&self, state: &ProcessState) -> Result<()> {
        let mut connection = self.lock();
        self.ensure_connected(&mut connection)?;
        self.block_on(async {
            sqlx_core::query::query(
                "INSERT INTO admin_state(key, value, updated_at) VALUES ($1, $2::jsonb, $3)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
            )
            .bind(PROCESS_STATE_KEY)
            .bind(serde_json::to_string(state)?)
            .bind(Utc::now())
            .execute(&mut *connection)
            .await?;
            Ok::<_, Error>(())
        })
    }

    pub(crate) fn process_state(&self) -> Result<Option<ProcessState>> {
        let mut connection = self.lock();
        self.ensure_connected(&mut connection)?;
        let value = self.block_on(async {
            let row = sqlx_core::query::query("SELECT value::text FROM admin_state WHERE key = $1")
                .bind(PROCESS_STATE_KEY)
                .fetch_optional(&mut *connection)
                .await?;
            match row {
                Some(row) => Ok::<_, Error>(Some(row.try_get::<String, _>(0)?)),
                None => Ok(None),
            }
        })?;
        value
            .map(|value| serde_json::from_str(&value).map_err(Error::from))
            .transpose()
    }

    pub(crate) fn clear_process_state(&self) -> Result<()> {
        let mut connection = self.lock();
        self.ensure_connected(&mut connection)?;
        self.block_on(async {
            sqlx_core::query::query("DELETE FROM admin_state WHERE key = $1")
                .bind(PROCESS_STATE_KEY)
                .execute(&mut *connection)
                .await?;
            Ok::<_, Error>(())
        })
    }

    pub(crate) fn load_config(&self) -> Result<ManagerConfig> {
        let mut connection = self.lock();
        self.ensure_connected(&mut connection)?;
        let value = self.block_on(async {
            let row = sqlx_core::query::query(
                "SELECT value::text FROM admin_state WHERE key = 'manager.config'",
            )
            .fetch_optional(&mut *connection)
            .await?;
            match row {
                Some(row) => Ok::<_, Error>(Some(row.try_get::<String, _>(0)?)),
                None => Ok(None),
            }
        })?;
        match value {
            Some(value) => Ok(serde_json::from_str(&value)?),
            None => Ok(ManagerConfig::default()),
        }
    }

    pub(crate) fn save_config(&self, actor: &Session, config: &ManagerConfig) -> Result<()> {
        self.ensure_permission(actor, access::SETTINGS_UPDATE)?;
        validate_config(config, postgres_data_directory(config).as_deref())?;
        let mut connection = self.lock();
        self.ensure_connected(&mut connection)?;
        self.block_on(async {
            let mut tx = connection.begin().await?;
            sqlx_core::query::query(
                "INSERT INTO admin_state(key, value, updated_at)
                 VALUES ('manager.config', $1::jsonb, $2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
            )
            .bind(serde_json::to_string(config)?)
            .bind(Utc::now())
            .execute(&mut *tx)
            .await?;
            write_audit(
                &mut *tx,
                Some(actor.user_id),
                &actor.username,
                "settings.update",
                Some("manager.config"),
                None,
            )
            .await?;
            tx.commit().await?;
            Ok::<_, Error>(())
        })
    }

    pub(crate) fn record_backup(&self, actor: &Session, record: &BackupRecord) -> Result<()> {
        self.ensure_permission(actor, access::BACKUP_MANAGE)?;
        let mut connection = self.lock();
        self.ensure_connected(&mut connection)?;
        self.block_on(async {
            sqlx_core::query::query(
                "INSERT INTO backup_history(file_path, sha256, size_bytes, database_name, created_at, actor_id)
                 VALUES ($1, $2, $3, $4, $5, $6)",
            )
            .bind(&record.file_path)
            .bind(&record.sha256)
            .bind(record.size_bytes)
            .bind(&record.database_name)
            .bind(record.created_at)
            .bind(actor.user_id)
            .execute(&mut *connection)
            .await?;
            Ok::<_, Error>(())
        })
    }

    pub(crate) fn backups(&self, actor: &Session) -> Result<Vec<BackupRecord>> {
        self.ensure_permission(actor, access::BACKUP_MANAGE)?;
        let mut connection = self.lock();
        self.ensure_connected(&mut connection)?;
        let rows = self.block_on(async {
            let rows = sqlx_core::query::query(
                "SELECT id, file_path, sha256, size_bytes, database_name, created_at, actor_id
                 FROM backup_history ORDER BY id DESC",
            )
            .fetch_all(&mut *connection)
            .await?;
            Ok::<_, Error>(rows)
        })?;
        rows.iter()
            .map(|row| {
                Ok(BackupRecord {
                    id: row.try_get(0)?,
                    file_path: row.try_get(1)?,
                    sha256: row.try_get(2)?,
                    size_bytes: row.try_get(3)?,
                    database_name: row.try_get(4)?,
                    created_at: row.try_get(5)?,
                    actor_id: row.try_get(6)?,
                })
            })
            .collect()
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
}
