//! Account-management contracts shared by the .NET and Rust servers.
//!
//! <para>These are the `UserSummary`, create/update/password and `SessionSummary`
//! shapes from `AuthContracts.cs`. Nullable members stay present as `null`, and
//! missing request fields reach the service rule as `null`, matching minimal API
//! record binding rather than turning an empty username into a deserializer error.</para>

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::UserRole;

/// One account as the user-management screen lists it. There is deliberately no
/// password hash or token in this shape.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UserSummary {
    pub id: i64,
    pub username: String,
    #[serde(rename = "displayName")]
    pub display_name: String,
    pub role: UserRole,
    #[serde(rename = "isActive")]
    pub is_active: bool,
    #[serde(rename = "failedAttempts")]
    pub failed_attempts: i32,
    #[serde(rename = "lockedUntil", serialize_with = "serialize_utc")]
    pub locked_until: Option<DateTime<Utc>>,
    #[serde(rename = "lastLoginAt", serialize_with = "serialize_utc")]
    pub last_login_at: Option<DateTime<Utc>>,
    #[serde(rename = "projectCodes")]
    pub project_codes: Vec<String>,
}

/// Create a local account. The password is hashed before it reaches PostgreSQL.
#[derive(Debug, Clone, Deserialize)]
pub struct CreateUserRequest {
    #[serde(alias = "Username", default)]
    pub username: Option<String>,
    #[serde(rename = "displayName", alias = "DisplayName", default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub password: Option<String>,
    #[serde(default)]
    pub role: Option<UserRole>,
    #[serde(rename = "projectCodes", default)]
    pub project_codes: Option<Vec<String>>,
}

/// Change an account. A null field is left alone; a present `projectCodes` list
/// replaces the whole grant list, including an explicit empty list.
#[derive(Debug, Clone, Deserialize)]
pub struct UpdateUserRequest {
    #[serde(rename = "displayName", default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub role: Option<UserRole>,
    #[serde(rename = "isActive", default)]
    pub is_active: Option<bool>,
    #[serde(rename = "projectCodes", default)]
    pub project_codes: Option<Vec<String>>,
}

/// The current password is required even for an administrator changing somebody
/// else's password, exactly as `AccountService.ChangePasswordAsync` enforces it.
#[derive(Debug, Clone, Deserialize)]
pub struct ChangePasswordRequest {
    #[serde(rename = "currentPassword", default)]
    pub current_password: Option<String>,
    #[serde(rename = "newPassword", default)]
    pub new_password: Option<String>,
}

/// One live session shown by the "where am I signed in" screen. Token hashes are
/// intentionally not part of the contract.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionSummary {
    pub id: i64,
    #[serde(rename = "deviceLabel")]
    pub device_label: String,
    #[serde(rename = "issuedAt", serialize_with = "serialize_present_utc")]
    pub issued_at: DateTime<Utc>,
    #[serde(rename = "accessExpiresAt", serialize_with = "serialize_present_utc")]
    pub access_expires_at: DateTime<Utc>,
    #[serde(rename = "refreshExpiresAt", serialize_with = "serialize_present_utc")]
    pub refresh_expires_at: DateTime<Utc>,
    #[serde(rename = "lastUsedAt", serialize_with = "serialize_utc")]
    pub last_used_at: Option<DateTime<Utc>>,
    #[serde(rename = "isCurrent")]
    pub is_current: bool,
}

/// .NET's UTC serializer removes trailing fractional zeroes. PostgreSQL stores
/// microseconds, so six digits are sufficient for these account/session rows.
fn format_dotnet_utc(value: DateTime<Utc>) -> String {
    let text = value.to_rfc3339_opts(chrono::SecondsFormat::Micros, true);
    let Some((seconds, fraction)) = text.split_once('.') else {
        return text;
    };
    let fraction = fraction.trim_end_matches('Z').trim_end_matches('0');
    if fraction.is_empty() {
        format!("{seconds}Z")
    } else {
        format!("{seconds}.{fraction}Z")
    }
}

fn serialize_present_utc<S>(value: &DateTime<Utc>, serializer: S) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    serializer.serialize_str(&format_dotnet_utc(*value))
}

fn serialize_utc<S>(value: &Option<DateTime<Utc>>, serializer: S) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    match value {
        Some(value) => serializer.serialize_str(&format_dotnet_utc(*value)),
        None => serializer.serialize_none(),
    }
}

/// The successful create response is `201 Created` with a Location header and
/// only the new id in its body, not the account-management mutation envelope.
#[derive(Debug, Clone, Serialize)]
pub struct CreateUserResponse {
    pub id: i64,
}

/// The password change audit carries no old/new credential material. Keeping the
/// event typed prevents a future caller from accidentally adding request fields.
#[derive(Debug, Clone)]
pub struct PasswordChangedAudit {
    pub user_id: i64,
    pub actor_id: i64,
}

impl PasswordChangedAudit {
    pub fn into_value(self) -> Value {
        serde_json::json!({
            "userId": self.user_id,
            "actorId": self.actor_id,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nullable_instants_remain_present_and_use_dotnet_fraction_format() {
        let summary = UserSummary {
            id: 7,
            username: "operator".into(),
            display_name: "Operator".into(),
            role: UserRole::Operator,
            is_active: true,
            failed_attempts: 0,
            locked_until: None,
            last_login_at: Some(
                DateTime::parse_from_rfc3339("2026-11-29T09:45:37.120000Z")
                    .unwrap()
                    .with_timezone(&Utc),
            ),
            project_codes: vec![],
        };
        let value = serde_json::to_value(summary).unwrap();
        assert_eq!(value["lockedUntil"], Value::Null);
        assert_eq!(value["lastLoginAt"], "2026-11-29T09:45:37.12Z");
        assert!(value.get("passwordHash").is_none());
    }

    #[test]
    fn session_summary_keeps_the_dotnet_wire_shape() {
        let stamp = DateTime::parse_from_rfc3339("2026-11-29T09:45:37.120000Z")
            .unwrap()
            .with_timezone(&Utc);
        let session = SessionSummary {
            id: 5,
            device_label: "Unknown device".into(),
            issued_at: stamp,
            access_expires_at: stamp,
            refresh_expires_at: stamp,
            last_used_at: None,
            is_current: false,
        };
        let value = serde_json::to_value(session).unwrap();
        assert_eq!(value["deviceLabel"], "Unknown device");
        assert_eq!(value["issuedAt"], "2026-11-29T09:45:37.12Z");
        assert_eq!(value["lastUsedAt"], Value::Null);
        assert_eq!(value["isCurrent"], false);
        assert!(value.get("tokenHash").is_none());
        assert!(value.get("device_label").is_none());
    }

    #[test]
    fn missing_create_fields_reach_validation_as_none() {
        let request: CreateUserRequest = serde_json::from_str("{}").unwrap();
        assert!(request.username.is_none());
        assert!(request.display_name.is_none());
        assert!(request.password.is_none());
        assert!(request.role.is_none());
    }

    #[test]
    fn an_explicit_empty_grant_list_is_not_treated_as_absent() {
        let request: UpdateUserRequest = serde_json::from_str(r#"{"projectCodes":[]}"#).unwrap();
        assert_eq!(request.project_codes, Some(Vec::new()));
    }
}
