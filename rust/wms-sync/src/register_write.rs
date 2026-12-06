//! Queued writes for the four registers: materials, drawings, welders,
//! certificates.
//!
//! <para>One type instead of four because the four are the same shape — a
//! version-checked row write on a register — and four near-identical types would
//! drift: the delete of one would carry the version and the delete of another
//! would forget it, and "somebody else changed this row" would only work on half
//! the screens.</para>
//!
//! <para>Every write is queued rather than sent directly. A row typed during a
//! network drop must reach the server later, exactly once, and the only thing that
//! guarantees that is the outbox.</para>

use crate::{OutboxEntry, OutboxStatus};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Which register a write belongs to. Only used to pick the address; the body is
/// the caller's typed request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegisterTarget {
    Material,
    Drawing,
    Welder,
    Certificate,
    Wps,
    WpsRevision,
    WpsFile,
}

impl RegisterTarget {
    /// The path a CREATE of this register posts to. Project-scoped registers name
    /// the project; the two company-wide ones do not.
    ///
    /// <para>A certificate is created UNDER its welder (`/welders/{id}/certificates`),
    /// not at the certificate collection. That is the server's shape, and posting to
    /// the collection would be a 405 nobody could explain. `parent_id` carries that
    /// welder; it is required for a certificate and ignored for everything
    /// else.</para>
    pub fn create_path(self, project_code: Option<&str>, parent_id: Option<i64>) -> Option<String> {
        match self {
            RegisterTarget::Material => project_code
                .map(|code| format!("/api/v1/projects/{}/materials", urlencoding::encode(code))),
            RegisterTarget::Drawing => project_code
                .map(|code| format!("/api/v1/projects/{}/drawings", urlencoding::encode(code))),
            RegisterTarget::Welder => Some("/api/v1/welders".into()),
            RegisterTarget::Certificate => {
                parent_id.map(|welder| format!("/api/v1/welders/{welder}/certificates"))
            }
            RegisterTarget::Wps => project_code
                .map(|code| format!("/api/v1/projects/{}/wps", urlencoding::encode(code))),
            RegisterTarget::WpsRevision => {
                parent_id.map(|document| format!("/api/v1/wps/{document}/revisions"))
            }
            // A file is only ever deleted by id; it is never created here
            // (upload is multipart and stays outside the outbox).
            RegisterTarget::WpsFile => None,
        }
    }

    /// The global address of one row. Every register has one, and using it keeps a
    /// PATCH/DELETE from needing the project in the path — which matters because
    /// the row may be reachable from another screen that never knew the project.
    pub fn row_path(self, id: i64) -> String {
        match self {
            RegisterTarget::Material => format!("/api/v1/materials/{id}"),
            RegisterTarget::Drawing => format!("/api/v1/drawings/{id}"),
            RegisterTarget::Welder => format!("/api/v1/welders/{id}"),
            RegisterTarget::Certificate => format!("/api/v1/certificates/{id}"),
            RegisterTarget::Wps => format!("/api/v1/wps/{id}"),
            RegisterTarget::WpsRevision => format!("/api/v1/wps/revisions/{id}"),
            RegisterTarget::WpsFile => format!("/api/v1/wps/files/{id}"),
        }
    }

