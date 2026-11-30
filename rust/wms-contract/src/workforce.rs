//! Company-wide workforce contracts: personal tasks, sent-notification history,
//! and metadata links for attached files.
//!
//! <para>These DTOs mirror `WorkforceContracts.cs`. Calendar dates stay
//! `NaiveDate`; instants stay `DateTime<Utc>`; nullable members remain present as
//! `null`, because .NET's default serializer does not omit them.</para>

use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The server's deadline bucket. The client never sends this value: the server
/// derives it through `wms_core::workforce::TaskDueRules`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub enum TaskDueBucket {
    Unreadable,
    Overdue,
    Today,
    Next7Days,
    NoDate,
}

impl TaskDueBucket {
    pub const ALL: [Self; 5] = [
        Self::Unreadable,
        Self::Overdue,
        Self::Today,
        Self::Next7Days,
        Self::NoDate,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unreadable => "Unreadable",
            Self::Overdue => "Overdue",
            Self::Today => "Today",
            Self::Next7Days => "Next7Days",
            Self::NoDate => "NoDate",
        }
    }
}

/// .NET emits UTC instants with trailing fractional zeroes removed. `chrono`'s
/// default chooses three/six/nine digits, which would turn `.120000Z` into
/// `.120Z` and break byte-level parity even though both instants are equal.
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

fn serialize_utc<S>(value: &DateTime<Utc>, serializer: S) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    serializer.serialize_str(&format_dotnet_utc(*value))
}

