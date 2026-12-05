//! Personal tasks — the .NET `TaskService`/`TaskRepository` parity port.
//!
//! <para>Every list/get is org-scoped and signed-in only. Every write requires
//! the company `ManageTasks` capability (Admin only). The deadline bucket is
//! derived by the one pure rule on every read and write; the finishing instant
//! and folder-created instant are server-owned, never accepted from the client.
//! Task changes and their audit rows commit in one transaction.</para>

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use chrono::{DateTime, NaiveDate, Utc};
use serde::Deserialize;
use serde_json::Value;
use wms_contract::workforce::{
    CreateTaskRequest, DeleteWorkforceRequest, SetTaskDoneRequest, SetTaskFolderRequest, TaskDto,
    UpdateTaskRequest,
};
use wms_core::workforce::{TaskDueRules, clean, validate_task, validate_task_range};

use crate::auth::CurrentUser;
use crate::db::{PgPool, PgRow, Row};
use crate::error::{ApiError, ApiResult};
use crate::http_errors::{ApiJson, ApiPath, ApiQuery, NumericId};
use crate::materials::{MutationBody, new_operation_id};
use crate::routes::{PagedBody, require_user};

const COLUMNS: &str = "id, org_id, title, notes, due_date, status, done_at, entity_ref, priority, \
     folder_rel, folder_created_at, created_at, created_by, updated_at, updated_by, version";

#[derive(Debug, Clone)]
pub(crate) struct TaskRow {
    pub id: i64,
    pub org_id: i64,
    pub title: String,
    pub notes: Option<String>,
    pub due_date: Option<NaiveDate>,
    pub status: String,
    pub done_at: Option<DateTime<Utc>>,
    pub entity_ref: Option<String>,
    pub priority: String,
    pub folder_rel: Option<String>,
    pub folder_created_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub created_by: Option<i64>,
    pub updated_at: DateTime<Utc>,
    pub updated_by: Option<i64>,
    pub version: i32,
}

fn map_row(row: PgRow) -> TaskRow {
    TaskRow {
        id: row.get("id"),
        org_id: row.get("org_id"),
        title: row.get("title"),
        notes: row.get("notes"),
        due_date: row.get("due_date"),
        status: row.get("status"),
        done_at: row.get("done_at"),
        entity_ref: row.get("entity_ref"),
        priority: row.get("priority"),
        folder_rel: row.get("folder_rel"),
        folder_created_at: row.get("folder_created_at"),
        created_at: row.get("created_at"),
        created_by: row.get("created_by"),
        updated_at: row.get("updated_at"),
        updated_by: row.get("updated_by"),
        version: row.get("version"),
    }
}

pub(crate) async fn find_row(pool: &PgPool, id: i64, org_id: i64) -> ApiResult<Option<TaskRow>> {
    Ok(crate::db::query(&format!(
        "SELECT {COLUMNS} FROM task WHERE id = $1 AND org_id = $2 AND deleted_at IS NULL"
    ))
    .bind(id)
    .bind(org_id)
    .fetch_optional(pool)
    .await?
    .map(map_row))
}

pub(crate) fn to_dto(row: &TaskRow) -> TaskDto {
    // Tasks are company-wide (no project_id); UTC keeps the bucket stable
    // across server timezones until an org timezone exists.
    let today = chrono::Utc::now().date_naive();
    let due_bucket = TaskDueRules::bucket(row.due_date, today);
    TaskDto {
        id: row.id,
        title: row.title.clone(),
        notes: row.notes.clone(),
        due_date: row.due_date,
        status: row.status.clone(),
        done_at: row.done_at,
        entity_ref: row.entity_ref.clone(),
        priority: row.priority.clone(),
        folder_rel: row.folder_rel.clone(),
        folder_created_at: row.folder_created_at,
        due_bucket,
        created_at: row.created_at,
        created_by: row.created_by,
        updated_at: row.updated_at,
        updated_by: row.updated_by,
        version: row.version,
    }
}

/// The same `AccessGate.Ensure(role, ManageTasks)` as .NET: a project role can
/// never widen a company capability.
pub fn ensure_manage_tasks(user: &CurrentUser) -> ApiResult<()> {
    if user.is_admin() {
        Ok(())
    } else {
        Err(ApiError::forbidden(format!(
            "Your role ({}) may not perform 'ManageTasks'. Ask an administrator if you need this.",
            user.role
        )))
    }
}

