//! The append-only audit trail.
//!
//! <para>There is deliberately no HTTP write route. Feature code records the change
//! and its audit row in ONE transaction; an audit row outside that transaction could
//! survive a rollback and describe a change that never happened.</para>

use serde::Serialize;
use sqlx_postgres::{PgConnection, PgPool, Postgres};

use crate::auth::CurrentUser;
use crate::db::Row;
use crate::error::{ApiError, ApiResult};

#[derive(Debug, Serialize)]
pub struct AuditEntry {
    pub id: i64,
    #[serde(rename = "projectId")]
    pub project_id: Option<i64>,
    #[serde(rename = "operationId")]
    pub operation_id: Option<String>,
    pub entity: String,
    #[serde(rename = "entityId")]
    pub entity_id: Option<String>,
    pub action: String,
    #[serde(rename = "beforeJson")]
    pub before_json: Option<String>,
    #[serde(rename = "afterJson")]
    pub after_json: Option<String>,
    #[serde(rename = "diffJson")]
    pub diff_json: String,
    #[serde(rename = "actorId")]
    pub actor_id: Option<i64>,
    #[serde(rename = "createdAt")]
    pub created_at: serde_json::Value,
    #[serde(rename = "createdBy")]
    pub created_by: Option<i64>,
    #[serde(rename = "updatedAt")]
    pub updated_at: serde_json::Value,
    #[serde(rename = "updatedBy")]
    pub updated_by: Option<i64>,
}

fn map(row: sqlx_postgres::PgRow) -> AuditEntry {
    AuditEntry {
        id: row.get("id"),
        project_id: row.get("project_id"),
        operation_id: row.get("operation_id"),
        entity: row.get("entity"),
        entity_id: row.get("entity_id"),
        action: row.get("action"),
        before_json: row.get("before_json"),
        after_json: row.get("after_json"),
        diff_json: row.get("diff_json"),
        actor_id: row.get("actor_id"),
        created_at: crate::routes::dotnet_utc_json(row.get("created_at")),
        created_by: row.get("created_by"),
        updated_at: crate::routes::dotnet_utc_json(row.get("updated_at")),
        updated_by: row.get("updated_by"),
    }
}

const COLUMNS: &str = "id, project_id, operation_id, entity, entity_id, action,
    before_json::text AS before_json, after_json::text AS after_json,
    diff_json::text AS diff_json, actor_id, created_at, created_by, updated_at, updated_by";

pub async fn get(pool: &PgPool, id: i64, org_id: i64) -> ApiResult<AuditEntry> {
    crate::db::query(&format!(
        "SELECT {COLUMNS} FROM audit_log WHERE id = $1 AND org_id = $2"
    ))
    .bind(id)
    .bind(org_id)
    .fetch_optional(pool)
    .await?
    .map(map)
    .ok_or_else(|| ApiError::not_found("No such audit entry."))
}

#[derive(Debug, Default)]
pub struct AuditFilter {
    pub entity: Option<String>,
    pub entity_id: Option<String>,
    pub action: Option<String>,
    pub operation_id: Option<String>,
    pub actor_id: Option<i64>,
}

impl AuditFilter {
    fn clause(&self) -> String {
        let mut parts = vec!["org_id = $6".to_string()];
        if self.entity.as_deref().is_some_and(|v| !v.trim().is_empty()) {
            parts.push("entity = $1".to_string());
        }
        if self
            .entity_id
            .as_deref()
            .is_some_and(|v| !v.trim().is_empty())
        {
            parts.push("entity_id = $2".to_string());
        }
        if self.action.as_deref().is_some_and(|v| !v.trim().is_empty()) {
            parts.push("action = $3".to_string());
        }
        if self
            .operation_id
            .as_deref()
            .is_some_and(|v| !v.trim().is_empty())
        {
            parts.push("operation_id = $4".to_string());
        }
        if self.actor_id.is_some() {
            parts.push("actor_id = $5".to_string());
        }
        format!(" WHERE {}", parts.join(" AND "))
    }

