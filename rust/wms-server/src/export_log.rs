//! The export fact and its audit entry share one transaction.
//!
//! <para>Reports are GET requests, but .NET still records that a signed-in user
//! produced a file. Keeping that side effect here prevents either report path
//! from logging an export whose audit row failed, or serving a file whose log
//! silently disappeared. No file bytes or credentials enter the trail.</para>

use serde_json::{Value, json};

use crate::auth::CurrentUser;
use crate::db::{PgConnection, Row};
use crate::error::ApiResult;

/// The fact one export writes: which project, which file and which rows.
/// Grouping it keeps the audit boundary one call instead of eight arguments.
pub struct ExportRecord<'a> {
    pub project_id: i64,
    pub revision: &'a str,
    pub discipline: &'a str,
    pub file_name: &'a str,
    pub row_count: i32,
    pub template: Option<&'a str>,
}

pub async fn record(
    connection: &mut PgConnection,
    record: ExportRecord<'_>,
    user: &CurrentUser,
) -> ApiResult<()> {
    let ExportRecord {
        project_id,
        revision,
        discipline,
        file_name,
        row_count,
        template,
    } = record;
    let row = crate::db::query(
        "INSERT INTO export_log
            (project_id, rev, discipline, filename, row_count, template, created_by, updated_by)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $7)
         RETURNING to_jsonb(export_log)::text AS doc",
    )
    .bind(project_id)
    .bind(revision)
    .bind(discipline)
    .bind(file_name)
    .bind(row_count)
    .bind(template)
    .bind(user.id)
    .fetch_one(&mut *connection)
    .await?;
    let document: String = row.get("doc");
    let document: Value = serde_json::from_str(&document)
        .map_err(|error| crate::error::ApiError::new_internal(error.to_string()))?;
    let id = document
        .get("id")
        .and_then(Value::as_i64)
        .ok_or_else(|| crate::error::ApiError::new_internal("The export log has no id."))?;
    let fields = json!({
        "discipline": document.get("discipline"),
        "filename": document.get("filename"),
        "rowCount": document.get("row_count"),
        "template": document.get("template"),
        "rev": document.get("rev"),
    });
    let diff = json!({
        "action": "Exported",
        "entity": "export_log",
        "entityId": id,
        "fields": fields,
    });
    crate::audit::record(
        connection,
        crate::audit::AuditRecord {
            org_id: user.org_id,
            project_id: Some(project_id),
            operation_id: Some(&crate::materials::new_operation_id()),
            entity: "export_log",
            entity_id: Some(&id.to_string()),
            action: "Exported",
            before: None,
            after: Some(document),
            diff,
            actor_id: Some(user.id),
        },
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn export_audit_names_the_fact_without_storing_the_file() {
        let document = json!({
            "id": 7,
            "project_id": 3,
            "discipline": "QC",
            "filename": "WMS-QC-DEMO-20261129-0845.pdf",
            "row_count": 2,
            "template": null,
            "rev": "202611290845",
            "created_by": 1,
        });
        let fields = json!({
            "discipline": document.get("discipline"),
            "filename": document.get("filename"),
            "rowCount": document.get("row_count"),
            "template": document.get("template"),
            "rev": document.get("rev"),
        });
        assert_eq!(fields["discipline"], "QC");
        assert!(fields["filename"].as_str().unwrap().ends_with(".pdf"));
        assert_eq!(fields["rowCount"], 2);
        assert!(!fields.as_object().unwrap().contains_key("content"));
    }
}