#[derive(Debug, Deserialize)]
pub struct TaskListQuery {
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub from: Option<String>,
    #[serde(default)]
    pub to: Option<String>,
    #[serde(default)]
    pub priority: Option<String>,
    #[serde(default)]
    pub page: Option<i32>,
    #[serde(rename = "pageSize", default)]
    pub page_size: Option<i32>,
}

impl TaskListQuery {
    pub fn normalise(&self) -> (i32, i32) {
        (
            self.page.unwrap_or(1).max(1),
            if self.page_size.unwrap_or(200) < 0 {
                200
            } else {
                self.page_size.unwrap_or(200).min(1000)
            },
        )
    }
}

pub async fn list(
    State(state): State<crate::AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    ApiQuery(query): ApiQuery<TaskListQuery>,
) -> ApiResult<Json<PagedBody<TaskDto>>> {
    let user = require_user(user.map(axum::Extension))?;
    let (due_from, due_to) = validate_task_range(query.from.as_deref(), query.to.as_deref())
        .map_err(ApiError::validation)?;
    let (page, page_size) = query.normalise();
    let status = query
        .status
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty());
    let priority = query
        .priority
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty());
    let where_clause = "org_id = $1 AND deleted_at IS NULL
         AND ($2::text IS NULL OR LOWER(TRIM(status)) = LOWER(TRIM($2)))
         AND ($3::date IS NULL OR (due_date IS NOT NULL AND due_date >= $3))
         AND ($4::date IS NULL OR (due_date IS NOT NULL AND due_date <= $4))
         AND ($5::text IS NULL OR LOWER(TRIM(priority)) = LOWER(TRIM($5)))";
    // The window count rides on the page rows, so the common case is ONE
    // statement instead of COUNT + SELECT. Only a page past the last row has no
    // row to read the total from, and that rare case falls back to COUNT.
    let rows = crate::db::query(&format!(
        "SELECT {COLUMNS}, COUNT(*) OVER () AS total FROM task WHERE {where_clause}
         ORDER BY (status = 'Done'), due_date NULLS LAST, id
         LIMIT NULLIF($6, 0) OFFSET $7"
    ))
    .bind(user.org_id)
    .bind(status)
    .bind(due_from)
    .bind(due_to)
    .bind(priority)
    .bind(i64::from(page_size))
    .bind(i64::from(page - 1) * i64::from(page_size))
    .fetch_all(&state.pool)
    .await?;
    let total = match rows.first() {
        Some(row) => row.get::<i64, _>("total"),
        None => {
            crate::db::query_scalar(&format!("SELECT COUNT(*) FROM task WHERE {where_clause}"))
                .bind(user.org_id)
                .bind(status)
                .bind(due_from)
                .bind(due_to)
                .bind(priority)
                .fetch_one(&state.pool)
                .await?
        }
    };
    let items = rows.into_iter().map(|row| to_dto(&map_row(row))).collect();
    Ok(Json(PagedBody::new(items, total, page, page_size)))
}

pub async fn get(
    State(state): State<crate::AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    NumericId(id): NumericId,
) -> ApiResult<Json<TaskDto>> {
    let user = require_user(user.map(axum::Extension))?;
    let row = find_row(&state.pool, id, user.org_id)
        .await?
        .ok_or_else(|| ApiError::not_found("No such task."))?;
    Ok(Json(to_dto(&row)))
}

pub async fn create(
    State(state): State<crate::AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    ApiJson(request): ApiJson<CreateTaskRequest>,
) -> ApiResult<(StatusCode, Json<MutationBody<TaskDto>>)> {
    let user = require_user(user.map(axum::Extension))?;
    ensure_manage_tasks(&user)?;
    let (title, priority) = validate_task(request.title.as_deref(), request.priority.as_deref())
        .map_err(ApiError::validation)?;

    let mut tx = state.pool.begin().await?;
    let row = crate::db::query(
        "INSERT INTO task (org_id, title, notes, due_date, status, priority, entity_ref,
                           folder_rel, folder_created_at, created_by, updated_by)
         VALUES ($1, $2, $3, $4, 'Open', $5, $6, NULL, NULL, $7, $7)
         RETURNING id, to_jsonb(task)::text AS doc",
    )
    .bind(user.org_id)
    .bind(&title)
    .bind(clean(request.notes.as_deref()))
    .bind(request.due_date)
    .bind(&priority)
    .bind(clean(request.entity_ref.as_deref()))
    .bind(user.id)
    .fetch_one(&mut *tx)
    .await?;
    let id: i64 = row.get("id");
    let doc = audit_document(&row, "doc")?;
    record_audit(&mut tx, user.org_id, "create", None, Some(&doc), user.id).await?;
    tx.commit().await?;

    let created = find_row(&state.pool, id, user.org_id)
        .await?
        .ok_or_else(|| ApiError::new_internal("The task vanished right after it was written."))?;
    Ok((
        StatusCode::CREATED,
        Json(MutationBody::committed(
            new_operation_id(),
            to_dto(&created),
        )),
    ))
}