    fn bind<'a>(
        &'a self,
        query: sqlx_core::query::Query<'a, Postgres, sqlx_postgres::PgArguments>,
    ) -> sqlx_core::query::Query<'a, Postgres, sqlx_postgres::PgArguments> {
        query
            .bind(
                self.entity
                    .as_deref()
                    .map(str::trim)
                    .filter(|v| !v.is_empty()),
            )
            .bind(
                self.entity_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|v| !v.is_empty()),
            )
            .bind(
                self.action
                    .as_deref()
                    .map(str::trim)
                    .filter(|v| !v.is_empty()),
            )
            .bind(
                self.operation_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|v| !v.is_empty()),
            )
            .bind(self.actor_id)
    }

    fn bind_org<'a>(
        &'a self,
        org_id: i64,
        query: sqlx_core::query::Query<'a, Postgres, sqlx_postgres::PgArguments>,
    ) -> sqlx_core::query::Query<'a, Postgres, sqlx_postgres::PgArguments> {
        self.bind(query).bind(org_id)
    }
}

pub async fn list(
    pool: &PgPool,
    org_id: i64,
    filter: &AuditFilter,
    page: i32,
    page_size: i32,
) -> ApiResult<(Vec<AuditEntry>, i64)> {
    let clause = filter.clause();
    let limit = if page_size > 0 {
        " LIMIT $7 OFFSET $8".to_string()
    } else {
        String::new()
    };
    // Window count on the page rows: one statement in the common case. Binding
    // $7/$8 only when the LIMIT clause exists also fixes the old pageSize=0
    // path, which sent two placeholders the statement did not contain.
    let page_sql = format!(
        "SELECT {COLUMNS}, COUNT(*) OVER () AS total
         FROM audit_log{clause} ORDER BY created_at DESC, id DESC{limit}"
    );
    let mut statement = filter.bind_org(org_id, crate::db::query(&page_sql));
    if page_size > 0 {
        statement = statement
            .bind(i64::from(page_size))
            .bind(((page.max(1) - 1) as i64) * i64::from(page_size));
    }
    let rows = statement.fetch_all(pool).await?;
    let total = match rows.first() {
        Some(row) => row.get::<i64, _>("total"),
        None => filter
            .bind_org(
                org_id,
                crate::db::query(&format!("SELECT count(*) FROM audit_log{clause}")),
            )
            .fetch_one(pool)
            .await?
            .get(0),
    };
    Ok((rows.into_iter().map(map).collect(), total))
}

/// The audit fact a write produces, before it is stored. Built from the row's
/// two states, never from the arguments of the write. The documents are kept
/// as parsed values — the `audit_log` columns are JSONB, and a parsed document
/// binds to them without a second serialize round trip.
#[derive(Debug)]
pub struct AuditDocuments {
    pub org_id: i64,
    pub project_id: Option<i64>,
    pub entity_id: Option<String>,
    pub before: Option<serde_json::Value>,
    pub after: Option<serde_json::Value>,
    pub diff: serde_json::Value,
}

/// Column names that are never allowed into the trail, compared
/// case-insensitively. A credential is not a change: it is a secret, and a log
/// that outlives every other row is the last place to keep one.
const SENSITIVE_KEYS: [&str; 11] = [
    "password",
    "password_hash",
    "passwordhash",
    "token",
    "access_token",
    "access_token_hash",
    "refresh_token",
    "refresh_token_hash",
    "secret",
    "api_key",
    "api_secret",
];

/// Columns that describe the ROW rather than the EDIT. They change on every
/// write, so repeating them in the diff would bury the one field a reader is
/// looking for under four lines of bookkeeping. `deleted_at`/`deleted_by` are
/// deliberately NOT here: on a soft delete they are the only two columns that
/// move, and they are exactly what "when did this disappear, and who removed
/// it" is asked about.
const STRUCTURAL_KEYS: [&str; 8] = [
    "id",
    "org_id",
    "project_id",
    "created_at",
    "created_by",
    "updated_at",
    "updated_by",
    "version",
];

fn is_sensitive(key: &str) -> bool {
    SENSITIVE_KEYS.iter().any(|k| k.eq_ignore_ascii_case(key))
}