    /// The resource name the server puts in a 409 body. Used only for the message
    /// the queue screen shows, never to decide anything.
    pub fn label(self) -> &'static str {
        match self {
            RegisterTarget::Material => "material",
            RegisterTarget::Drawing => "drawing",
            RegisterTarget::Welder => "welder",
            RegisterTarget::Certificate => "certificate",
            RegisterTarget::Wps => "wps",
            RegisterTarget::WpsRevision => "wps revision",
            RegisterTarget::WpsFile => "wps file",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingRegisterWrite {
    pub id: String,
    pub idempotency_key: String,
    pub resource_key: String,
    pub method: String,
    pub path: String,
    /// The project whose cached registers this write makes stale. Required for a
    /// row write through the GLOBAL address, whose path names no project — without
    /// it, `PATCH /api/v1/materials/12` would leave `…/projects/P/materials`
    /// serving the pre-edit row.
    pub project_code: Option<String>,
    pub label: String,
    pub body: Vec<u8>,
    pub status: OutboxStatus,
    pub attempts: i32,
    pub next_retry_at: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
    pub created_at: DateTime<Utc>,
}

impl PendingRegisterWrite {
    /// A create. The server assigns the id, so the resource key is `new`.
    ///
    /// <para>`parent_id` is the welder a CERTIFICATE hangs under; every other
    /// register ignores it. Passing the wrong one is caught here rather than at the
    /// server, where it would be a 404 that looks like a missing welder.</para>
    pub fn create<B: Serialize>(
        target: RegisterTarget,
        project_code: Option<&str>,
        parent_id: Option<i64>,
        request: &B,
    ) -> Result<Self, serde_json::Error> {
        let path = target.create_path(project_code, parent_id).ok_or_else(|| {
            <serde_json::Error as serde::ser::Error>::custom(match target {
                RegisterTarget::Certificate => "a certificate needs the welder it belongs to",
                RegisterTarget::WpsRevision => "a WPS revision needs the WPS it belongs to",
                RegisterTarget::WpsFile => "a WPS file is deleted by id, not created here",
                _ => "this register needs a project and none was selected",
            })
        })?;
        Self::build(
            target,
            "POST",
            path,
            project_code,
            serde_json::to_vec(request)?,
        )
    }

    /// A version-checked PATCH.
    pub fn update<B: Serialize>(
        target: RegisterTarget,
        project_code: Option<&str>,
        id: i64,
        request: &B,
    ) -> Result<Self, serde_json::Error> {
        Self::build(
            target,
            "PATCH",
            target.row_path(id),
            project_code,
            serde_json::to_vec(request)?,
        )
    }

    /// A version-checked DELETE. The body carries the version the client saw, which
    /// is what makes deleting somebody else's edit impossible.
    pub fn delete(
        target: RegisterTarget,
        project_code: Option<&str>,
        id: i64,
        version: i32,
    ) -> Result<Self, serde_json::Error> {
        Self::build(
            target,
            "DELETE",
            target.row_path(id),
            project_code,
            serde_json::to_vec(&wms_contract::registers::DeleteRegisterRowRequest { version })?,
        )
    }

    /// A verb action on an existing row (`:approve`, `:obsolete`). The
    /// action is a suffix of the row segment, the spelling the server's router
    /// uses for every verb action.
    pub fn action<B: Serialize>(
        target: RegisterTarget,
        project_code: Option<&str>,
        id: i64,
        action: &str,
        request: &B,
    ) -> Result<Self, serde_json::Error> {
        let path = format!("{}:{}", target.row_path(id), action);
        Self::build(
            target,
            "POST",
            path,
            project_code,
            serde_json::to_vec(request)?,
        )
    }

    fn build(
        target: RegisterTarget,
        method: &str,
        path: String,
        project_code: Option<&str>,
        body: Vec<u8>,
    ) -> Result<Self, serde_json::Error> {
        let id = Uuid::new_v4().to_string();
        let idempotency_key = Uuid::new_v4().to_string();
        // The resource key comes from the shared derivation so an edit and a delete
        // of the same row land in one bucket, and a failed one blocks the other.
        let mut resource_key = crate::resource_keys::for_write(method, &path);
        if method == "POST" {
            // Two creates are independent rows, so the shared key would be the same
            // bucket for both and the second would wait behind the first. The
            // idempotency key separates them without losing the row's identity for
            // an edit.
            resource_key.push(':');
            resource_key.push_str(&idempotency_key);
        }
        Ok(Self {
            id,
            idempotency_key,
            resource_key,
            method: method.into(),
            path,
            project_code: project_code.map(str::to_string),
            label: target.label().into(),
            body,
            status: OutboxStatus::Pending,
            attempts: 0,
            next_retry_at: None,
            last_error: None,
            created_at: Utc::now(),
        })
    }

    pub fn to_entry(&self) -> OutboxEntry {
        OutboxEntry {
            id: self.id.clone(),
            origin: None,
            resource_key: self.resource_key.clone(),
            method: self.method.clone(),
            path: self.path.clone(),
            project_code: self.project_code.clone(),
            headers: [("Idempotency-Key".to_string(), self.idempotency_key.clone())]
                .into_iter()
                .collect(),
            body: self.body.clone(),
            status: self.status,
            attempts: self.attempts,
            next_retry_at: self.next_retry_at,
            last_error: self.last_error.clone(),
            conflict_json: None,
            created_at: self.created_at,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_project_register_create_names_the_project_in_its_path() {
        let write = PendingRegisterWrite::create(
            RegisterTarget::Material,
            Some("W2M"),
            None,
            &serde_json::json!({ "heatNo": "H-1" }),
        )
        .unwrap();
        assert_eq!(write.path, "/api/v1/projects/W2M/materials");
        assert_eq!(write.project_code.as_deref(), Some("W2M"));
        // Two creates are independent rows, so each gets its own bucket; the
        // prefix still names the area so a reader can tell what it touches.
        assert!(write.resource_key.starts_with("W2M/materials:new:"));
    }

    #[test]
    fn a_company_wide_register_refuses_to_pretend_it_belongs_to_a_project() {
        let write = PendingRegisterWrite::create(
            RegisterTarget::Welder,
            Some("W2M"),
            None,
            &serde_json::json!({ "name": "A" }),
        )
        .unwrap();
        // The roster is company-wide: the path must not gain a project segment,
        // even when the caller had one in hand.
        assert_eq!(write.path, "/api/v1/welders");
        assert_eq!(write.project_code.as_deref(), Some("W2M"));
    }

    #[test]
    fn edit_and_delete_of_one_row_share_a_resource_key() {
        // Otherwise a queued delete could overtake the edit typed before it, and
        // the edit would land on a row that no longer exists.
        let edit = PendingRegisterWrite::update(
            RegisterTarget::Welder,
            None,
            7,
            &serde_json::json!({ "version": 3, "phone": "0900" }),
        )
        .unwrap();
        let delete = PendingRegisterWrite::delete(RegisterTarget::Welder, None, 7, 3).unwrap();
        assert_eq!(edit.resource_key, delete.resource_key);
        assert_eq!(edit.method, "PATCH");
        assert_eq!(delete.method, "DELETE");
        assert_eq!(delete.resource_key, "welders:7");
    }

    #[test]
    fn two_creates_do_not_block_each_other() {
        let first = PendingRegisterWrite::create(
            RegisterTarget::Welder,
            None,
            None,
            &serde_json::json!({ "name": "A" }),
        )
        .unwrap();
        let second = PendingRegisterWrite::create(
            RegisterTarget::Welder,
            None,
            None,
            &serde_json::json!({ "name": "B" }),
        )
        .unwrap();
        assert_ne!(first.resource_key, second.resource_key);
        // Both still say which area and bucket they belong to, so a reader can tell
        // what they touch.
        assert!(first.resource_key.starts_with("welders:new:"));
    }

    #[test]
    fn a_delete_carries_the_version_it_was_written_against() {
        let delete =
            PendingRegisterWrite::delete(RegisterTarget::Drawing, Some("P-1"), 12, 5).unwrap();
        let body: serde_json::Value = serde_json::from_slice(&delete.body).unwrap();
        assert_eq!(body["version"], 5);
        assert_eq!(delete.path, "/api/v1/drawings/12");
        assert_eq!(delete.project_code.as_deref(), Some("P-1"));
    }

    #[test]
    fn a_material_create_without_a_project_is_an_error_not_a_wrong_path() {
        // The BOM belongs to a project; posting to a project-less address would be
        // a 404 the user cannot understand.
        assert!(
            PendingRegisterWrite::create(
                RegisterTarget::Material,
                None,
                None,
                &serde_json::json!({ "heatNo": "H-1" })
            )
            .is_err()
        );
    }

    #[test]
    fn a_certificate_is_created_under_its_welder_not_at_the_collection() {
        // The server's shape is POST /welders/{id}/certificates. Posting to
        // /api/v1/certificates would be a 405 the queue could never explain.
        let write = PendingRegisterWrite::create(
            RegisterTarget::Certificate,
            None,
            Some(42),
            &serde_json::json!({ "process": "SMAW", "code": "C-1" }),
        )
        .unwrap();
        assert_eq!(write.path, "/api/v1/welders/42/certificates");
        assert_eq!(write.method, "POST");
    }

    #[test]
    fn a_certificate_create_without_a_welder_is_refused_locally() {
        assert!(
            PendingRegisterWrite::create(
                RegisterTarget::Certificate,
                None,
                None,
                &serde_json::json!({ "process": "SMAW" })
            )
            .is_err(),
            "a certificate with no welder would be a 404 the user cannot fix"
        );
    }
}
