//! Sent-notification history — the .NET `NotificationService` parity port.
//!
//! <para>Signed-in users may list/get records in their organisation. There is no
//! client create, update or delete route: a client cannot invent evidence of a
//! message the server never sent. Dismiss/reschedule stamp only the first fact
//! of each kind (`... IS NULL`), are idempotent, change no notification text, and
//! deliberately write NO audit row.</para>

use axum::Json;
use axum::extract::State;
use chrono::{DateTime, NaiveDate, Utc};
use serde::Deserialize;
use wms_contract::workforce::{DismissNotificationRequest, NotificationDto};
use wms_core::workforce::clean;

use crate::auth::CurrentUser;
use crate::db::{PgPool, Row};
use crate::error::{ApiError, ApiResult};
use crate::http_errors::{ApiJson, ApiPath, ApiQuery, NumericId};
use crate::materials::{MutationBody, new_operation_id};
use crate::routes::{PagedBody, require_user};

const COLUMNS: &str = "id, org_id, welder_id, cert_id, task_id, due_date, notification_type, title, \
     message, sent_at, dismissed_at, rescheduled_at, sent_by, created_at, created_by, updated_at, updated_by";

#[derive(Debug, Clone)]
pub(crate) struct NotificationRow {
    pub id: i64,
    pub welder_id: Option<i64>,
    pub cert_id: Option<i64>,
    pub task_id: Option<i64>,
    pub due_date: Option<NaiveDate>,
    pub notification_type: String,
    pub title: String,
    pub message: String,
    pub sent_at: DateTime<Utc>,
    pub dismissed_at: Option<DateTime<Utc>>,
    pub rescheduled_at: Option<DateTime<Utc>>,
    pub sent_by: Option<i64>,
    pub created_at: DateTime<Utc>,
    pub created_by: Option<i64>,
    pub updated_at: DateTime<Utc>,
    pub updated_by: Option<i64>,
}

fn map_row(row: crate::db::PgRow) -> NotificationRow {
    NotificationRow {
        id: row.get("id"),
        welder_id: row.get("welder_id"),
        cert_id: row.get("cert_id"),
        task_id: row.get("task_id"),
        due_date: row.get("due_date"),
        notification_type: row.get("notification_type"),
        title: row.get("title"),
        message: row.get("message"),
        sent_at: row.get("sent_at"),
        dismissed_at: row.get("dismissed_at"),
        rescheduled_at: row.get("rescheduled_at"),
        sent_by: row.get("sent_by"),
        created_at: row.get("created_at"),
        created_by: row.get("created_by"),
        updated_at: row.get("updated_at"),
        updated_by: row.get("updated_by"),
    }
}

pub(crate) async fn find_row(
    pool: &PgPool,
    id: i64,
    org_id: i64,
) -> ApiResult<Option<NotificationRow>> {
    Ok(crate::db::query(&format!(
        "SELECT {COLUMNS} FROM notification_history WHERE id = $1 AND org_id = $2"
    ))
    .bind(id)
    .bind(org_id)
    .fetch_optional(pool)
    .await?
    .map(map_row))
}

pub(crate) fn to_dto(row: &NotificationRow) -> NotificationDto {
    NotificationDto {
        id: row.id,
        welder_id: row.welder_id,
        cert_id: row.cert_id,
        task_id: row.task_id,
        due_date: row.due_date,
        notification_type: row.notification_type.clone(),
        title: row.title.clone(),
        message: row.message.clone(),
        sent_at: row.sent_at,
        dismissed_at: row.dismissed_at,
        rescheduled_at: row.rescheduled_at,
        sent_by: row.sent_by,
        created_at: row.created_at,
        created_by: row.created_by,
        updated_at: row.updated_at,
        updated_by: row.updated_by,
    }
}

#[derive(Debug, Deserialize)]
pub struct NotificationListQuery {
    #[serde(rename = "type", alias = "Type", default)]
    pub notification_type: Option<String>,
    #[serde(rename = "welderId", alias = "WelderId", default)]
    pub welder_id: Option<i64>,
    #[serde(rename = "certId", alias = "CertId", default)]
    pub cert_id: Option<i64>,
    #[serde(rename = "taskId", alias = "TaskId", default)]
    pub task_id: Option<i64>,
    #[serde(default)]
    pub page: Option<i32>,
    #[serde(rename = "pageSize", default)]
    pub page_size: Option<i32>,
}