fn is_structural(key: &str) -> bool {
    STRUCTURAL_KEYS.iter().any(|k| k.eq_ignore_ascii_case(key))
}

/// Turn a row's before/after documents into the values the table stores, and
/// read the row's scope and identity out of them — the port of
/// `AuditTrail.Describe`.
///
/// <para>The diff is computed from the documents rather than described by the
/// caller, so it cannot disagree with the states stored beside it: a create
/// lists the fields the row actually carries, an update lists only the fields
/// whose value actually moved, and a delete lists what the soft delete
/// changed. Fields that are equal on both sides are skipped, which is what
/// makes the diff a record of the CHANGE and not a second copy of the row.</para>
///
/// <para>`org_id` is for the project-level tables, which carry `project_id`
/// but no `org_id` of their own — the tenant comes from the statement that
/// wrote the row, never from a second query that could disagree with it.</para>
pub fn describe(
    entity: &str,
    action: &str,
    before: Option<&serde_json::Value>,
    after: Option<&serde_json::Value>,
    org_id: Option<i64>,
) -> ApiResult<AuditDocuments> {
    // A credential column is redacted before anything is stored; the redaction
    // happens on a CLONE so the caller's document is never touched.
    let read = |document: Option<&serde_json::Value>| -> ApiResult<Option<serde_json::Map<String, serde_json::Value>>> {
        let Some(document) = document else {
            return Ok(None);
        };
        match document {
            serde_json::Value::Object(map) => {
                let mut redacted = map.clone();
                for key in redacted.keys().cloned().collect::<Vec<_>>() {
                    if is_sensitive(&key) {
                        redacted.insert(key, serde_json::Value::String("[redacted]".into()));
                    }
                }
                Ok(Some(redacted))
            }
            other => {
                tracing::error!(kind = %other, "a row document passed to the audit is not an object");
                Err(ApiError::new_internal(
                    "The row document passed to the audit must be a JSON object.",
                ))
            }
        }
    };

    let before = read(before)?;
    let after = read(after)?;
    if before.is_none() && after.is_none() {
        return Err(ApiError::new_internal(
            "An audit entry needs the state before or after the change; both were null.",
        ));
    }

    // The scope always comes from the newest state there is: after a create
    // only "after" exists, and after a delete only "after" says what the row
    // looks like now.
    let scope = after.as_ref().or(before.as_ref()).expect("checked above");
    let org = org_id
        .or_else(|| read_optional_i64(scope, "org_id"))
        .ok_or_else(|| {
            ApiError::new_internal(format!(
                "The '{entity}' row document has neither 'org_id' nor a caller-supplied \
                 organisation, so the audit entry cannot be scoped."
            ))
        })?;
    let project_id = read_optional_i64(scope, "project_id");
    let entity_id = read_entity_id(scope).or_else(|| before.as_ref().and_then(read_entity_id));

    let mut fields = serde_json::Map::new();
    match (&before, &after) {
        // A create has no previous state, so the fields it "set" are the ones
        // the new row actually carries — not the nulls it does not.
        (None, Some(after)) => {
            for (key, value) in after {
                if is_structural(key) || value.is_null() {
                    continue;
                }
                fields.insert(key.clone(), serde_json::json!({ "after": value }));
            }
        }
        (Some(before), Some(after)) => {
            // Union of both documents' keys, sorted — the ordinal sort the .NET
            // SortedSet gives, so a reader never sees the same diff twice in
            // two orders.
            let mut keys: std::collections::BTreeSet<&String> = before.keys().collect();
            keys.extend(after.keys());
            for key in keys {
                if is_structural(key) {
                    continue;
                }
                // JsonObject's indexer returns null for a missing key, so an
                // omitted column and an explicit JSON null are equal here too.
                let previous = before.get(key).cloned().unwrap_or(serde_json::Value::Null);
                let current = after.get(key).cloned().unwrap_or(serde_json::Value::Null);
                if previous == current {
                    continue;
                }
                fields.insert(
                    key.clone(),
                    serde_json::json!({
                        "before": previous,
                        "after": current,
                    }),
                );
            }
        }
        // A row that existed "before" and vanished entirely is not a state any
        // caller reaches: soft deletes keep the row with `deleted_at` set.
        (Some(_), None) => {
            return Err(ApiError::new_internal(
                "An audit entry needs the state after the change; it was null.",
            ));
        }
        (None, None) => unreachable!("checked above"),
    }

    let diff = serde_json::json!({
        "action": action,
        "entity": entity,
        "entityId": entity_id,
        "fields": fields,
    });

    Ok(AuditDocuments {
        org_id: org,
        project_id,
        entity_id,
        before: before.map(serde_json::Value::Object),
        after: after.map(serde_json::Value::Object),
        diff,
    })
}

