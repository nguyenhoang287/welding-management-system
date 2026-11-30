//! Framework refusals pass through the same envelope as business errors.
//!
//! Axum normally answers a bad JSON body, query, path or method with plain text.
//! That leaves the desktop client with a second error format to decode. These
//! wrappers keep the framework's validation but translate its rejection before it
//! reaches the wire.

use axum::Json;
use axum::body::to_bytes;
use axum::extract::{FromRequest, FromRequestParts, Path, Query, Request};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde::de::DeserializeOwned;

use crate::error::{ApiError, ApiResult};

/// JSON input whose extractor failures use the API's refusal envelope.
pub struct ApiJson<T>(pub T);

impl<T: std::fmt::Debug> std::fmt::Debug for ApiJson<T> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_tuple("ApiJson").field(&self.0).finish()
    }
}

impl<T, S> FromRequest<S> for ApiJson<T>
where
    T: DeserializeOwned + Send + Sync,
    S: Send + Sync,
{
    type Rejection = ApiError;

    async fn from_request(request: Request, state: &S) -> Result<Self, Self::Rejection> {
        if !request
            .headers()
            .get(axum::http::header::CONTENT_TYPE)
            .is_some_and(|value| {
                value
                    .to_str()
                    .ok()
                    .and_then(|value| value.parse::<mime::Mime>().ok())
                    .is_some_and(|mime| {
                        mime.type_() == "application"
                            && (mime.subtype() == "json"
                                || mime.suffix().is_some_and(|name| name == "json"))
                    })
            })
        {
            return Err(ApiError::unsupported_media_type());
        }

        match Json::<T>::from_request(request, state).await {
            Ok(Json(value)) => Ok(Self(value)),
            Err(axum::extract::rejection::JsonRejection::JsonDataError(error)) => {
                Err(ApiError::malformed_request(error.body_text()))
            }
            Err(axum::extract::rejection::JsonRejection::JsonSyntaxError(error)) => {
                Err(ApiError::malformed_request(error.body_text()))
            }
            Err(axum::extract::rejection::JsonRejection::MissingJsonContentType(_)) => {
                Err(ApiError::unsupported_media_type())
            }
            Err(axum::extract::rejection::JsonRejection::BytesRejection(
                axum::extract::rejection::BytesRejection::FailedToBufferBody(
                    axum::extract::rejection::FailedToBufferBody::LengthLimitError(_),
                ),
            )) => Err(ApiError::payload_too_large()),
            // body failures from the standard extractors, not to invent a second limit.
            Err(error) => Err(ApiError::malformed_request(error.body_text())),
        }
    }
}

/// Query input whose extractor failures use the API's refusal envelope.
pub struct ApiQuery<T>(pub T);

impl<T, S> FromRequestParts<S> for ApiQuery<T>
where
    T: DeserializeOwned + Send + Sync,
    S: Send + Sync,
{
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        state: &S,
    ) -> Result<Self, Self::Rejection> {
        Query::<T>::from_request_parts(parts, state)
            .await
            .map(|Query(value)| Self(value))
            .map_err(|error| ApiError::malformed_request(error.body_text()))
    }
}

/// Path input whose extractor failures use the API's refusal envelope.
pub struct ApiPath<T>(pub T);

impl<T, S> FromRequestParts<S> for ApiPath<T>
where
    T: DeserializeOwned + Send + Sync,
    S: Send + Sync,
{
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        state: &S,
    ) -> Result<Self, Self::Rejection> {
        Path::<T>::from_request_parts(parts, state)
            .await
            .map(|Path(value)| Self(value))
            .map_err(|error| ApiError::malformed_request(error.body_text()))
    }
}

/// A number-shaped path value. Unlike `Path<i64>`, the reference server's
/// `{id:long}` route constraint rejects a non-number as an unknown route BEFORE
/// authentication, rather than returning a binder error to a signed-in caller.
#[derive(Debug, Deserialize)]
#[serde(transparent)]
pub struct NumericId(pub i64);

impl<S> FromRequestParts<S> for NumericId
where
    S: Send + Sync,
{
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        state: &S,
    ) -> Result<Self, Self::Rejection> {
        let Path(raw) = Path::<String>::from_request_parts(parts, state)
            .await
            .map_err(|_| ApiError::not_found("No such row."))?;
        raw.parse::<i64>()
            .map(Self)
            .map_err(|_| ApiError::not_found("No such row."))
    }
}

/// Two long-integer captures on one workforce route. A single NumericId
/// extractor cannot be used twice: Path<String> rejects a multi-capture path,
/// turning every valid update/delete into a 404 before the handler runs.
#[derive(Debug, Deserialize)]
pub struct NumericIdPair(pub i64, pub i64);