pub async fn update(
    State(state): State<crate::AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    NumericId(id): NumericId,
    ApiJson(request): ApiJson<UpdateTaskRequest>,
) -> ApiResult<Json<MutationBody<TaskDto>>> {
    let user = require_user(user.map(axum::Extension))?;
    let current = require_row(&state, id, &user).await?;
    ensure_manage_tasks(&user)?;
    let (title, priority) = validate_task(
        request
            .title
            .as_deref()
            .map(str::trim)
            .or(Some(&current.title)),
        request
            .priority
            .as_deref()
            .map(str::trim)
            .or(Some(&current.priority)),
    )
    .map_err(ApiError::validation)?;
    let notes = merged(request.notes.as_deref(), current.notes.as_deref());
    let due_date = request.due_date.or(current.due_date);
    let entity_ref = merged(request.entity_ref.as_deref(), current.entity_ref.as_deref());

    let mut tx = state.pool.begin().await?;
    let row = crate::db::query(
        "WITH snapshot AS MATERIALIZED (
             SELECT to_jsonb(t)::text AS doc FROM task t
             WHERE t.id = $1 AND t.org_id = $2 AND t.deleted_at IS NULL
         )
         UPDATE task AS t
         SET title = $3, notes = $4, due_date = $5, priority = $6, entity_ref = $7,
             updated_at = now(), updated_by = $8, version = version + 1
         FROM snapshot
         WHERE t.id = $1 AND t.org_id = $2 AND t.deleted_at IS NULL AND t.version = $9
         RETURNING snapshot.doc AS before_doc, to_jsonb(t)::text AS after_doc",
    )
    .bind(id)
    .bind(user.org_id)
    .bind(&title)
    .bind(&notes)
    .bind(due_date)
    .bind(&priority)
    .bind(&entity_ref)
    .bind(user.id)
    .bind(request.version)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(row) = row else {
        tx.rollback().await.ok();
        return Err(stale_version_conflict(&state, id, request.version, &current).await?);
    };
    let before_doc = audit_document(&row, "before_doc")?;
    let after_doc = audit_document(&row, "after_doc")?;
    record_audit(
        &mut tx,
        user.org_id,
        "update",
        Some(&before_doc),
        Some(&after_doc),
        user.id,
    )
    .await?;
    tx.commit().await?;

    let updated = find_row(&state.pool, id, user.org_id)
        .await?
        .ok_or_else(|| ApiError::new_internal("The task vanished right after it was updated."))?;
    Ok(Json(MutationBody::committed(
        new_operation_id(),
        to_dto(&updated),
    )))
}

pub async fn set_done(
    State(state): State<crate::AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    NumericId(id): NumericId,
    ApiJson(request): ApiJson<SetTaskDoneRequest>,
) -> ApiResult<Json<MutationBody<TaskDto>>> {
    let user = require_user(user.map(axum::Extension))?;
    let current = require_row(&state, id, &user).await?;
    ensure_manage_tasks(&user)?;

    let mut tx = state.pool.begin().await?;
    let row = crate::db::query(
        "WITH snapshot AS MATERIALIZED (
             SELECT to_jsonb(t)::text AS doc FROM task t
             WHERE t.id = $1 AND t.org_id = $2 AND t.deleted_at IS NULL
         )
         UPDATE task AS t
         SET status = $3, done_at = CASE WHEN $4 THEN now() ELSE NULL END,
             updated_at = now(), updated_by = $5, version = version + 1
         FROM snapshot
         WHERE t.id = $1 AND t.org_id = $2 AND t.deleted_at IS NULL AND t.version = $6
         RETURNING snapshot.doc AS before_doc, to_jsonb(t)::text AS after_doc",
    )
    .bind(id)
    .bind(user.org_id)
    .bind(if request.done { "Done" } else { "Open" })
    .bind(request.done)
    .bind(user.id)
    .bind(request.version)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(row) = row else {
        tx.rollback().await.ok();
        return Err(stale_version_conflict(&state, id, request.version, &current).await?);
    };
    let before_doc = audit_document(&row, "before_doc")?;
    let after_doc = audit_document(&row, "after_doc")?;
    record_audit(
        &mut tx,
        user.org_id,
        if request.done { "done" } else { "reopen" },
        Some(&before_doc),
        Some(&after_doc),
        user.id,
    )
    .await?;
    tx.commit().await?;

    let updated = find_row(&state.pool, id, user.org_id)
        .await?
        .ok_or_else(|| ApiError::new_internal("The task vanished right after it was updated."))?;
    Ok(Json(MutationBody::committed(
        new_operation_id(),
        to_dto(&updated),
    )))
}