/// One audit entry ready to be stored — what `AuditTrail.ForRow` builds.
pub fn for_row(
    entity: &str,
    action: &str,
    before: Option<&serde_json::Value>,
    after: Option<&serde_json::Value>,
    _actor_id: Option<i64>,
    org_id: Option<i64>,
) -> ApiResult<AuditDocuments> {
    describe(entity, action, before, after, org_id)
}

/// The entity id a document carries: `id` rendered the way .NET's
/// `ToJsonString` renders a JsonElement — a whole number without decimals.
fn read_entity_id(document: &serde_json::Map<String, serde_json::Value>) -> Option<String> {
    let id = document.get("id")?;
    Some(match id {
        serde_json::Value::Number(_) => id.to_string(),
        other => other.to_string(),
    })
}

fn read_optional_i64(
    document: &serde_json::Map<String, serde_json::Value>,
    column: &str,
) -> Option<i64> {
    match document.get(column)? {
        serde_json::Value::Number(number) => number.as_i64(),
        _ => None,
    }
}

/// Server-code only. The caller passes the SAME transaction as the business write.
/// The documents bind as parsed JSON — the columns are JSONB, and a `&str`
/// parameter is not a type PostgreSQL would accept for them here.
pub struct AuditRecord<'a> {
    pub org_id: i64,
    pub project_id: Option<i64>,
    pub operation_id: Option<&'a str>,
    pub entity: &'a str,
    pub entity_id: Option<&'a str>,
    pub action: &'a str,
    pub before: Option<serde_json::Value>,
    pub after: Option<serde_json::Value>,
    pub diff: serde_json::Value,
    pub actor_id: Option<i64>,
}

pub async fn record(
    connection: &mut PgConnection,
    record: AuditRecord<'_>,
) -> Result<(), ApiError> {
    let AuditRecord {
        org_id,
        project_id,
        operation_id,
        entity,
        entity_id,
        action,
        before,
        after,
        diff,
        actor_id,
    } = record;
    crate::db::query(
        "INSERT INTO audit_log
            (org_id, project_id, operation_id, entity, entity_id, action,
             before_json, after_json, diff_json, actor_id, created_by, updated_by)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $10, $10)",
    )
    .bind(org_id)
    .bind(project_id)
    .bind(operation_id)
    .bind(entity)
    .bind(entity_id)
    .bind(action)
    .bind(before)
    .bind(after)
    .bind(diff)
    .bind(actor_id)
    .execute(connection)
    .await?;
    Ok(())
}