impl<S> FromRequestParts<S> for NumericIdPair
where
    S: Send + Sync,
{
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        state: &S,
    ) -> Result<Self, Self::Rejection> {
        let Path((welder, child)) = Path::<(String, String)>::from_request_parts(parts, state)
            .await
            .map_err(|_| ApiError::not_found("No such row."))?;
        let welder = welder
            .parse::<i64>()
            .map_err(|_| ApiError::not_found("No such row."))?;
        let child = child
            .parse::<i64>()
            .map_err(|_| ApiError::not_found("No such row."))?;
        Ok(Self(welder, child))
    }
}

/// `Allow` is authoritative and belongs to the router, not a guessed list in
/// the response body. The 405 body still uses the one shared refusal envelope;
/// the route supplies the actual header after its fallback completes.
pub async fn method_not_allowed() -> Response {
    ApiError::method_not_allowed("").into_response()
}

/// The unknown-path 404 is intentionally Axum's empty response, matching the
/// reference server's StatusCodePages behaviour. Registered paths with the wrong
/// verb use `method_not_allowed` above instead.
pub async fn not_found() -> Response {
    StatusCode::NOT_FOUND.into_response()
}

/// A single-file multipart upload, decoded without an extra HTTP dependency.
///
/// <para>The desktop client sends exactly one part named `file` with a fixed
/// content type. Reading the raw body here keeps the boundary and the exact
/// bytes the idempotency middleware already hashed; re-serializing a multipart
/// body would break replay. Extra parts are ignored only if they carry no file —
/// an upload with two files is refused rather than guessing which one matters.</para>
pub struct ApiUpload {
    pub file_name: String,
    pub content: Vec<u8>,
}

impl ApiUpload {
    /// The .NET import endpoints refuse an empty upload before the parser sees
    /// it, with a per-endpoint field message and (except QC) a userMessage.
    pub fn require_nonempty(
        &self,
        field_message: &str,
        user_message: Option<&str>,
    ) -> ApiResult<()> {
        if self.content.is_empty() {
            let mut error = ApiError::invalid("file", field_message);
            if let Some(message) = user_message {
                error.message = message.into();
            }
            return Err(error);
        }
        Ok(())
    }
}

impl std::fmt::Debug for ApiUpload {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ApiUpload")
            .field("file_name", &self.file_name)
            .field("bytes", &self.content.len())
            .finish()
    }
}

fn multipart_boundary(content_type: &str) -> Option<String> {
    let (kind, parameters) = content_type.split_once(';')?;
    if !kind.trim().eq_ignore_ascii_case("multipart/form-data") {
        return None;
    }
    for parameter in parameters.split(';') {
        let Some((key, value)) = parameter.split_once('=') else {
            continue;
        };
        if key.trim().eq_ignore_ascii_case("boundary") {
            let value = value.trim().trim_matches('"');
            if !value.is_empty() {
                return Some(value.to_string());
            }
        }
    }
    None
}

fn uploaded_part(body: &[u8], boundary: &str) -> Option<(String, Vec<u8>)> {
    let delimiter = format!("--{boundary}");
    let mut found = None;
    for chunk in body.split(|byte| *byte == b'\n') {
        if chunk.starts_with(delimiter.as_bytes()) {
            continue;
        }
        let text = String::from_utf8_lossy(chunk);
        if let Some((_, value)) = text.split_once("filename=\"") {
            let name = value.split('"').next().unwrap_or_default();
            if name.is_empty() {
                continue;
            }
            if found.is_some() {
                return None;
            }
            found = Some(name.replace("%22", "\"").to_string());
        }
    }
    let name = found?;
    let marker = format!("--{boundary}\r\n");
    let start = body
        .windows(marker.len())
        .position(|window| window == marker.as_bytes())?
        + marker.len();
    let header_end = body[start..]
        .windows(4)
        .position(|window| window == b"\r\n\r\n")?
        + start
        + 4;
    let close = format!("\r\n--{boundary}--");
    let end = body[header_end..]
        .windows(close.len())
        .position(|window| window == close.as_bytes())?
        + header_end;
    Some((name, body[header_end..end].to_vec()))
}

