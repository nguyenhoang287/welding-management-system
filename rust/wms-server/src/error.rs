//! The one refusal envelope, matching `WMS.Application.Contracts.ErrorEnvelope`
//! field for field.
//!
//! <para>This is the shape a client already reads. The .NET server writes
//! `{"error": {"code", "message", "fieldErrors", "rowErrors", "conflict"}}`, and
//! empty optional values are `null`, matching its default JSON serializer.</para>

use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Serialize;

const MALFORMED_REQUEST_MESSAGE: &str = "The request body was missing or could not be read as JSON. Check that the body is present and that Content-Type is application/json.";

/// A refusal the caller can act on, with the status the contract's catalogue
/// assigns it.
#[derive(Debug)]
pub struct ApiError {
    pub status: StatusCode,
    pub code: &'static str,
    pub message: String,
    pub field_errors: Option<std::collections::BTreeMap<String, String>>,
    pub row_errors: Option<std::collections::BTreeMap<String, String>>,
    pub conflict: Option<wms_contract::ConflictBody>,
    pub allow: Option<String>,
}

#[derive(Debug, Serialize)]
struct Envelope {
    error: Body,
}

#[derive(Debug, Serialize)]
struct Body {
    code: &'static str,
    message: String,
    #[serde(rename = "fieldErrors")]
    field_errors: Option<std::collections::BTreeMap<String, String>>,
    #[serde(rename = "rowErrors")]
    row_errors: Option<std::collections::BTreeMap<String, String>>,
    conflict: Option<wms_contract::ConflictBody>,
}

impl ApiError {
    fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
            field_errors: None,
            row_errors: None,
            conflict: None,
            allow: None,
        }
    }

    /// 400 `validation_failed` — the request was understood but a field is wrong.
    pub fn validation(fields: std::collections::BTreeMap<String, String>) -> Self {
        let mut error = Self::new(
            StatusCode::BAD_REQUEST,
            "validation_failed",
            "Please fix the highlighted fields.",
        );
        error.field_errors = Some(fields);
        error
    }

    /// 400 `validation_failed` with exactly one field — what almost every rejection
    /// actually is.
    pub fn invalid(field: &str, message: impl Into<String>) -> Self {
        Self::validation([(field.to_string(), message.into())].into_iter().collect())
    }

    /// 401 — no valid session on the request.
    pub fn not_signed_in() -> Self {
        Self::new(
            StatusCode::UNAUTHORIZED,
            "not_signed_in",
            "Sign in to continue.",
        )
    }

    /// 401 with the SPECIFIC reason. The client cannot act on a blanket
    /// "unauthorized": a locked account needs a countdown, an inactive one needs an
    /// administrator.
    pub fn sign_in_refused(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(StatusCode::UNAUTHORIZED, code, message)
    }

    /// 403 — the caller may not do this.
    pub fn forbidden(message: impl Into<String>) -> Self {
        Self::new(StatusCode::FORBIDDEN, "forbidden", message)
    }

    /// 404 — no such row, or the caller may not know whether it exists. Both are
    /// answered the same way on purpose: a 404 that said "forbidden" would confirm
    /// the existence of something the caller is not allowed to see.
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, "not_found", message)
    }

    /// 409 — the caller's version is stale. Carries the server's current row so the
    /// client can redraw its form without a second round trip.
    pub fn conflict(message: impl Into<String>, body: wms_contract::ConflictBody) -> Self {
        let mut error = Self::new(StatusCode::CONFLICT, "conflict", message);
        error.conflict = Some(body);
        error
    }

    /// 409 with a different code — only `idempotency_key_reuse` today. The two 409s
    /// ask the client to do different things: a conflict re-reads and re-offers, a
    /// key reuse means the CLIENT's bookkeeping is wrong and no re-read fixes it.
    pub fn idempotency_reuse() -> Self {
        Self::new(
            StatusCode::CONFLICT,
            "idempotency_key_reuse",
            "This Idempotency-Key was already used for a different request.",
        )
    }

    /// 422 `unique_violation` — a key was already taken. Not a 409: nothing about a
    /// version is stale here.
    pub fn unique_violation(field: Option<&str>, message: impl Into<String>) -> Self {
        let message = message.into();
        let mut error = Self::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "unique_violation",
            message.clone(),
        );
        if let Some(field) = field {
            error.field_errors = Some([(field.to_string(), message)].into_iter().collect());
        }
        error
    }

    /// 422 `rejected_by_rule` — a business rule refused the change.
    pub fn rejected_by_rule(message: impl Into<String>) -> Self {
        Self::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "rejected_by_rule",
            message,
        )
    }

    /// 422 `import_failed` — the whole file was refused, with every broken row named.
    pub fn import_failed(
        message: impl Into<String>,
        row_errors: std::collections::BTreeMap<String, String>,
    ) -> Self {
        let mut error = Self::new(StatusCode::UNPROCESSABLE_ENTITY, "import_failed", message);
        error.row_errors = Some(row_errors);
        error
    }

    /// 400 `malformed_request` — the request does not match the endpoint's input.
    pub fn malformed_request(_message: impl Into<String>) -> Self {
        Self::new(
            StatusCode::BAD_REQUEST,
            "malformed_request",
            MALFORMED_REQUEST_MESSAGE,
        )
    }

    /// 413 — the body is larger than this endpoint accepts.
    pub fn payload_too_large() -> Self {
        Self::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "payload_too_large",
            "The request body is too large.",
        )
    }

    /// 415 — a JSON endpoint was sent another content type.
    pub fn unsupported_media_type() -> Self {
        Self::new(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "unsupported_media_type",
            "The Content-Type of this request is not accepted by the endpoint. Send application/json.",
        )
    }

    /// 405 — the path exists, but not for this verb.
    pub fn method_not_allowed(allow: &str) -> Self {
        let mut error = Self::new(
            StatusCode::METHOD_NOT_ALLOWED,
            "method_not_allowed",
            "The path exists but not for this method. The Allow header lists what it accepts.",
        );
        error.allow = Some(allow.to_string());
        error
    }

    /// 503 `database_unavailable` — the request was fine, the server is fine, and the
    /// client should come back later rather than be told it did something wrong.
    pub fn unavailable() -> Self {
        Self::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "database_unavailable",
            "The server cannot reach the database. Try again shortly.",
        )
    }

    /// 500 `internal_error` with a SPECIFIC message — for the "this is a bug, and
    /// the bug is ours" failures an audit entry can hit (a row document that is
    /// not JSON, a scope the entry cannot name). Logged at the caller; the message
    /// still names no internals, because this body is readable by anyone on the VPN.
    pub fn new_internal(message: impl Into<String>) -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, "internal_error", message)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let body = Envelope {
            error: Body {
                code: self.code,
                message: self.message,
                field_errors: self.field_errors,
                row_errors: self.row_errors,
                conflict: self.conflict,
            },
        };
        let mut response = (self.status, Json(body)).into_response();
        if let Some(allow) = self.allow.filter(|value| !value.is_empty()) {
            response.headers_mut().insert(
                axum::http::header::ALLOW,
                axum::http::HeaderValue::from_str(&allow)
                    .unwrap_or_else(|_| axum::http::HeaderValue::from_static("GET")),
            );
        }
        response
    }
}