pub fn ensure_admin(user: &CurrentUser) -> ApiResult<()> {
    if user.is_admin() {
        Ok(())
    } else {
        Err(ApiError::forbidden(
            "Your role (Operator) may not perform 'ManageUsers'. Ask an administrator if you need this.",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_are_bound_not_interpolated() {
        let filter = AuditFilter {
            entity: Some("app_user".into()),
            actor_id: Some(7),
            ..AuditFilter::default()
        };
        assert_eq!(
            filter.clause(),
            " WHERE org_id = $6 AND entity = $1 AND actor_id = $5"
        );
        assert_eq!(AuditFilter::default().clause(), " WHERE org_id = $6");
    }

    fn doc(text: &str) -> serde_json::Value {
        serde_json::from_str(text).unwrap()
    }

    const CREATE_DOC: &str = r#"{
        "id": 412, "project_id": 9, "heat_no": "H-1", "mtc_no": null,
        "created_at": "2026-01-01T00:00:00Z", "created_by": 3,
        "updated_at": "2026-01-01T00:00:00Z", "updated_by": 3, "version": 1
    }"#;

    #[test]
    fn a_create_lists_the_fields_the_row_carries() {
        let documents = describe("material", "create", None, Some(&doc(CREATE_DOC)), Some(1))
            .expect("describe");
        assert_eq!(documents.org_id, 1);
        assert_eq!(documents.project_id, Some(9));
        assert_eq!(documents.entity_id.as_deref(), Some("412"));
        assert!(documents.before.is_none());
        let diff = &documents.diff;
        assert_eq!(diff["action"], "create");
        assert_eq!(diff["entity"], "material");
        assert_eq!(diff["entityId"], "412");
        // Only heat_no carries a value: mtc_no is null and every structural
        // column is bookkeeping.
        let fields = diff["fields"].as_object().unwrap();
        assert_eq!(fields.len(), 1, "{fields:?}");
        assert_eq!(fields["heat_no"]["after"], "H-1");
    }

    #[test]
    fn an_update_lists_only_the_fields_that_moved() {
        let after = doc(r#"{"id":412,"project_id":9,"heat_no":"H-2","qty":5.0,"version":2}"#);
        let documents = describe(
            "material",
            "update",
            Some(&doc(CREATE_DOC)),
            Some(&after),
            Some(1),
        )
        .expect("describe");
        let diff = &documents.diff;
        let fields = diff["fields"].as_object().unwrap();
        // Two fields moved: heat_no changed and qty appeared. mtc_no is a key
        // the before document carries as null and the after document does not
        // carry at all — the indexer-equals-null rule treats those as equal,
        // so it is skipped rather than diffed as null-to-null.
        assert_eq!(fields.len(), 2, "{fields:?}");
        assert_eq!(fields["heat_no"]["before"], "H-1");
        assert_eq!(fields["heat_no"]["after"], "H-2");
        assert_eq!(fields["qty"]["before"], serde_json::Value::Null);
        assert_eq!(fields["qty"]["after"], 5.0);
        assert!(!fields.contains_key("mtc_no"));
    }

    #[test]
    fn a_delete_names_deleted_at_and_deleted_by() {
        // Structural keys skip the diff, but deleted_at/deleted_by are NOT in
        // that set — on a soft delete they are the only columns that move.
        let before = doc(r#"{"id":412,"deleted_at":null,"deleted_by":null,"heat_no":"H-1"}"#);
        let after =
            doc(r#"{"id":412,"deleted_at":"2026-11-28T00:00:00Z","deleted_by":3,"heat_no":"H-1"}"#);
        let documents =
            describe("material", "delete", Some(&before), Some(&after), Some(1)).expect("describe");
        let fields = documents.diff["fields"].as_object().unwrap();
        assert_eq!(fields.len(), 2, "{fields:?}");
        assert_eq!(fields["deleted_at"]["before"], serde_json::Value::Null);
        assert_eq!(fields["deleted_by"]["after"], 3);
    }

    #[test]
    fn a_credential_column_never_reaches_the_trail() {
        let after =
            doc(r#"{"id":7,"password":"hunter2","password_hash":"x","api_key":"k","name":"a"}"#);
        let documents =
            describe("app_user", "update", None, Some(&after), Some(1)).expect("describe");
        let fields = documents.diff["fields"].as_object().unwrap();
        assert_eq!(fields["password"]["after"], "[redacted]");
        assert_eq!(fields["password_hash"]["after"], "[redacted]");
        assert_eq!(fields["api_key"]["after"], "[redacted]");
        assert_eq!(fields["name"]["after"], "a");
        // The stored document itself is redacted, not just the diff.
        assert_eq!(documents.after.as_ref().unwrap()["password"], "[redacted]");
    }

    #[test]
    fn two_documents_without_a_state_between_them_are_a_bug() {
        let error = describe("material", "create", None, None, Some(1))
            .expect_err("an entry without documents must be refused");
        assert_eq!(error.code, "internal_error");
    }
}
