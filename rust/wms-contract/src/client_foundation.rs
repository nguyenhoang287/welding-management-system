//! Identity and change-feed contracts shared by both WMS servers.
//!
//! <para>The original `CurrentUser` described only identity. `/api/v1/me` also
//! answers what that identity may do, and a client that drops those capabilities
//! either reimplements authorization or hides actions the user is allowed to
//! take. `MeResponse` keeps the server's answer intact.</para>

use crate::time::serialize as wire_time;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::CurrentUser;

/// The company capabilities returned by `/api/v1/me`.
///
/// <para>These are display hints from the server, not a replacement for the
/// endpoint's permission gate. A stale hint may show a button; it can never grant
/// access to data.</para>
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MeCapabilities {
    #[serde(rename = "manageUsers")]
    pub manage_users: bool,
    #[serde(rename = "managePeople")]
    pub manage_people: bool,
    #[serde(rename = "manageTasks")]
    pub manage_tasks: bool,
    #[serde(rename = "exportSensitive")]
    pub export_sensitive: bool,
    #[serde(rename = "restoreBackup")]
    pub restore_backup: bool,
    #[serde(rename = "deleteProject")]
    pub delete_project: bool,
    #[serde(rename = "clearData")]
    pub clear_data: bool,
}

/// The complete `/api/v1/me` response. Flattening `CurrentUser` keeps one
/// definition of the identity wire shape while adding the server-owned `can`
/// block around it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MeResponse {
    #[serde(flatten)]
    pub user: CurrentUser,
    pub can: MeCapabilities,
}

impl MeResponse {
    pub fn into_parts(self) -> (CurrentUser, MeCapabilities) {
        (self.user, self.can)
    }
}

/// One "something changed" notice. The feed deliberately carries no row data;
/// the client invalidates cached reads and fetches their normal endpoint shape.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChangeEntry {
    pub entity: String,
    pub id: i64,
    #[serde(rename = "projectCode")]
    pub project_code: Option<String>,
    #[serde(rename = "updatedAt")]
    #[serde(serialize_with = "wire_time")]
    pub updated_at: DateTime<Utc>,
    pub deleted: bool,
}

/// One page of the company or project change feed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChangesResult {
    pub changes: Vec<ChangeEntry>,
    #[serde(rename = "serverTime")]
    #[serde(serialize_with = "wire_time")]
    pub server_time: DateTime<Utc>,
    #[serde(rename = "hasMore")]
    pub has_more: bool,
    /// Stored and replayed verbatim. Only a COMPLETE page may advance the
    /// persisted cursor; a truncated answer's clock is ahead of unseen rows.
    #[serde(rename = "nextCursor")]
    pub next_cursor: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::UserRole;

    #[test]
    fn me_response_keeps_the_seven_company_capabilities_on_the_wire() {
        let response: MeResponse = serde_json::from_value(serde_json::json!({
            "id": 7,
            "orgId": 2,
            "username": "admin",
            "displayName": "Administrator",
            "role": "Admin",
            "authenticationMethod": "Password",
            "projectCodes": ["W2M"],
            "can": {
                "manageUsers": true,
                "managePeople": false,
                "manageTasks": true,
                "exportSensitive": false,
                "restoreBackup": true,
                "deleteProject": false,
                "clearData": true
            }
        }))
        .unwrap();

        assert_eq!(response.user.role, UserRole::Admin);
        assert!(response.can.manage_users);
        assert!(!response.can.manage_people);
        assert!(response.can.manage_tasks);
        assert!(!response.can.export_sensitive);
        assert!(response.can.restore_backup);
        assert!(!response.can.delete_project);
        assert!(response.can.clear_data);

        // Serialization is the same shape too: a restored session can be exposed
        // to a host without stripping the capabilities from the response.
        let value = serde_json::to_value(&response).unwrap();
        assert_eq!(value["can"].as_object().unwrap().len(), 7);
        assert_eq!(value["can"]["managePeople"], false);
        assert!(value.get("user").is_none(), "identity stays flattened");
    }

    #[test]
    fn changes_use_the_dotnet_keyset_envelope() {
        let page: ChangesResult = serde_json::from_value(serde_json::json!({
            "changes": [{
                "entity": "welder_employment",
                "id": 4,
                "projectCode": null,
                "updatedAt": "2026-11-29T09:00:00Z",
                "deleted": false
            }],
            "serverTime": "2026-11-29T09:01:00Z",
            "hasMore": true,
            "nextCursor": "opaque-keyset"
        }))
        .unwrap();
        assert!(page.has_more);
        assert_eq!(page.next_cursor.as_deref(), Some("opaque-keyset"));
        assert_eq!(page.changes[0].entity, "welder_employment");
        assert!(page.changes[0].project_code.is_none());
    }
}