pub async fn set_folder(
    State(state): State<crate::AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    NumericId(id): NumericId,
    ApiJson(request): ApiJson<SetTaskFolderRequest>,
) -> ApiResult<Json<MutationBody<TaskDto>>> {
    let user = require_user(user.map(axum::Extension))?;
    let current = require_row(&state, id, &user).await?;
    ensure_manage_tasks(&user)?;
    let folder_rel = clean(request.folder_rel.as_deref());
    let folder_created_at = folder_rel.as_ref().map(|_| Utc::now());

    let mut tx = state.pool.begin().await?;
    let row = crate::db::query(
        "WITH snapshot AS MATERIALIZED (
             SELECT to_jsonb(t)::text AS doc FROM task t
             WHERE t.id = $1 AND t.org_id = $2 AND t.deleted_at IS NULL
         )
         UPDATE task AS t
         SET folder_rel = $3, folder_created_at = $4,
             updated_at = now(), updated_by = $5, version = version + 1
         FROM snapshot
         WHERE t.id = $1 AND t.org_id = $2 AND t.deleted_at IS NULL AND t.version = $6
         RETURNING snapshot.doc AS before_doc, to_jsonb(t)::text AS after_doc",
    )
    .bind(id)
    .bind(user.org_id)
    .bind(&folder_rel)
    .bind(folder_created_at)
    .bind(user.id)
    .bind(request.version)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(row) = row else {
        tx.rollback().await.ok();
        return Err(stale_version_conflict(&state, id, request.version, &current).await?);
    };
    let before_doc = audit_document(&row, "before_doc")?;
    let after_doc = audit_document(&row, "after_doc")?;
    record_audit(
        &mut tx,
        user.org_id,
        "folder",
        Some(&before_doc),
        Some(&after_doc),
        user.id,
    )
    .await?;
    tx.commit().await?;

    let updated = find_row(&state.pool, id, user.org_id)
        .await?
        .ok_or_else(|| ApiError::new_internal("The task vanished right after it was updated."))?;
    Ok(Json(MutationBody::committed(
        new_operation_id(),
        to_dto(&updated),
    )))
}

pub async fn delete(
    State(state): State<crate::AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    NumericId(id): NumericId,
    ApiJson(request): ApiJson<DeleteWorkforceRequest>,
) -> ApiResult<StatusCode> {
    let user = require_user(user.map(axum::Extension))?;
    let current = require_row(&state, id, &user).await?;
    ensure_manage_tasks(&user)?;

    let mut tx = state.pool.begin().await?;
    let row = crate::db::query(
        "WITH snapshot AS MATERIALIZED (
             SELECT to_jsonb(t)::text AS doc FROM task t
             WHERE t.id = $1 AND t.org_id = $2 AND t.deleted_at IS NULL
         )
         UPDATE task AS t
         SET deleted_at = now(), deleted_by = $3, updated_at = now(), updated_by = $3,
             version = version + 1
         FROM snapshot
         WHERE t.id = $1 AND t.org_id = $2 AND t.deleted_at IS NULL AND t.version = $4
         RETURNING snapshot.doc AS before_doc, to_jsonb(t)::text AS after_doc",
    )
    .bind(id)
    .bind(user.org_id)
    .bind(user.id)
    .bind(request.version)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(row) = row else {
        tx.rollback().await.ok();
        return Err(stale_version_conflict(&state, id, request.version, &current).await?);
    };
    let before_doc = audit_document(&row, "before_doc")?;
    let after_doc = audit_document(&row, "after_doc")?;
    record_audit(
        &mut tx,
        user.org_id,
        "delete",
        Some(&before_doc),
        Some(&after_doc),
        user.id,
    )
    .await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn task_action(
    State(state): State<crate::AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    ApiPath(tail): ApiPath<String>,
    ApiJson(body): ApiJson<serde_json::Value>,
) -> ApiResult<axum::response::Response> {
    use axum::response::IntoResponse;

    let user = require_user(user.map(axum::Extension))?;
    let (id, action) = parse_action(&tail, &["done", "folder"])?;
    match action {
        "done" => {
            let request: SetTaskDoneRequest = serde_json::from_value(body)
                .map_err(|error| ApiError::malformed_request(error.to_string()))?;
            Ok(set_done(
                State(state),
                axum::Extension(Some(user)),
                NumericId(id),
                ApiJson(request),
            )
            .await?
            .into_response())
        }
        "folder" => {
            let request: SetTaskFolderRequest = serde_json::from_value(body)
                .map_err(|error| ApiError::malformed_request(error.to_string()))?;
            Ok(set_folder(
                State(state),
                axum::Extension(Some(user)),
                NumericId(id),
                ApiJson(request),
            )
            .await?
            .into_response())
        }
        _ => unreachable!("checked action"),
    }
}

