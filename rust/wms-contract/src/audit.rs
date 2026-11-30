//! The append-only audit trail, as the list/get endpoints return it.
//!
//! <para>`beforeJson`, `afterJson` and `diffJson` stay strings because that is the
//! established wire contract. Turning them into `serde_json::Value` would change
//! formatting and force every screen to decode the same documents again.</para>

use crate::time::serialize as wire_time;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AuditDto {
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
    #[serde(serialize_with = "wire_time")]
    pub created_at: DateTime<Utc>,
    #[serde(rename = "createdBy")]
    pub created_by: Option<i64>,
    #[serde(rename = "updatedAt")]
    #[serde(serialize_with = "wire_time")]
    pub updated_at: DateTime<Utc>,
    #[serde(rename = "updatedBy")]
    pub updated_by: Option<i64>,
}

/// Optional filters accepted by `GET /api/v1/audit`. Missing values stay absent
/// from the query rather than becoming empty-string filters.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct AuditFilter {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entity: Option<String>,
    #[serde(rename = "entityId", skip_serializing_if = "Option::is_none")]
    pub entity_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    #[serde(rename = "operationId", skip_serializing_if = "Option::is_none")]
    pub operation_id: Option<String>,
    #[serde(rename = "actorId", skip_serializing_if = "Option::is_none")]
    pub actor_id: Option<i64>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audit_entry_keeps_nullable_json_documents_as_text() {
        let entry: AuditDto = serde_json::from_value(serde_json::json!({
            "id": 12,
            "projectId": null,
            "operationId": "op-1",
            "entity": "welder",
            "entityId": "7",
            "action": "update",
            "beforeJson": "{\"version\": 2}",
            "afterJson": null,
            "diffJson": "{\"version\": [2, 3]}",
            "actorId": 4,
            "createdAt": "2026-11-29T09:00:00.12Z",
            "createdBy": 4,
            "updatedAt": "2026-11-29T09:00:00.12Z",
            "updatedBy": 4
        }))
        .unwrap();

        assert_eq!(entry.before_json.as_deref(), Some("{\"version\": 2}"));
        assert!(entry.after_json.is_none());
        assert_eq!(entry.diff_json, "{\"version\": [2, 3]}");
        let value = serde_json::to_value(entry).unwrap();
        assert_eq!(value["projectId"], serde_json::Value::Null);
        assert_eq!(value["beforeJson"], "{\"version\": 2}");
        assert_eq!(value["afterJson"], serde_json::Value::Null);
    }
}
