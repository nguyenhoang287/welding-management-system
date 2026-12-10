//! The HTTP surface shared with the .NET reference server.
//!
//! <para>Reads, readiness, change feeds and authentication are always available.
//! Writes are mounted behind `WMS_ENABLE_WRITES`: the Materials pilot, the four
//! model-B registers (welders, certificates, drawings, projects), company
//! workforce CRUD and QC evidence all keep their org/permission gates,
//! transaction/audit boundary and wire envelopes. Report GETs are always
//! readable, but append `export_log` + audit only when
//! `WMS_ENABLE_EXPORT_LOGGING=true`, so shadow mode remains no-commit. Routes
//! stay absent until the deployment explicitly accepts Rust write ownership.</para>

use std::collections::BTreeMap;

use crate::db::Row;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post, put};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};

use wms_contract::{ProjectSummary, SessionTokens, SignInRequest};

use crate::AppState;
use crate::auth::{CurrentUser, Sessions};
use crate::error::{ApiError, ApiResult};
use crate::http_errors::{
    ApiJson, ApiPath, ApiQuery, ApiUpload, NumericId, method_not_allowed, not_found,
};
use crate::idempotency::CURRENT_USER;

pub(crate) mod router;
pub use router::router;

mod auth;
mod dashboard;
mod data_control;
mod imports;
mod production;
mod registers;
#[cfg(test)]
mod tests;
mod wps;

use auth::*;
use dashboard::*;
use data_control::*;
use imports::*;
use production::*;
use registers::*;
use wps::*;

/// Resolves the bearer token into an identity and puts it on the request. A request
/// with a bad token is simply a request without an identity — never an error here;
/// each handler decides what that means.
async fn authenticate(
    State(state): State<AppState>,
    mut request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    // Axum's Extension extractor rejects a MISSING extension before the handler can
    // turn it into a 401. Install `None` first, then replace it with `Some` below, so
    // every handler sees the same Option-shaped input whether a token was sent, bad,
    // good, or absent at all.
    request.extensions_mut().insert(None::<CurrentUser>);
    if let Some(token) = bearer_token(request.headers()) {
        // A database failure while resolving a token must not be swallowed: it would
        // turn "the database is down" into "you are not signed in", and the client
        // would ask the user to sign in again for nothing.
        match Sessions::new(&state.pool).resolve(&token).await {
            Ok(Some(user)) => {
                // The access-log layer wraps this one, so hand it the identity
                // before the request moves on; it cannot read extensions after
                // `next.run` has consumed the request.
                if let Some(context) = request
                    .extensions()
                    .get::<std::sync::Arc<crate::request_context::RequestContext>>()
                {
                    context.set_identity(user.id, user.org_id);
                }
                request.extensions_mut().insert(Some(user));
            }
            Ok(None) => {
                tracing::debug!(token_hash_prefix = %crate::security::hash_token(&token).get(0..8).unwrap_or(""), "the bearer token did not resolve");
            }
            Err(error) => return axum::response::IntoResponse::into_response(error),
        }
    }
    next.run(request).await
}

fn bearer_token(headers: &HeaderMap) -> Option<String> {
    let value = headers
        .get(axum::http::header::AUTHORIZATION)?
        .to_str()
        .ok()?;
    let value = value
        .strip_prefix("Bearer ")
        .or_else(|| value.strip_prefix("bearer "))?;
    let token = value.trim();
    (!token.is_empty()).then(|| token.to_string())
}

pub(crate) fn require_user(user: Option<axum::Extension<CurrentUser>>) -> ApiResult<CurrentUser> {
    user.map(|axum::Extension(user)| user)
        .ok_or_else(ApiError::not_signed_in)
}

/// The route catalogue built directly from the mounted router.
async fn openapi_document(
    axum::Extension(doc): axum::Extension<std::sync::Arc<serde_json::Value>>,
) -> Json<serde_json::Value> {
    Json((*doc).clone())
}