fn serialize_nullable_utc<S>(
    value: &Option<DateTime<Utc>>,
    serializer: S,
) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    match value {
        Some(value) => serializer.serialize_str(&format_dotnet_utc(*value)),
        None => serializer.serialize_none(),
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TaskDto {
    pub id: i64,
    pub title: String,
    pub notes: Option<String>,
    #[serde(rename = "dueDate")]
    pub due_date: Option<NaiveDate>,
    pub status: String,
    #[serde(rename = "doneAt", serialize_with = "serialize_nullable_utc")]
    pub done_at: Option<DateTime<Utc>>,
    #[serde(rename = "entityRef", alias = "EntityRef")]
    pub entity_ref: Option<String>,
    pub priority: String,
    #[serde(rename = "folderRel")]
    pub folder_rel: Option<String>,
    #[serde(rename = "folderCreatedAt", serialize_with = "serialize_nullable_utc")]
    pub folder_created_at: Option<DateTime<Utc>>,
    #[serde(rename = "dueBucket")]
    pub due_bucket: TaskDueBucket,
    #[serde(rename = "createdAt", serialize_with = "serialize_utc")]
    pub created_at: DateTime<Utc>,
    #[serde(rename = "createdBy")]
    pub created_by: Option<i64>,
    #[serde(rename = "updatedAt", serialize_with = "serialize_utc")]
    pub updated_at: DateTime<Utc>,
    #[serde(rename = "updatedBy")]
    pub updated_by: Option<i64>,
    pub version: i32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CreateTaskRequest {
    /// Missing and null both reach the pure rule, as .NET's record binding does.
    #[serde(alias = "Title", default)]
    pub title: Option<String>,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(rename = "dueDate", default)]
    pub due_date: Option<NaiveDate>,
    #[serde(default)]
    pub priority: Option<String>,
    #[serde(rename = "entityRef", alias = "EntityRef", default)]
    pub entity_ref: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UpdateTaskRequest {
    pub version: i32,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(rename = "dueDate", default)]
    pub due_date: Option<NaiveDate>,
    #[serde(default)]
    pub priority: Option<String>,
    #[serde(rename = "entityRef", alias = "EntityRef", default)]
    pub entity_ref: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SetTaskDoneRequest {
    pub version: i32,
    pub done: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SetTaskFolderRequest {
    pub version: i32,
    #[serde(rename = "folderRel")]
    pub folder_rel: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AttachmentDto {
    pub id: i64,
    #[serde(rename = "certificateId")]
    pub certificate_id: Option<i64>,
    #[serde(rename = "welderId")]
    pub welder_id: Option<i64>,
    pub kind: Option<String>,
    #[serde(rename = "relPath")]
    pub rel_path: String,
    #[serde(rename = "blobSha256")]
    pub blob_sha256: Option<String>,
    #[serde(rename = "sizeBytes")]
    pub size_bytes: Option<i64>,
    #[serde(rename = "contentType")]
    pub content_type: Option<String>,
    #[serde(rename = "createdAt", serialize_with = "serialize_utc")]
    pub created_at: DateTime<Utc>,
    #[serde(rename = "createdBy")]
    pub created_by: Option<i64>,
    #[serde(rename = "updatedAt", serialize_with = "serialize_utc")]
    pub updated_at: DateTime<Utc>,
    #[serde(rename = "updatedBy")]
    pub updated_by: Option<i64>,
    pub version: i32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CreateAttachmentRequest {
    #[serde(rename = "welderId", default)]
    pub welder_id: Option<i64>,
    #[serde(rename = "certificateId", default)]
    pub certificate_id: Option<i64>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(rename = "relPath", default)]
    pub rel_path: Option<String>,
    #[serde(rename = "blobSha256", default)]
    pub blob_sha256: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UpdateAttachmentRequest {
    pub version: i32,
    #[serde(rename = "welderId", default)]
    pub welder_id: Option<i64>,
    #[serde(rename = "certificateId", default)]
    pub certificate_id: Option<i64>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(rename = "relPath", default)]
    pub rel_path: Option<String>,
    #[serde(rename = "blobSha256", default)]
    pub blob_sha256: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NotificationDto {
    pub id: i64,
    #[serde(rename = "welderId")]
    pub welder_id: Option<i64>,
    #[serde(rename = "certId")]
    pub cert_id: Option<i64>,
    #[serde(rename = "taskId")]
    pub task_id: Option<i64>,
    #[serde(rename = "dueDate")]
    pub due_date: Option<NaiveDate>,
    #[serde(rename = "notificationType")]
    pub notification_type: String,
    pub title: String,
    pub message: String,
    #[serde(rename = "sentAt", serialize_with = "serialize_utc")]
    pub sent_at: DateTime<Utc>,
    #[serde(rename = "dismissedAt", serialize_with = "serialize_nullable_utc")]
    pub dismissed_at: Option<DateTime<Utc>>,
    #[serde(rename = "rescheduledAt", serialize_with = "serialize_nullable_utc")]
    pub rescheduled_at: Option<DateTime<Utc>>,
    #[serde(rename = "sentBy")]
    pub sent_by: Option<i64>,
    #[serde(rename = "createdAt", serialize_with = "serialize_utc")]
    pub created_at: DateTime<Utc>,
    #[serde(rename = "createdBy")]
    pub created_by: Option<i64>,
    #[serde(rename = "updatedAt", serialize_with = "serialize_utc")]
    pub updated_at: DateTime<Utc>,
    #[serde(rename = "updatedBy")]
    pub updated_by: Option<i64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DismissNotificationRequest {
    /// .NET supplies the server clock when this instant is null.
    pub at: Option<DateTime<Utc>>,
}

/// The DELETE body shared by tasks and attachments (named `DeleteRequest` by the
/// .NET endpoints).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeleteWorkforceRequest {
    pub version: i32,
}

/// A full conflict.current document, including the server-owned due bucket.
/// Serialized as an object rather than a parsed JSON string like .NET's
/// `object current`; both representations describe the same row.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum WorkforceConflictCurrent {
    Task(TaskDto),
    Attachment(AttachmentDto),
    Value(Value),
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workforce_dates_and_instants_keep_their_dotnet_wire_types() {
        let task: TaskDto = serde_json::from_value(serde_json::json!({
            "id": 7,
            "title": "Review scan",
            "notes": null,
            "dueDate": "2026-11-29",
            "status": "Open",
            "doneAt": null,
            "entityRef": null,
            "priority": "Normal",
            "folderRel": null,
            "folderCreatedAt": null,
            "dueBucket": "Today",
            "createdAt": "2026-11-29T09:45:37.12Z",
            "createdBy": 3,
            "updatedAt": "2026-11-29T09:45:37.12Z",
            "updatedBy": 3,
            "version": 1
        }))
        .unwrap();
        assert_eq!(
            task.due_date,
            Some(NaiveDate::from_ymd_opt(2026, 11, 29).unwrap())
        );
        assert_eq!(task.due_bucket, TaskDueBucket::Today);
        assert_eq!(task.done_at, None);
        assert_eq!(
            task.created_at,
            DateTime::parse_from_rfc3339("2026-11-29T09:45:37.12Z")
                .unwrap()
                .with_timezone(&Utc)
        );

        let value = serde_json::to_value(task).unwrap();
        assert_eq!(value["dueDate"], "2026-11-29");
        assert_eq!(value["dueBucket"], "Today");
        assert_eq!(value["createdAt"], "2026-11-29T09:45:37.12Z");
        assert_eq!(value["doneAt"], Value::Null);
    }

    #[test]
    fn nullable_attachment_fields_are_present_and_requests_accept_camel_case() {
        let request: CreateAttachmentRequest = serde_json::from_value(serde_json::json!({
            "welderId": 5,
            "certificateId": null,
            "blobSha256": "0123456789abcdef",
            "relPath": "legacy/scan.pdf"
        }))
        .unwrap();
        assert_eq!(request.welder_id, Some(5));
        assert_eq!(request.rel_path.as_deref(), Some("legacy/scan.pdf"));

        let dto = AttachmentDto {
            id: 1,
            certificate_id: None,
            welder_id: Some(5),
            kind: None,
            rel_path: "W-5".into(),
            blob_sha256: None,
            size_bytes: None,
            content_type: None,
            created_at: DateTime::parse_from_rfc3339("2026-11-29T00:00:00Z")
                .unwrap()
                .with_timezone(&Utc),
            created_by: None,
            updated_at: DateTime::parse_from_rfc3339("2026-11-29T00:00:00Z")
                .unwrap()
                .with_timezone(&Utc),
            updated_by: None,
            version: 1,
        };
        let value = serde_json::to_value(dto).unwrap();
        for key in [
            "certificateId",
            "kind",
            "blobSha256",
            "sizeBytes",
            "contentType",
            "createdBy",
        ] {
            assert_eq!(value[key], Value::Null, "{key} stays present");
        }
    }

    #[test]
    fn notification_uses_cert_id_and_optional_server_supplied_stamp() {
        let request: DismissNotificationRequest =
            serde_json::from_str("{}").expect("empty dismissal body");
        assert_eq!(request.at, None);
        let dto: NotificationDto = serde_json::from_value(serde_json::json!({
            "id": 9,
            "welderId": null,
            "certId": 4,
            "taskId": null,
            "dueDate": "2026-12-01",
            "notificationType": "EXPIRY_ALERT",
            "title": "Expiring",
            "message": "Renew this certificate.",
            "sentAt": "2026-11-29T00:00:00Z",
            "dismissedAt": null,
            "rescheduledAt": null,
            "sentBy": 3,
            "createdAt": "2026-11-29T00:00:00Z",
            "createdBy": 3,
            "updatedAt": "2026-11-29T00:00:00Z",
            "updatedBy": 3
        }))
        .unwrap();
        assert_eq!(dto.cert_id, Some(4));
        assert_eq!(
            dto.due_date,
            Some(NaiveDate::from_ymd_opt(2026, 12, 1).unwrap())
        );
    }
}
