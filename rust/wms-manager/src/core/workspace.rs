//! Data shared by the Manager's project/user/role/session pages.
//!
//! <para>These are projections for the administration UI, not API contracts. A
//! picker receives only the fields it needs; password hashes and token hashes are
//! never part of a projection.</para>

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use wms_core::security::{AppRole, is_known as is_permission_known};

use super::Result;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ProjectLite {
    pub id: i64,
    pub code: String,
    pub name: String,
    pub member_count: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AppRoleLite {
    pub id: i64,
    pub name: String,
    pub is_active: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AppRoleRecord {
    pub id: i64,
    pub key: String,
    pub name: String,
    pub description: String,
    pub is_system: bool,
    pub is_active: bool,
    pub permissions: Vec<String>,
    pub member_count: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AppUserLite {
    pub id: i64,
    pub username: String,
    pub display_name: String,
    pub is_active: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AppUser {
    pub id: i64,
    pub username: String,
    pub display_name: String,
    pub role: AppRole,
    pub is_active: bool,
    pub failed_attempts: i32,
    pub locked_until: Option<DateTime<Utc>>,
    pub last_login_at: Option<DateTime<Utc>>,
    pub version: i64,
    pub project_codes: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Membership {
    pub user_id: i64,
    pub username: String,
    pub display_name: String,
    pub role_id: i64,
    pub role_name: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct UserProject {
    pub project_id: i64,
    pub code: String,
    pub name: String,
    pub role_id: i64,
    pub role_name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct OperatorSession {
    pub id: i64,
    pub user_id: i64,
    pub username: String,
    pub device_label: Option<String>,
    pub issued_at: DateTime<Utc>,
    pub last_used_at: Option<DateTime<Utc>>,
    pub access_expires_at: DateTime<Utc>,
    pub refresh_expires_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WorkspaceAudit {
    pub id: i64,
    pub entity: String,
    pub entity_id: String,
    pub action: String,
    pub actor_name: Option<String>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WorkspaceAuditPage {
    pub items: Vec<WorkspaceAudit>,
    pub page: u32,
    pub page_size: u32,
    pub total: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppUserUpdateOutcome {
    Updated,
    NotFound,
    WouldLockOutAdmins,
}

pub(crate) fn known_permissions(permissions: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut keys: Vec<_> = permissions
        .into_iter()
        .filter(|key| is_permission_known(key))
        .collect();
    keys.sort();
    keys.dedup();
    keys
}

pub(crate) fn sanitized_role_name(name: &str) -> Result<String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("Enter a project role name.".into());
    }
    if name.chars().count() > 80 {
        return Err("Project role names may contain at most 80 characters.".into());
    }
    Ok(name.to_string())
}

pub(crate) fn sanitized_display_name(name: &str) -> Result<String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("Enter a display name.".into());
    }
    if name.chars().count() > 200 {
        return Err("Display names may contain at most 200 characters.".into());
    }
    Ok(name.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn admin_projections_never_carry_secret_hashes() {
        let user = serde_json::to_value(AppUser {
            id: 7,
            username: "operator".into(),
            display_name: "Operator".into(),
            role: wms_core::security::AppRole::Operator,
            is_active: true,
            failed_attempts: 0,
            locked_until: None,
            last_login_at: None,
            version: 1,
            project_codes: vec!["W2M".into()],
        })
        .unwrap();
        for key in [
            "passwordHash",
            "password_hash",
            "tokenHash",
            "refreshTokenHash",
        ] {
            assert!(user.get(key).is_none(), "account projection leaked {key}");
        }

        let stamp = chrono::Utc::now();
        let session = serde_json::to_value(OperatorSession {
            id: 3,
            user_id: 7,
            username: "operator".into(),
            device_label: Some("Office".into()),
            issued_at: stamp,
            last_used_at: None,
            access_expires_at: stamp,
            refresh_expires_at: stamp,
        })
        .unwrap();
        for key in [
            "accessTokenHash",
            "refreshTokenHash",
            "tokenHash",
            "accessToken",
            "refreshToken",
        ] {
            assert!(
                session.get(key).is_none(),
                "session projection leaked {key}"
            );
        }
        assert_eq!(session["isCurrent"], serde_json::Value::Null);
    }

    #[test]
    fn permission_rows_outside_the_code_catalogue_are_discarded() {
        assert_eq!(
            known_permissions([
                "quality.view".into(),
                "invented.grant".into(),
                "quality.view".into(),
            ]),
            ["quality.view"]
        );
    }

    #[test]
    fn role_and_display_names_are_trimmed_and_bounded() {
        assert_eq!(sanitized_role_name("  QC  ").unwrap(), "QC");
        assert!(sanitized_role_name("   ").is_err());
        assert!(sanitized_display_name("").is_err());
        assert!(sanitized_role_name(&"x".repeat(81)).is_err());
    }
}