async fn healthz(State(state): State<AppState>) -> StatusCode {
    // Liveness stays independent of the database; readiness owns that promise.
    let _ = state;
    StatusCode::OK
}

async fn readyz(State(state): State<AppState>) -> Response {
    // A draining server is not ready even while its database is healthy: a
    // caller must stop sending new work the moment shutdown begins, not after
    // the listener closes. The empty 503 body matches the reference server.
    if state.is_shutting_down() {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    // The 503 body is empty on the reference server. The failure detail stays in
    // the server log - it must never reach the response body, which anyone on
    // the network can read.
    match crate::db::query("SELECT 1").execute(&state.pool).await {
        Ok(_) => Json(serde_json::json!({"status": "ready"})).into_response(),
        Err(error) => {
            tracing::error!(error = %error, "readiness database probe failed");
            StatusCode::SERVICE_UNAVAILABLE.into_response()
        }
    }
}

#[derive(Debug, Deserialize)]
struct PageQuery {
    #[serde(default)]
    page: Option<i32>,
    #[serde(rename = "pageSize", default)]
    page_size: Option<i32>,
    #[serde(default)]
    q: Option<String>,
    #[serde(default)]
    status: Option<String>,
}

impl PageQuery {
    /// Page 1 is the first page; a size of 0 means "no limit" and is allowed only for
    /// export, so it is clamped here rather than in each handler.
    fn normalise(&self) -> (i32, i32) {
        let page = self.page.unwrap_or(1).max(1);
        let size = self.page_size.unwrap_or(200);
        let size = if size < 0 { 200 } else { size.min(1000) };
        (page, size)
    }

    fn offset(&self) -> i64 {
        let (page, size) = self.normalise();
        ((page - 1) as i64) * (size as i64)
    }
}

#[derive(Debug, Serialize)]
pub struct PagedBody<T> {
    items: Vec<T>,
    total: i64,
    page: i32,
    #[serde(rename = "pageSize")]
    page_size: i32,
    #[serde(rename = "pageCount")]
    page_count: i64,
    #[serde(rename = "hasMore")]
    has_more: bool,
    #[serde(rename = "isEmpty")]
    is_empty: bool,
}

impl<T> PagedBody<T> {
    pub(crate) fn new(items: Vec<T>, total: i64, page: i32, page_size: i32) -> Self {
        let page_count = if page_size <= 0 {
            i64::from(total > 0)
        } else {
            (total + (page_size as i64) - 1) / (page_size as i64)
        };
        let has_more = page_size > 0 && (page as i64) * (page_size as i64) < total;
        Self {
            is_empty: items.is_empty(),
            items,
            total,
            page,
            page_size,
            page_count,
            has_more,
        }
    }
}

/// shares this one builder.
fn committed<T: Serialize>(
    operation_id: String,
    data: T,
    warnings: Vec<String>,
) -> serde_json::Value {
    let mut body = crate::materials::MutationBody::committed(operation_id, data);
    body.warnings = warnings;
    serde_json::to_value(&body).expect("the write envelope serializes")
}

/// .NET's JSON serializer emits up to seven fractional digits and removes trailing
/// zeroes. PostgreSQL stores microseconds, so six digits are enough for these rows;
/// formatting the text ourselves avoids an extra trailing zero from `chrono`.
pub(crate) fn dotnet_utc_json(value: chrono::DateTime<chrono::Utc>) -> serde_json::Value {
    let text = value.to_rfc3339_opts(chrono::SecondsFormat::Micros, true);
    let (seconds, fraction) = text
        .split_once('.')
        .map_or((text.as_str(), ""), |(seconds, fraction)| {
            (seconds, fraction.trim_end_matches('Z'))
        });
    let fraction = fraction.trim_end_matches('0');
    let text = if fraction.is_empty() {
        format!("{seconds}Z")
    } else {
        format!("{seconds}.{fraction}Z")
    };
    serde_json::Value::String(text)
}

/// Re-exported so `main.rs` and the tests agree on the key the middleware uses.
pub const EXTENSION_KEY: &str = CURRENT_USER;