impl<S> FromRequest<S> for ApiUpload
where
    S: Send + Sync,
{
    type Rejection = ApiError;

    async fn from_request(request: Request, _state: &S) -> Result<Self, Self::Rejection> {
        let content_type = request
            .headers()
            .get(axum::http::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default();
        let boundary =
            multipart_boundary(content_type).ok_or_else(ApiError::unsupported_media_type)?;
        let bytes = to_bytes(request.into_body(), 64 * 1024 * 1024)
            .await
            .map_err(|_| ApiError::payload_too_large())?;
        let (file_name, content) = uploaded_part(&bytes, &boundary)
            .ok_or_else(|| ApiError::invalid("file", "Attach a workbook."))?;
        Ok(Self { file_name, content })
    }
}

#[cfg(test)]
mod tests {
    use super::{ApiJson, ApiPath, ApiQuery, method_not_allowed, not_found as empty_not_found};
    use axum::body::{Body, to_bytes};
    use axum::extract::{DefaultBodyLimit, FromRequest};
    use axum::http::{Request as HttpRequest, StatusCode};
    use axum::response::Response;
    use axum::routing::{get, post};
    use axum::{Json, Router};
    use serde::Deserialize;
    use serde_json::Value;
    use tower::util::ServiceExt;

    #[derive(Debug, Deserialize)]
    struct Input {
        #[allow(dead_code)]
        name: String,
    }

    async fn input(ApiJson(value): ApiJson<Input>) -> Json<Value> {
        Json(serde_json::json!({"name": value.name}))
    }

    #[tokio::test]
    async fn not_found_keeps_the_reference_empty_body() {
        let response = empty_not_found().await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert!(
            to_bytes(response.into_body(), 1024)
                .await
                .unwrap()
                .is_empty()
        );
    }

    async fn json_body(response: Response) -> (StatusCode, Value) {
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 64 * 1024).await.unwrap();
        (status, serde_json::from_slice(&bytes).unwrap())
    }

    #[tokio::test]
    async fn malformed_json_and_wrong_media_type_are_enveloped() {
        let app = Router::new()
            .route("/", post(input))
            .fallback(empty_not_found);
        let malformed = app
            .clone()
            .oneshot(
                HttpRequest::post("/")
                    .header("content-type", "application/json")
                    .body(Body::from("{"))
                    .unwrap(),
            )
            .await
            .unwrap();
        let (status, json) = json_body(malformed).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(json["error"]["code"], "malformed_request");
        assert_eq!(json["error"]["fieldErrors"], Value::Null);

        let wrong_type = app
            .oneshot(
                HttpRequest::post("/")
                    .header("content-type", "text/plain")
                    .body(Body::from(r#"{"name":"A"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        let (status, json) = json_body(wrong_type).await;
        assert_eq!(status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
        assert_eq!(json["error"]["code"], "unsupported_media_type");
    }

    #[tokio::test]
    async fn wrong_query_and_path_types_are_enveloped() {
        async fn query(ApiQuery(query): ApiQuery<Page>) -> StatusCode {
            let _ = query;
            StatusCode::OK
        }
        async fn path(ApiPath(id): ApiPath<i64>) -> StatusCode {
            let _ = id;
            StatusCode::OK
        }
        #[derive(Deserialize)]
        struct Page {
            #[allow(dead_code)]
            page: i32,
        }

        let app = Router::new()
            .route("/query", get(query))
            .route("/path/{id}", get(path))
            .fallback(empty_not_found);
        for (uri, response) in [
            (
                "/query?page=nope",
                app.clone()
                    .oneshot(
                        HttpRequest::get("/query?page=nope")
                            .body(Body::empty())
                            .unwrap(),
                    )
                    .await
                    .unwrap(),
            ),
            (
                "/path/nope",
                app.oneshot(HttpRequest::get("/path/nope").body(Body::empty()).unwrap())
                    .await
                    .unwrap(),
            ),
        ] {
            let (status, json) = json_body(response).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{uri}");
            assert_eq!(json["error"]["code"], "malformed_request", "{uri}");
        }
    }

    #[tokio::test]
    async fn wrong_method_preserves_allow_and_unknown_path_stays_404() {
        let app = Router::new()
            .route("/", get(|| async { StatusCode::OK }))
            .method_not_allowed_fallback(method_not_allowed)
            .fallback(empty_not_found);
        let wrong_method = app
            .clone()
            .oneshot(HttpRequest::post("/").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(wrong_method.status(), StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(wrong_method.headers()["allow"], "GET,HEAD");
        let (status, json) = json_body(wrong_method).await;
        assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(json["error"]["code"], "method_not_allowed");
        assert_eq!(json["error"]["conflict"], Value::Null);

        let missing = app
            .oneshot(HttpRequest::get("/missing").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(missing.status(), StatusCode::NOT_FOUND);
        assert!(
            to_bytes(missing.into_body(), 1024)
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn body_limit_uses_the_payload_envelope() {
        let mut request = HttpRequest::post("/")
            .header("content-type", "application/json")
            .body(Body::from("{}"))
            .unwrap();
        DefaultBodyLimit::max(1).apply(&mut request);
        let error = ApiJson::<Input>::from_request(request, &())
            .await
            .unwrap_err();
        assert_eq!(error.status, StatusCode::PAYLOAD_TOO_LARGE);
        assert_eq!(error.code, "payload_too_large");
    }
}
