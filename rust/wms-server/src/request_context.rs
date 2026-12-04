//! Correlation id and one access log line per request.
//!
//! <para>A QC engineer reporting "the export failed at 10:12" needs an answer that
//! does not begin with "which request?". The id is accepted from the caller when it
//! looks safe, generated otherwise, returned in the response, and written on the
//! completion line together with method, path, status and elapsed time. The line is
//! deliberately free of query strings and tokens.</para>

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::{Duration, Instant};

use axum::extract::Request;
use axum::http::{HeaderName, HeaderValue};
use axum::middleware::Next;
use axum::response::Response;

const HEADER: HeaderName = HeaderName::from_static("x-request-id");
const SLOW_REQUEST: Duration = Duration::from_secs(1);

/// Shared with the authentication middleware, which records the resolved identity
/// after the access-log layer has already started timing the request.
#[derive(Debug)]
pub struct RequestContext {
    id: String,
    user_id: AtomicI64,
    org_id: AtomicI64,
}

impl RequestContext {
    fn new(id: String) -> Self {
        Self {
            id,
            user_id: AtomicI64::new(0),
            org_id: AtomicI64::new(0),
        }
    }

    /// Called once per authenticated request. Zero means "anonymous" because no
    /// real account id or organisation id is zero.
    pub fn set_identity(&self, user_id: i64, org_id: i64) {
        self.user_id.store(user_id, Ordering::Relaxed);
        self.org_id.store(org_id, Ordering::Relaxed);
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    fn identity(&self) -> (i64, i64) {
        (
            self.user_id.load(Ordering::Relaxed),
            self.org_id.load(Ordering::Relaxed),
        )
    }
}

/// Validates an incoming id instead of trusting it into logs and response headers.
/// Eight characters is the shortest useful id; the character set excludes control
/// characters, spaces and anything that would need escaping in a header.
fn valid_request_id(value: &str) -> bool {
    (8..=64).contains(&value.len())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

pub async fn middleware(mut request: Request, next: Next) -> Response {
    let id = request
        .headers()
        .get(&HEADER)
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| valid_request_id(value))
        .map(str::to_string)
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let context = Arc::new(RequestContext::new(id.clone()));
    request.extensions_mut().insert(context.clone());

    let method = request.method().clone();
    let path = request.uri().path().to_string();
    let started = Instant::now();
    let mut response = next.run(request).await;
    let elapsed = started.elapsed();
    let (user_id, org_id) = context.identity();

    // Readiness probes run every few seconds; logging them would bury real traffic.
    if path != "/healthz" && path != "/readyz" {
        if elapsed >= SLOW_REQUEST {
            tracing::warn!(
                request_id = %context.id(),
                method = %method,
                path = %path,
                status = response.status().as_u16(),
                elapsed_ms = elapsed.as_millis() as u64,
                user_id,
                org_id,
                "slow request completed"
            );
        } else {
            tracing::info!(
                request_id = %context.id(),
                method = %method,
                path = %path,
                status = response.status().as_u16(),
                elapsed_ms = elapsed.as_millis() as u64,
                user_id,
                org_id,
                "request completed"
            );
        }
    }

    if let Ok(value) = HeaderValue::from_str(&id) {
        response.headers_mut().insert(HEADER, value);
    }
    response
}

#[cfg(test)]
mod tests {
    use super::valid_request_id;

    #[test]
    fn request_ids_accept_only_the_header_safe_shape() {
        assert!(valid_request_id("abc-123_XYZ.4"));
        assert!(!valid_request_id("short"));
        assert!(!valid_request_id("has a space"));
        assert!(!valid_request_id("bad/slash"));
        assert!(!valid_request_id(&"a".repeat(65)));
    }
}