impl From<crate::db::Error> for ApiError {
    fn from(error: crate::db::Error) -> Self {
        match &error {
            crate::db::Error::RowNotFound => ApiError::not_found("No such row."),
            crate::db::Error::PoolTimedOut | crate::db::Error::Io(_) => ApiError::unavailable(),
            _ => {
                // Logged, never sent: an unhandled error can carry a connection string
                // or a file path, and this body is readable by anyone on the VPN.
                tracing::error!(error = %error, "database failure");
                ApiError::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "internal_error",
                    "The server could not complete the request.",
                )
            }
        }
    }
}

/// A handler result. Every endpoint returns this, so a refusal leaves through one
/// path and the body is built in one place.
pub type ApiResult<T> = Result<T, ApiError>;

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::to_bytes;

    async fn body_of(error: ApiError) -> serde_json::Value {
        let response = error.into_response();
        let bytes = to_bytes(response.into_body(), 64 * 1024).await.unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[tokio::test]
    async fn a_refusal_is_the_envelope_the_client_already_reads() {
        let json = body_of(ApiError::forbidden("No access")).await;
        assert_eq!(json["error"]["code"], "forbidden");
        assert_eq!(json["error"]["message"], "No access");
        // Null, not absent: the .NET envelope includes these properties and the
        // shadow comparison treats presence and null as different wire shapes.
        assert_eq!(json["error"]["fieldErrors"], serde_json::Value::Null);
        assert_eq!(json["error"]["rowErrors"], serde_json::Value::Null);
        assert_eq!(json["error"]["conflict"], serde_json::Value::Null);
    }

    #[tokio::test]
    async fn a_validation_failure_names_the_field() {
        let json = body_of(ApiError::invalid("name", "Enter a name.")).await;
        assert_eq!(json["error"]["code"], "validation_failed");
        assert_eq!(json["error"]["fieldErrors"]["name"], "Enter a name.");
    }

    #[tokio::test]
    async fn a_conflict_carries_the_servers_current_state() {
        let json = body_of(ApiError::conflict(
            "Somebody else changed this row.",
            wms_contract::ConflictBody {
                resource: "welder".into(),
                id: 7,
                expected_version: 3,
                current_version: 9,
                changed_by: Some(wms_contract::UserRef {
                    user_id: 217,
                    display_name: "Nguyen Van A".into(),
                }),
                changed_at: None,
                changed_fields: vec![],
                current: None,
            },
        ))
        .await;
        assert_eq!(json["error"]["code"], "conflict");
        assert_eq!(json["error"]["conflict"]["currentVersion"], 9);
        assert_eq!(json["error"]["conflict"]["expectedVersion"], 3);
        assert_eq!(
            json["error"]["conflict"]["changedBy"]["displayName"],
            "Nguyen Van A"
        );
    }

    #[tokio::test]
    async fn a_unique_violation_is_422_not_409() {
        // The two are different on purpose: a duplicate is about content, a 409 is
        // about a version, and only one of them may open a "keep mine" dialog.
        let error = ApiError::unique_violation(Some("heatNo"), "Heat H-1 already exists.");
        assert_eq!(error.status, StatusCode::UNPROCESSABLE_ENTITY);
        let json = body_of(error).await;
        assert_eq!(json["error"]["code"], "unique_violation");
    }
}