impl NotificationListQuery {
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
    ApiQuery(query): ApiQuery<NotificationListQuery>,
) -> ApiResult<Json<PagedBody<NotificationDto>>> {
    let user = require_user(user.map(axum::Extension))?;
    let (page, page_size) = query.normalise();
    let notification_type = clean(query.notification_type.as_deref());
    let where_clause = "org_id = $1
         AND ($2::text IS NULL OR notification_type = $2)
         AND ($3::bigint IS NULL OR welder_id = $3)
         AND ($4::bigint IS NULL OR cert_id = $4)
         AND ($5::bigint IS NULL OR task_id = $5)";
    // Window count on the page rows: one statement in the common case, with a
    // COUNT fallback only when OFFSET lands past the last row.
    let rows = crate::db::query(&format!(
        "SELECT {COLUMNS}, COUNT(*) OVER () AS total
         FROM notification_history WHERE {where_clause}
         ORDER BY sent_at DESC, id DESC
         LIMIT NULLIF($6, 0) OFFSET $7"
    ))
    .bind(user.org_id)
    .bind(&notification_type)
    .bind(query.welder_id)
    .bind(query.cert_id)
    .bind(query.task_id)
    .bind(i64::from(page_size))
    .bind(i64::from(page - 1) * i64::from(page_size))
    .fetch_all(&state.pool)
    .await?;
    let total = match rows.first() {
        Some(row) => row.get::<i64, _>("total"),
        None => {
            crate::db::query_scalar(&format!(
                "SELECT COUNT(*) FROM notification_history WHERE {where_clause}"
            ))
            .bind(user.org_id)
            .bind(&notification_type)
            .bind(query.welder_id)
            .bind(query.cert_id)
            .bind(query.task_id)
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
) -> ApiResult<Json<NotificationDto>> {
    let user = require_user(user.map(axum::Extension))?;
    let row = find_row(&state.pool, id, user.org_id)
        .await?
        .ok_or_else(|| ApiError::not_found("No such notification."))?;
    Ok(Json(to_dto(&row)))
}

pub async fn dismiss(
    State(state): State<crate::AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    NumericId(id): NumericId,
    ApiJson(request): ApiJson<DismissNotificationRequest>,
) -> ApiResult<Json<MutationBody<NotificationDto>>> {
    let user = require_user(user.map(axum::Extension))?;
    let current = require_row(&state, id, &user).await?;
    let at = request.at.unwrap_or_else(Utc::now);
    crate::db::query(
        "UPDATE notification_history
         SET dismissed_at = $3, updated_at = now(), updated_by = $4
         WHERE id = $1 AND org_id = $2 AND dismissed_at IS NULL",
    )
    .bind(id)
    .bind(user.org_id)
    .bind(at)
    .bind(user.id)
    .execute(&state.pool)
    .await?;
    let updated = find_row(&state.pool, id, user.org_id)
        .await?
        .unwrap_or(current);
    Ok(Json(MutationBody::committed(
        new_operation_id(),
        to_dto(&updated),
    )))
}

pub async fn reschedule(
    State(state): State<crate::AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    NumericId(id): NumericId,
    ApiJson(request): ApiJson<DismissNotificationRequest>,
) -> ApiResult<Json<MutationBody<NotificationDto>>> {
    let user = require_user(user.map(axum::Extension))?;
    let current = require_row(&state, id, &user).await?;
    let at = request.at.unwrap_or_else(Utc::now);
    crate::db::query(
        "UPDATE notification_history
         SET rescheduled_at = $3, updated_at = now(), updated_by = $4
         WHERE id = $1 AND org_id = $2 AND rescheduled_at IS NULL",
    )
    .bind(id)
    .bind(user.org_id)
    .bind(at)
    .bind(user.id)
    .execute(&state.pool)
    .await?;
    let updated = find_row(&state.pool, id, user.org_id)
        .await?
        .unwrap_or(current);
    Ok(Json(MutationBody::committed(
        new_operation_id(),
        to_dto(&updated),
    )))
}

pub async fn notification_action(
    State(state): State<crate::AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    ApiPath(tail): ApiPath<String>,
    ApiJson(body): ApiJson<serde_json::Value>,
) -> ApiResult<axum::response::Response> {
    use axum::response::IntoResponse;

    let user = require_user(user.map(axum::Extension))?;
    let (id, action) = tail
        .split_once(':')
        .and_then(|(id, action)| id.parse::<i64>().ok().map(|id| (id, action)))
        .filter(|(_, action)| matches!(*action, "acknowledge" | "reschedule"))
        .ok_or_else(|| ApiError::not_found("No such notification action."))?;
    let request: DismissNotificationRequest = serde_json::from_value(body)
        .map_err(|error| ApiError::malformed_request(error.to_string()))?;
    match action {
        "acknowledge" => Ok(dismiss(
            State(state),
            axum::Extension(Some(user)),
            NumericId(id),
            ApiJson(request),
        )
        .await?
        .into_response()),
        "reschedule" => Ok(reschedule(
            State(state),
            axum::Extension(Some(user)),
            NumericId(id),
            ApiJson(request),
        )
        .await?
        .into_response()),
        _ => unreachable!("checked action"),
    }
}

async fn require_row(
    state: &crate::AppState,
    id: i64,
    user: &CurrentUser,
) -> ApiResult<NotificationRow> {
    find_row(&state.pool, id, user.org_id)
        .await?
        .ok_or_else(|| ApiError::not_found("No such notification."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notification_dto_keeps_the_dotnet_wire_shape() {
        let stamp = DateTime::from_timestamp(1_700_000_000, 0).unwrap();
        let row = NotificationRow {
            id: 1,
            welder_id: Some(7),
            cert_id: None,
            task_id: None,
            due_date: Some(NaiveDate::from_ymd_opt(2026, 1, 31).unwrap()),
            notification_type: "CertificateExpiring".into(),
            title: "Certificate expiring".into(),
            message: "Renew it".into(),
            sent_at: stamp,
            dismissed_at: None,
            rescheduled_at: None,
            sent_by: None,
            created_at: stamp,
            created_by: None,
            updated_at: stamp,
            updated_by: Some(4),
        };
        let value = serde_json::to_value(to_dto(&row)).unwrap();
        assert_eq!(value["welderId"], 7);
        assert_eq!(value["certId"], serde_json::Value::Null);
        assert_eq!(value["taskId"], serde_json::Value::Null);
        assert_eq!(value["dueDate"], "2026-01-31");
        assert_eq!(value["notificationType"], "CertificateExpiring");
        assert_eq!(value["dismissedAt"], serde_json::Value::Null);
        assert_eq!(value["rescheduledAt"], serde_json::Value::Null);
        assert_eq!(value["sentBy"], serde_json::Value::Null);
        assert!(value.get("notification_type").is_none());
        assert!(
            value.get("version").is_none(),
            "append-only history has no version"
        );
    }
}