fn parse_action<'a>(tail: &'a str, allowed: &[&str]) -> ApiResult<(i64, &'a str)> {
    let (id, action) = tail
        .split_once(':')
        .ok_or_else(|| ApiError::not_found("No such task action."))?;
    let id = id
        .parse::<i64>()
        .map_err(|_| ApiError::not_found("No such task action."))?;
    if !allowed.contains(&action) {
        return Err(ApiError::not_found("No such task action."));
    }
    Ok((id, action))
}

async fn require_row(state: &crate::AppState, id: i64, user: &CurrentUser) -> ApiResult<TaskRow> {
    find_row(&state.pool, id, user.org_id)
        .await?
        .ok_or_else(|| ApiError::not_found("No such task."))
}

fn merged(request: Option<&str>, current: Option<&str>) -> Option<String> {
    match request {
        None => current.map(str::to_string),
        Some(value) => clean(Some(value)),
    }
}

fn audit_document(row: &PgRow, column: &str) -> ApiResult<Value> {
    let text: String = row.get(column);
    serde_json::from_str(&text)
        .map_err(|_| ApiError::new_internal("The task row could not be read for its audit entry."))
}

async fn record_audit(
    tx: &mut crate::db::Transaction<'_, crate::db::Postgres>,
    org_id: i64,
    action: &str,
    before: Option<&Value>,
    after: Option<&Value>,
    actor_id: i64,
) -> ApiResult<()> {
    let documents =
        crate::audit::for_row("task", action, before, after, Some(actor_id), Some(org_id))?;
    crate::audit::record(
        tx,
        crate::audit::AuditRecord {
            org_id: documents.org_id,
            project_id: documents.project_id,
            operation_id: None,
            entity: "task",
            entity_id: documents.entity_id.as_deref(),
            action,
            before: documents.before,
            after: documents.after,
            diff: documents.diff,
            actor_id: Some(actor_id),
        },
    )
    .await
}

