use std::time::Duration;

use reqwest::{Client, Method, StatusCode, Url};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, from_value};
use tokio::sync::RwLock;
use uuid::Uuid;
use wms_contract::{ApiError, ErrorEnvelope, SessionTokens, SignInRequest};

mod changes;
mod endpoints;
mod files;
pub use files::DataControlPreview;
mod outbox;
#[cfg(test)]
mod tests;

/// How many independent rows the queue sends at once. Edits OF one row stay in
/// order; this only governs how many different rows are in flight, so a wide
/// paste drains in a fraction of the round trips without reordering anything.
pub const DRAIN_CONCURRENCY: usize = 4;

#[derive(Debug, thiserror::Error)]
pub enum ApiFailure {
    #[error(transparent)]
    Http(#[from] reqwest::Error),
    /// The server answered with a refusal envelope. The STATUS travels with it
    /// because the queue's rules read it: 409 is "somebody changed the row",
    /// 422 is "this will never work", 5xx is "try again". Deciding from the code
    /// string alone would miss a 500 that carries no envelope at all.
    #[error("{}: {}", .error.code, .error.message)]
    Api {
        status: u16,
        /// Boxed because the envelope is the biggest variant by far (a conflict
        /// body carries the whole current row). Every other variant pays for that
        /// size on every `Result` the client returns, and a box is cheaper than
        /// that tax on the common success path.
        error: Box<ApiError>,
    },
    #[error("{0}")]
    Invalid(String),
    #[error("{0}")]
    Serialization(#[from] serde_json::Error),
    #[error("The session expired. Sign in again.")]
    Unauthorized,
}

impl ApiFailure {
    pub fn is_offline(&self) -> bool {
        matches!(self, Self::Http(error) if error.is_connect() || error.is_timeout() || error.is_request())
    }

    /// The HTTP status the server answered with, when it answered at all. A
    /// transport failure has none — which is precisely why "retry" and "offline"
    /// are not the same question.
    pub fn status(&self) -> Option<u16> {
        match self {
            Self::Api { status, .. } => Some(*status),
            Self::Unauthorized => Some(401),
            _ => None,
        }
    }

    /// The typed refusal body, when the server sent one.
    pub fn error(&self) -> Option<&ApiError> {
        match self {
            Self::Api { error, .. } => Some(error),
            _ => None,
        }
    }
}

/// Called whenever the client stores a fresh token pair, so a host can persist
/// the session without wrapping the whole API. Boxed behind an Arc because the
/// closure is shared across tasks.
type SessionObserver = std::sync::Arc<dyn Fn(SessionTokens) + Send + Sync>;

/// Called when a refresh token is no longer accepted. The host must forget the
/// encrypted session and the user's local cache before showing sign-in again.
pub type UnauthorizedObserver = std::sync::Arc<dyn Fn() + Send + Sync>;

/// A server answer or an explicitly marked offline snapshot.
#[derive(Debug, Clone, PartialEq)]
pub struct CachedRead<T> {
    pub data: T,
    pub fetched_at: Option<chrono::DateTime<chrono::Utc>>,
    pub cached: bool,
}

impl<T> CachedRead<T> {
    pub(crate) fn live(data: T) -> Self {
        Self {
            data,
            fetched_at: None,
            cached: false,
        }
    }

    pub(crate) fn offline(data: T, fetched_at: chrono::DateTime<chrono::Utc>) -> Self {
        Self {
            data,
            fetched_at: Some(fetched_at),
            cached: true,
        }
    }

    pub fn is_offline(&self) -> bool {
        self.cached
    }
}

/// The two honest outcomes of a write. Queued means it is durable locally, not
/// that the server has applied it.
#[derive(Debug, Clone, PartialEq)]
pub enum WriteOutcome<T> {
    Applied(T),
    Queued { operation_id: String },
}

#[derive(Clone)]
pub(crate) enum RequestBody {
    Empty,
    /// `Bytes` clones in O(1): the refresh retry resends the same payload
    /// without copying a multi-megabyte import body.
    Json(bytes::Bytes),
    Multipart {
        body: bytes::Bytes,
        boundary: String,
    },
}

#[derive(Clone)]
pub struct WmsApi {
    pub(crate) client: Client,
    pub(crate) base_url: Url,
    fixed_origin: bool,
    pub(crate) session: std::sync::Arc<RwLock<Option<SessionTokens>>>,
    session_observer: std::sync::Arc<RwLock<Option<SessionObserver>>>,
    pub(crate) unauthorized_observer: std::sync::Arc<RwLock<Option<UnauthorizedObserver>>>,
    refresh_lock: std::sync::Arc<tokio::sync::Mutex<()>>,
    pub(crate) feed_lock: std::sync::Arc<tokio::sync::Mutex<()>>,
    pub(crate) drain_lock: std::sync::Arc<tokio::sync::Mutex<()>>,
}

impl WmsApi {
    pub fn new(base_url: &str) -> Result<Self, ApiFailure> {
        let client = Client::builder().timeout(Duration::from_secs(30)).build()?;
        Self::with_transport(base_url, client, false)
    }

    /// A client for an isolated desktop QA fixture. Authenticate only with the
    /// fixture at the chosen IPv4 loopback port, never through a proxy or via
    /// an HTTP redirect.
    pub fn new_loopback_only(port: u16) -> Result<Self, ApiFailure> {
        if port == 0 {
            return Err(ApiFailure::Invalid(
                "The fixture port must be nonzero.".into(),
            ));
        }
        let client = Client::builder()
            .timeout(Duration::from_secs(30))
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        Self::with_transport(&format!("http://127.0.0.1:{port}"), client, true)
    }

    fn with_transport(
        base_url: &str,
        client: Client,
        fixed_origin: bool,
    ) -> Result<Self, ApiFailure> {
        Ok(Self {
            client,
            fixed_origin,
            base_url: Url::parse(base_url.trim_end_matches('/'))
                .map_err(|e| ApiFailure::Invalid(e.to_string()))?
                .join("/")
                .map_err(|e| ApiFailure::Invalid(e.to_string()))?,
            session: std::sync::Arc::new(RwLock::new(None)),
            session_observer: std::sync::Arc::new(RwLock::new(None)),
            unauthorized_observer: std::sync::Arc::new(RwLock::new(None)),
            refresh_lock: std::sync::Arc::new(tokio::sync::Mutex::new(())),
            feed_lock: std::sync::Arc::new(tokio::sync::Mutex::new(())),
            drain_lock: std::sync::Arc::new(tokio::sync::Mutex::new(())),
        })
    }

    fn request_url(&self, path: &str) -> Result<Url, ApiFailure> {
        let url = self
            .base_url
            .join(path.trim_start_matches('/'))
            .map_err(|e| ApiFailure::Invalid(e.to_string()))?;
        if self.fixed_origin && url.origin() != self.base_url.origin() {
            return Err(ApiFailure::Invalid(
                "The request is outside the selected fixture.".into(),
            ));
        }
        Ok(url)
    }

    pub fn base_url(&self) -> String {
        self.base_url.as_str().trim_end_matches('/').to_string()
    }

    pub async fn on_session(&self, observer: std::sync::Arc<dyn Fn(SessionTokens) + Send + Sync>) {
        *self.session_observer.write().await = Some(observer);
    }

    /// Registers the current session owner. A later sign-in replaces the previous
    /// observer: an old refresh failure must never expire the newer session.
    pub async fn on_unauthorized(&self, observer: UnauthorizedObserver) {
        *self.unauthorized_observer.write().await = Some(observer);
    }

    pub async fn restore_session(&self, tokens: &SessionTokens) {
        *self.session.write().await = Some(tokens.clone());
        if let Some(observer) = self.session_observer.read().await.clone() {
            observer(tokens.clone());
        }
    }

    pub async fn session_tokens(&self) -> Option<SessionTokens> {
        self.session.read().await.clone()
    }

    pub async fn clear_session(&self) {
        *self.session.write().await = None;
        *self.session_observer.write().await = None;
        *self.unauthorized_observer.write().await = None;
    }

    pub async fn sign_in(&self, request: &SignInRequest) -> Result<SessionTokens, ApiFailure> {
        let tokens = self
            .post_raw::<SessionTokens>(
                "/api/v1/auth/login",
                Some(serde_json::to_vec(request)?),
                None,
            )
            .await?;
        self.restore_session(&tokens).await;
        Ok(tokens)
    }

    pub async fn refresh(&self) -> Result<SessionTokens, ApiFailure> {
        if self.session.read().await.is_none() {
            return Err(ApiFailure::Unauthorized);
        }
        // Several requests can receive 401 together. Serialising refresh keeps
        // one shared session from rotating its token once per waiting request.
        let _guard = self.refresh_lock.lock().await;
        if self.session.read().await.is_none() {
            return Err(ApiFailure::Unauthorized);
        }
        #[derive(Serialize)]
        struct RefreshRequest<'a> {
            #[serde(rename = "refreshToken")]
            refresh_token: &'a str,
        }
        let token = self
            .session
            .read()
            .await
            .as_ref()
            .map(|s| s.refresh_token.clone())
            .ok_or(ApiFailure::Unauthorized)?;
        let bytes = serde_json::to_vec(&RefreshRequest {
            refresh_token: &token,
        })?;
        let result = self
            .post_raw::<SessionTokens>("/api/v1/auth/refresh", Some(bytes), None)
            .await;
        if let Err(failure) = &result
            && matches!(failure.status(), Some(401))
        {
            // Detach before notifying: clear_session takes this same lock,
            // and a retained observer could otherwise outlive sign-out.
            let observer = self.unauthorized_observer.write().await.take();
            if let Some(observer) = observer {
                tokio::spawn(async move { observer() });
            }
        }
        let tokens = result?;
        self.restore_session(&tokens).await;
        Ok(tokens)
    }

    /// Revokes the current session on the server, then forgets it locally.
    ///
    /// The server revokes the session named by the bearer token, so the token
    /// is attached explicitly and deliberately NOT through `send_with_refresh`:
    /// a 401 here means the access token already expired, and refreshing a
    /// session this call is about to forget would only keep it alive longer.
    pub async fn logout(&self) -> Result<(), ApiFailure> {
        // Held across the request so an in-flight refresh cannot land
        // `restore_session` after the clear below.
        let _guard = self.refresh_lock.lock().await;
        if self.session.read().await.is_some() {
            let _ = self
                .send_request(
                    Method::POST,
                    "/api/v1/auth/logout",
                    None,
                    true,
                    &RequestBody::Empty,
                )
                .await;
        }
        self.clear_session().await;
        Ok(())
    }

    /// Probes the server without touching session state. A 200 means the transport
    /// path is usable; any other answer is the server reporting it is not ready.
    pub async fn server_is_up(&self) -> bool {
        self.client
            .get(
                self.base_url
                    .join("readyz")
                    .expect("the base URL is absolute"),
            )
            .send()
            .await
            .is_ok_and(|response| response.status().is_success())
    }

    pub async fn post<T: DeserializeOwned, B: Serialize>(
        &self,
        path: &str,
        body: &B,
    ) -> Result<T, ApiFailure> {
        let bytes = serde_json::to_vec(body)?;
        let key = Uuid::new_v4().to_string();
        from_value(
            self.send_with_refresh(Method::POST, path, Some(bytes), Some(key))
                .await?,
        )
        .map_err(ApiFailure::Serialization)
    }

    pub async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T, ApiFailure> {
        from_value(
            self.send_with_refresh(Method::GET, path, None, None)
                .await?,
        )
        .map_err(ApiFailure::Serialization)
    }

    pub(crate) async fn access_token(&self) -> Option<String> {
        self.session
            .read()
            .await
            .as_ref()
            .map(|session| session.access_token.clone())
    }

    async fn post_raw<T: DeserializeOwned>(
        &self,
        path: &str,
        body: Option<Vec<u8>>,
        key: Option<String>,
    ) -> Result<T, ApiFailure> {
        let payload = body.map_or(RequestBody::Empty, |bytes| RequestBody::Json(bytes.into()));
        let (status, bytes) = self
            .send_request(Method::POST, path, key, false, &payload)
            .await?;
        decode_json(status, &bytes)
            .and_then(|value| from_value(value).map_err(ApiFailure::Serialization))
    }

    pub(crate) async fn send_with_refresh(
        &self,
        method: Method,
        path: &str,
        body: Option<Vec<u8>>,
        key: Option<String>,
    ) -> Result<Value, ApiFailure> {
        let authenticated = !path.starts_with("/api/v1/auth/");
        let payload = body.map_or(RequestBody::Empty, |bytes| RequestBody::Json(bytes.into()));
        let (status, bytes) = self
            .send_bytes(method, path, payload, key, authenticated)
            .await?;
        decode_json(status, &bytes)
    }

    pub(crate) async fn send_bytes(
        &self,
        method: Method,
        path: &str,
        payload: RequestBody,
        key: Option<String>,
        authenticated: bool,
    ) -> Result<(StatusCode, Vec<u8>), ApiFailure> {
        let result = self
            .send_request(method.clone(), path, key.clone(), authenticated, &payload)
            .await;
        if authenticated
            && matches!(result, Ok((StatusCode::UNAUTHORIZED, _)))
            && self.session.read().await.is_some()
        {
            self.refresh().await?;
            let retried = self.send_request(method, path, key, true, &payload).await;
            if matches!(retried, Ok((StatusCode::UNAUTHORIZED, _))) {
                // Refreshing once did not make the new access token acceptable.
                // Treat this as an expired session instead of looping forever.
                let observer = self.unauthorized_observer.write().await.take();
                if let Some(observer) = observer {
                    tokio::spawn(async move { observer() });
                }
                return Err(ApiFailure::Unauthorized);
            }
            return retried;
        }
        result
    }

    /// Sends one request and returns its status and raw bytes. JSON writes and
    /// multipart imports share this path so both get refresh-retry, one stable
    /// Idempotency-Key and exact-byte replay.
    async fn send_request(
        &self,
        method: Method,
        path: &str,
        key: Option<String>,
        authenticated: bool,
        payload: &RequestBody,
    ) -> Result<(StatusCode, Vec<u8>), ApiFailure> {
        let url = self.request_url(path)?;
        let mut request = self.client.request(method, url);
        if authenticated {
            let token = self
                .session
                .read()
                .await
                .as_ref()
                .map(|s| s.access_token.clone());
            if let Some(token) = token {
                request = request.bearer_auth(token);
            }
        }
        if let Some(key) = key {
            request = request.header("Idempotency-Key", key);
        }
        let request = match payload {
            RequestBody::Empty => request,
            RequestBody::Json(bytes) => request
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .body(bytes.clone()),
            RequestBody::Multipart { body, boundary } => request
                .header(
                    reqwest::header::CONTENT_TYPE,
                    format!("multipart/form-data; boundary={boundary}"),
                )
                .body(body.clone()),
        };
        let response = request.send().await?;
        let status = response.status();
        Ok((status, response.bytes().await?.to_vec()))
    }
}

pub(crate) fn decode_json(status: StatusCode, bytes: &[u8]) -> Result<Value, ApiFailure> {
    if status == StatusCode::UNAUTHORIZED {
        return Err(ApiFailure::Unauthorized);
    }
    if status.is_success() {
        return if bytes.is_empty() {
            Ok(Value::Null)
        } else {
            serde_json::from_slice(bytes)
                .map_err(|e| ApiFailure::Invalid(format!("Invalid JSON from server: {e}")))
        };
    }
    Err(ApiFailure::Api {
        status: status.as_u16(),
        error: Box::new(parse_error(status, bytes)),
    })
}

pub(crate) fn parse_error(status: StatusCode, bytes: &[u8]) -> ApiError {
    if let Ok(envelope) = serde_json::from_slice::<ErrorEnvelope>(bytes) {
        return envelope.error;
    }
    ApiError {
        code: format!("http_{}", status.as_u16()),
        message: if bytes.is_empty() {
            status.canonical_reason().unwrap_or("Request failed").into()
        } else {
            String::from_utf8_lossy(bytes).into()
        },
        field_errors: Default::default(),
        row_errors: Default::default(),
        conflict: None,
    }
}

pub(crate) fn encode(value: &str) -> String {
    urlencoding::encode(value).into_owned()
}

pub(crate) fn encode_query(query: &[(String, String)]) -> String {
    query
        .iter()
        .map(|(key, value)| format!("{}={}", encode(key), encode(value)))
        .collect::<Vec<_>>()
        .join("&")
}

/// Pulls the project code out of `/api/v1/projects/{code}/...` — the only place
/// the path names it. A global address returns None, which the invalidation rules
/// treat as "drop the global prefix only".
pub(crate) fn project_from_path(path: &str) -> Option<String> {
    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        ["api", "v1", "projects", code, ..] => Some((*code).to_string()),
        _ => None,
    }
}