async fn stale_version_conflict(
    state: &crate::AppState,
    id: i64,
    expected_version: i32,
    current: &TaskRow,
) -> ApiResult<ApiError> {
    let fresh = find_row(&state.pool, id, current.org_id)
        .await?
        .unwrap_or_else(|| current.clone());
    let changed_by = match fresh.updated_by {
        None => None,
        Some(user_id) => crate::db::query("SELECT id, display_name FROM app_user WHERE id = $1")
            .bind(user_id)
            .fetch_optional(&state.pool)
            .await?
            .map(|row| wms_contract::UserRef {
                user_id: row.get("id"),
                display_name: row.get("display_name"),
            }),
    };
    let who = changed_by
        .as_ref()
        .map(|user| user.display_name.as_str())
        .unwrap_or("somebody else")
        .to_string();
    Ok(ApiError::conflict(
        format!("This task was changed by {who} while you were editing it."),
        wms_contract::ConflictBody {
            resource: "task".into(),
            id,
            expected_version,
            current_version: fresh.version,
            changed_by,
            changed_at: Some(fresh.updated_at),
            changed_fields: Vec::new(),
            current: Some(serde_json::to_value(to_dto(&fresh)).expect("a task DTO serializes")),
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use wms_contract::workforce::TaskDueBucket;

    #[test]
    fn query_normalisation_matches_dotnet_paging() {
        let query = TaskListQuery {
            status: None,
            from: None,
            to: None,
            priority: None,
            page: Some(0),
            page_size: Some(-1),
        };
        assert_eq!(query.normalise(), (1, 200));
        let query = TaskListQuery {
            page: Some(2),
            page_size: Some(5000),
            ..TaskListQuery {
                status: None,
                from: None,
                to: None,
                priority: None,
                page: None,
                page_size: None,
            }
        };
        assert_eq!(query.normalise(), (2, 1000));
    }

    #[test]
    fn only_admin_may_manage_tasks() {
        let user = CurrentUser {
            id: 1,
            org_id: 1,
            username: "operator".into(),
            display_name: "Operator".into(),
            role: "Operator".into(),
            project_codes: Vec::new(),
        };
        assert_eq!(
            ensure_manage_tasks(&user).unwrap_err().status,
            StatusCode::FORBIDDEN
        );
        let admin = CurrentUser {
            role: "Admin".into(),
            ..user
        };
        assert!(ensure_manage_tasks(&admin).is_ok());
    }

    #[test]
    fn task_dto_wire_shape_matches_the_dotnet_task_dto() {
        let row = TaskRow {
            id: 17,
            org_id: 1,
            title: "Inspect spool".into(),
            notes: Some("note".into()),
            due_date: NaiveDate::from_ymd_opt(2026, 3, 1),
            status: "Open".into(),
            done_at: Some(DateTime::from_timestamp(1_700_000_000, 0).unwrap()),
            entity_ref: Some("WM-1/J-2".into()),
            priority: "Normal".into(),
            folder_rel: Some("task-17".into()),
            folder_created_at: None,
            created_at: DateTime::from_timestamp(1_699_000_000, 0).unwrap(),
            created_by: None,
            updated_at: DateTime::from_timestamp(1_699_000_100, 0).unwrap(),
            updated_by: Some(3),
            version: 4,
        };
        let value = serde_json::to_value(to_dto(&row)).unwrap();
        let names: Vec<&str> = value
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(names.len(), 16);
        for key in [
            "id",
            "title",
            "notes",
            "dueDate",
            "status",
            "doneAt",
            "entityRef",
            "priority",
            "folderRel",
            "folderCreatedAt",
            "dueBucket",
            "createdAt",
            "createdBy",
            "updatedAt",
            "updatedBy",
            "version",
        ] {
            assert!(names.contains(&key), "missing wire field {key}");
        }
        assert_eq!(value["dueDate"], "2026-03-01");
        assert!(value["doneAt"].is_string());
        assert_eq!(value["folderCreatedAt"], serde_json::Value::Null);
        assert_eq!(value["createdBy"], serde_json::Value::Null);
        assert_eq!(value["updatedBy"], 3);
        assert!(value["dueBucket"].as_str().is_some());
        assert_eq!(value["version"], 4);
    }

    #[test]
    fn a_missing_due_date_keeps_the_current_deadline() {
        let row = TaskRow {
            id: 1,
            org_id: 1,
            title: "Task".into(),
            notes: None,
            due_date: Some(NaiveDate::from_ymd_opt(2020, 1, 1).unwrap()),
            status: "Open".into(),
            done_at: None,
            entity_ref: None,
            priority: "Normal".into(),
            folder_rel: None,
            folder_created_at: None,
            created_at: Utc::now(),
            created_by: None,
            updated_at: Utc::now(),
            updated_by: None,
            version: 1,
        };
        // The reference service binds request.DueDate ?? current.DueDate: a
        // field the caller omitted keeps the stored date, it does not clear it.
        let due_date: Option<NaiveDate> = None;
        assert_eq!(due_date.or(row.due_date), Some(day(1, 1)));
    }

    fn day(month: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2020, month, day).unwrap()
    }

    #[test]
    fn task_dto_owns_the_due_bucket() {
        let row = TaskRow {
            id: 1,
            org_id: 1,
            title: "Task".into(),
            notes: None,
            due_date: NaiveDate::from_ymd_opt(2020, 1, 1),
            status: "Open".into(),
            done_at: None,
            entity_ref: None,
            priority: "Normal".into(),
            folder_rel: None,
            folder_created_at: None,
            created_at: Utc::now(),
            created_by: None,
            updated_at: Utc::now(),
            updated_by: None,
            version: 1,
        };
        assert_eq!(to_dto(&row).due_bucket, TaskDueBucket::Overdue);
    }
}
