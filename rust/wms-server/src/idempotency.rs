//! Makes a write happen once, however many times the client sends it.
//!
//! <para>The .NET middleware is the reference and this is the port. The parts that
//! matter, in the order they bite:</para>
//!
//! <list type="bullet">
//! <item><description>The key is CLAIMED BEFORE the work. A record written afterwards
//! cannot stop a second request that arrived while the first was still running —
//! which is the exact case this exists for.</description></item>
//! <item><description>The claim itself is the gate, not the lookup. Two requests with
//! one key arriving together both see an empty store; only one wins the INSERT, and
//! the loser must not perform the work anyway.</description></item>
//! <item><description>Replay is scoped by USER + method + path + body hash. Dropping
//! the scope would let one PATCH's answer be replayed for a different row whose body
//! happens to match — and the contract's whole point is "one key names one
//! request".</description></item>
//! <item><description>A refusal is ABANDONED, not stored: the client may fix the
//! problem and send the same key again with different content.</description></item>
//! <item><description>GET/HEAD/OPTIONS are not covered: they have no effect to
//! repeat.</description></item>
//! </list>

use axum::body::{Body, to_bytes};
use axum::extract::{Request, State};
use axum::http::{Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use sha2::{Digest, Sha256};

use crate::AppState;
use crate::auth::CurrentUser;
use crate::error::{ApiError, ApiResult};

/// Where the resolved caller is stashed for the handlers and for this middleware.
pub const CURRENT_USER: &str = "wms.current-user";

pub const KEY_HEADER: &str = "Idempotency-Key";

pub fn replay_may_be_served(user_id: Option<i64>) -> Option<ApiError> {
    user_id.is_none().then(ApiError::not_signed_in)
}

/// Upper-case hex is what `IdempotencyStore.HashRequest` writes on the .NET side.
/// Both servers read the same table, so the format has to agree.
pub fn hash_request(body: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(body);
    hex::encode_upper(hasher.finalize())
}

/// `"PATCH /api/v1/materials/12"` — the scope a key is bound to.
pub fn scope_of(method: &Method, path: &str) -> String {
    format!("{method} {path}")
}

/// Only middleware which won the database claim can construct this receipt.
#[derive(Clone)]
pub(crate) struct ClaimedWrite {
    org_id: i64,
    key: String,
    scope: String,
    hash: String,
    user_id: Option<i64>,
}

impl ClaimedWrite {
    /// Store a replayable success in the transaction that performs the write.
    /// If the transaction rolls back, neither the mutation nor its receipt survives.
    pub(crate) async fn complete_in(
        &self,
        tx: &mut crate::db::PgConnection,
        status: StatusCode,
        response: &impl serde::Serialize,
    ) -> ApiResult<()> {
        let body = serde_json::to_string(response)
            .map_err(|_| ApiError::new_internal("Could not encode the completed write."))?;
        let updated = crate::db::query(
            "UPDATE idempotency_record SET response_status = $6, response_body = $7
             WHERE org_id = $1 AND key = $2 AND scope = $3 AND request_hash = $4
               AND user_id IS NOT DISTINCT FROM $5 AND response_status IS NULL",
        )
        .bind(self.org_id)
        .bind(&self.key)
        .bind(&self.scope)
        .bind(&self.hash)
        .bind(self.user_id)
        .bind(i32::from(status.as_u16()))
        .bind(body)
        .execute(tx)
        .await?;
        if updated.rows_affected() != 1 {
            return Err(ApiError::new_internal(
                "The write receipt could not be recorded.",
            ));
        }
        Ok(())
    }
}

fn scope_for_uri(method: &Method, uri: &axum::http::Uri) -> ApiResult<String> {
    let path = uri.path();
    if path.ends_with("/data-control:import") {
        let axum::extract::Query(query) =
            axum::extract::Query::<crate::data_control::DataControlQuery>::try_from_uri(uri)
                .map_err(|_| ApiError::invalid("query", "Invalid Data Control import options."))?;
        if query.dry_run.unwrap_or(false) {
            return Ok(scope_of(method, &format!("{path}?dryRun=true")));
        }
    }
    Ok(scope_of(method, path))
}

#[derive(Debug)]
pub enum Lookup {
    /// Nothing stored: the caller may perform the work.
    Fresh,
    /// A finished answer is stored: replay it.
    Replay { status: i32, body: String },
    /// The key exists but for different content or scope: the client's bookkeeping
    /// is wrong.
    Reuse,
    /// A request with this key is running right now.
    InFlight,
    /// The caller does not own this key, or is not signed in.
    Refusal(Response),
    /// The store could not answer. Never continue into the write in this case.
    Failed(Box<ApiError>),
}

/// The identity of one idempotent write: the key, its scope and the caller it
/// belongs to. Grouping them keeps `lookup`, `claim` and the claim path at
/// readable arities instead of threading eight values through every call.
struct KeyRef<'a> {
    org_id: i64,
    key: &'a str,
    scope: &'a str,
    method: &'a Method,
    path: &'a str,
    hash: &'a str,
    user_id: Option<i64>,
}

/// The stored side of a lookup, grouped for the same reason.
struct StoredLookup<'a> {
    user: Option<i64>,
    scope: &'a str,
    hash: &'a str,
    status: Option<i32>,
    body: Option<&'a str>,
}

/// Runs before the handler: claims the key, and either replays an answer or lets the
/// request through.
pub async fn middleware(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let method = request.method().clone();
    if matches!(method, Method::GET | Method::HEAD | Method::OPTIONS) {
        return next.run(request).await;
    }

    let Some(key) = request
        .headers()
        .get(KEY_HEADER)
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
    else {
        // No key means the client did not ask for the protection. A write without one
        // is still performed: the header is opt-in, because a client that cannot
        // generate a key yet must not be locked out of writing.
        return next.run(request).await;
    };

    if uuid::Uuid::parse_str(&key).is_err() {
        // A key that is not a UUID is not a key the store can reason about: a value
        // like a timestamp would let two devices collide.
        return ApiError::invalid(KEY_HEADER, "Idempotency-Key must be a UUID.").into_response();
    }

    // The body has to be read to hash it, then put back: the handler still needs it.
    let (parts, body) = request.into_parts();
    // An import is a workbook, and `ApiUpload` accepts up to 64 MiB of it. The
    // idempotency buffer used to stop at 8 MiB, so the desktop's import — which
    // always sends a key — failed HERE with a generic 400 before the importer
    // ever saw the file. Match the upload ceiling on import routes only; ordinary
    // JSON writes stay small.
    let limit = if parts.uri.path().to_ascii_lowercase().contains(":import") {
        64 * 1024 * 1024
    } else if method == Method::POST
        && parts.uri.path().starts_with("/api/v1/wps/revisions/")
        && parts.uri.path().ends_with("/files")
    {
        // The file itself can be 25 MiB; multipart framing also needs space.
        crate::wps::MAX_WPS_FILE_BYTES + 1024 * 1024
    } else {
        8 * 1024 * 1024
    };
    let bytes = match to_bytes(body, limit).await {
        Ok(bytes) => bytes,
        Err(error) => {
            use std::error::Error as _;
            return if error
                .source()
                .is_some_and(|cause| cause.is::<http_body_util::LengthLimitError>())
            {
                ApiError::payload_too_large()
            } else {
                ApiError::invalid("body", "The request body could not be read.")
            }
            .into_response();
        }
    };
    let hash = hash_request(&bytes);
    let path = parts.uri.path().to_string();
    let scope = match scope_for_uri(&method, &parts.uri) {
        Ok(scope) => scope,
        Err(error) => return error.into_response(),
    };
    let caller = parts
        .extensions
        .get::<Option<CurrentUser>>()
        .cloned()
        .flatten();
    let user_id = caller.as_ref().map(|user| user.id);
    let org_id = match idempotency_org_id(&state, caller.as_ref()).await {
        Ok(id) => id,
        Err(error) => return error.into_response(),
    };
    let request = Request::from_parts(parts, Body::from(bytes));
    let key_ref = KeyRef {
        org_id,
        key: &key,
        scope: &scope,
        method: &method,
        path: &path,
        hash: &hash,
        user_id,
    };

    let lookup_result = lookup(&state, &key_ref).await;
    match lookup_result {
        Lookup::Replay { status, body } => stored_response(
            status,
            body,
            user_id,
            || tracing::info!(scope = %scope, "replaying a stored answer"),
        ),
        Lookup::Reuse => refusal_or_reuse(user_id),
        Lookup::Refusal(response) => response,
        Lookup::InFlight => {
            // Like .NET's SettleAfterLostRace, look again before refusing: the
            // winner may have committed during the round trip. Replay is the only
            // answer that can be settled; a still-running request must retry.
            match lookup(&state, &key_ref).await {
                Lookup::Replay { status, body } => stored_response(
                    status,
                    body,
                    user_id,
                    || tracing::info!(scope = %scope, "replaying an answer committed during a race"),
                ),
                Lookup::Failed(error) => (*error).into_response(),
                Lookup::Refusal(response) => response,
                Lookup::Fresh | Lookup::InFlight | Lookup::Reuse => refusal_or_reuse(user_id),
            }
        }
        Lookup::Fresh => proceed_after_claim(&state, &key_ref, request, next).await,
        Lookup::Failed(error) => (*error).into_response(),
    }
}

fn refusal_or_reuse(user_id: Option<i64>) -> Response {
    if let Some(error) = replay_may_be_served(user_id) {
        error.into_response()
    } else {
        ApiError::idempotency_reuse().into_response()
    }
}

/// An idempotency record belongs to the organisation of the person who sent
/// the request — the same rule `ResolveOrgIdAsync` holds on the .NET side:
/// authenticated requests are scoped to the CALLER's org, and only an
/// anonymous write (a sign-in that carries the protection) falls back to the
/// deployment's first organisation. Scoping a signed-in request to "org #1"
/// would put one caller's keys in another org's row space, and a store lookup
/// from a different org would read them.
async fn idempotency_org_id(state: &AppState, caller: Option<&CurrentUser>) -> ApiResult<i64> {
    if let Some(user) = caller {
        return Ok(user.org_id);
    }
    Ok(
        crate::db::query_scalar::<_, i64>("SELECT id FROM org ORDER BY id LIMIT 1")
            .fetch_optional(&state.pool)
            .await?
            .unwrap_or(1),
    )
}

async fn proceed_after_claim(
    state: &AppState,
    key: &KeyRef<'_>,
    mut request: Request,
    next: Next,
) -> Response {
    let claim_refusal = claim(state, key).await;
    if let Some(response) = claim_refusal {
        // A conflict means the row already existed. Look once more before refusing:
        // the winner may have committed between its INSERT and our second lookup.
        if response.status() == StatusCode::CONFLICT {
            return match lookup(state, key).await {
                Lookup::Replay { status, body } => stored_response(
                    status,
                    body,
                    key.user_id,
                    || tracing::info!(scope = %key.scope, "replaying an answer committed during a race"),
                ),
                Lookup::Failed(error) => (*error).into_response(),
                Lookup::Refusal(refusal) => return refusal,
                Lookup::Fresh | Lookup::InFlight | Lookup::Reuse => response,
            };
        }
        return response;
    }

    request.extensions_mut().insert(ClaimedWrite {
        org_id: key.org_id,
        key: key.key.to_string(),
        scope: key.scope.to_string(),
        hash: key.hash.to_string(),
        user_id: key.user_id,
    });
    let response = next.run(request).await;
    let status = response.status().as_u16() as i32;

    // Capture the body so a later retry can be answered with exactly the same bytes.
    let (parts, body) = response.into_parts();
    let bytes = match to_bytes(body, 32 * 1024 * 1024).await {
        Ok(bytes) => bytes,
        Err(_) => {
            // Never leave a claim behind when its response could not be captured:
            // the client would be told "in flight" forever by a request that ended.
            abandon(state, key.org_id, key.key).await;
            return Response::builder()
                .status(StatusCode::INTERNAL_SERVER_ERROR)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"error":{"code":"internal_error","message":"The server could not complete the request."}}"#,
                ))
                .expect("a fixed 500 response is valid");
        }
    };
    if (200..300).contains(&status) {
        let text = String::from_utf8_lossy(&bytes).into_owned();
        complete(state, key.org_id, key.key, status, &text).await;
    } else {
        // A refusal is not a result to replay: the client may fix the problem and
        // send the same key again.
        abandon(state, key.org_id, key.key).await;
    }
    Response::from_parts(parts, Body::from(bytes))
}

fn stored_response(
    status: i32,
    body: String,
    user_id: Option<i64>,
    log: impl FnOnce(),
) -> Response {
    // Authentication has already resolved this request's bearer token. A logout
    // that just succeeded cannot authenticate its own retry, so the second request
    // is anonymous and must be refused like .NET.
    if let Some(error) = replay_may_be_served(user_id) {
        return error.into_response();
    }
    log();
    let mut response = Response::new(Body::from(body));
    *response.status_mut() = StatusCode::from_u16(status.max(1) as u16).unwrap_or(StatusCode::OK);
    response.headers_mut().insert(
        header::HeaderName::from_static("idempotent-replay"),
        header::HeaderValue::from_static("true"),
    );
    // The reference middleware stores only the status and body; replay does not
    // promise the original Content-Type. JSON is the only successful stored
    // response shape here, so label it explicitly rather than return untyped bytes.
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("application/json"),
    );
    response
}

/// The contract keeps a completed record for 24 hours; the Rust port never
/// pruned them, so `idempotency_record` grew by one row per write forever and
/// every lookup walked an ever-larger index. One hourly pass, plus one at boot,
/// deletes only records past the replay window. An in-flight claim (NULL status)
/// older than a day is stale by definition and goes too.
pub fn spawn_prune_task(pool: crate::db::PgPool) {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(std::time::Duration::from_secs(60 * 60));
        loop {
            tick.tick().await;
            // `expires_at` is the column the schema indexes for exactly this
            // sweep, and `claim` writes it as now() + 24 h.
            match crate::db::query("DELETE FROM idempotency_record WHERE expires_at < now()")
                .execute(&pool)
                .await
            {
                Ok(result) if result.rows_affected() > 0 => {
                    tracing::info!(
                        removed = result.rows_affected(),
                        "pruned idempotency records past the replay window"
                    );
                }
                Ok(_) => {}
                Err(error) => tracing::warn!(error = %error, "idempotency prune failed"),
            }
        }
    });
}

async fn lookup(state: &AppState, key: &KeyRef<'_>) -> Lookup {
    let row =
        match crate::db::query_as::<_, (Option<i64>, String, String, Option<i32>, Option<String>)>(
            "SELECT user_id, scope, request_hash, response_status, response_body
         FROM idempotency_record
         WHERE org_id = $1 AND key = $2",
        )
        .bind(key.org_id)
        .bind(key.key)
        .fetch_optional(&state.pool)
        .await
        {
            Ok(row) => row,
            Err(error) => {
                // A store outage must not look like a fresh key. Continuing would run
                // a write whose duplicate cannot be recognised when the store recovers.
                let error = if key.user_id.is_none() {
                    ApiError::not_signed_in()
                } else {
                    ApiError::from(error)
                };
                return Lookup::Failed(Box::new(error));
            }
        };

    let Some((stored_user, stored_scope, stored_hash, status, body)) = row else {
        return Lookup::Fresh;
    };

    // A UUID is not a secret. Ownership is checked before scope/hash so an
    // anonymous caller or a different signed-in user never receives the response.
    // Scope AND hash must both match; an empty successful body is still replayable,
    // while a missing status means the claim is still in flight.
    classify_lookup(
        StoredLookup {
            user: stored_user,
            scope: &stored_scope,
            hash: &stored_hash,
            status,
            body: body.as_deref(),
        },
        key,
    )
}

fn classify_lookup(stored: StoredLookup<'_>, key: &KeyRef<'_>) -> Lookup {
    // A UUID is not a secret. Ownership is checked before scope/hash so an
    // anonymous caller or a different signed-in user never receives the response.
    if stored.user != key.user_id {
        return Lookup::Refusal(refusal_or_reuse(key.user_id));
    }
    // Scope AND hash must both match. Dropping the scope would replay one PATCH's
    // answer for a different row whose body happens to be identical.
    if stored.scope != key.scope || stored.hash != key.hash {
        return Lookup::Reuse;
    }
    // Only successful writes are stored. A status without a body is not replayable,
    // and an empty body still belongs to the caller rather than becoming a conflict.
    let Some(status) = stored.status else {
        return Lookup::InFlight;
    };
    Lookup::Replay {
        status,
        body: stored.body.unwrap_or_default().to_string(),
    }
}

/// Returns `None` when this caller won the claim, or the refusal when it did not.
async fn claim(state: &AppState, key: &KeyRef<'_>) -> Option<Response> {
    let result = crate::db::query(
        "INSERT INTO idempotency_record
             (key, org_id, user_id, scope, method, path, request_hash, created_by, expires_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $3, now() + interval '24 hours')
         ON CONFLICT (org_id, key) DO NOTHING",
    )
    .bind(key.key)
    .bind(key.org_id)
    .bind(key.user_id)
    .bind(key.scope)
    .bind(key.method.as_str())
    .bind(key.path)
    .bind(key.hash)
    .execute(&state.pool)
    .await;

    match result {
        Ok(done) => {
            (done.rows_affected() != 1).then(|| ApiError::idempotency_reuse().into_response())
        }
        Err(error) => {
            tracing::error!(error = %error, "could not claim an idempotency key");
            // Failure is not proof that another request won the claim. Return the
            // database refusal instead of sending a misleading key-reuse 409.
            if key.user_id.is_none() {
                return Some(ApiError::not_signed_in().into_response());
            }
            Some(ApiError::from(error).into_response())
        }
    }
}

async fn complete(state: &AppState, org_id: i64, key: &str, status: i32, body: &str) {
    if let Err(error) = crate::db::query(
        "UPDATE idempotency_record SET response_status = $3, response_body = $4
         WHERE org_id = $1 AND key = $2 AND response_status IS NULL",
    )
    .bind(org_id)
    .bind(key)
    .bind(status)
    .bind(body)
    .execute(&state.pool)
    .await
    {
        tracing::warn!(error = %error, "could not store the reply for a claimed key");
    }
}

async fn abandon(state: &AppState, org_id: i64, key: &str) {
    if let Err(error) = crate::db::query(
        "DELETE FROM idempotency_record WHERE org_id = $1 AND key = $2 AND response_status IS NULL",
    )
    .bind(org_id)
    .bind(key)
    .execute(&state.pool)
    .await
    {
        tracing::warn!(error = %error, "could not abandon a claimed key");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn current(user_id: Option<i64>) -> KeyRef<'static> {
        KeyRef {
            org_id: 1,
            key: "key",
            scope: "PATCH /row",
            method: &Method::PATCH,
            path: "/row",
            hash: "HASH",
            user_id,
        }
    }

    #[test]
    fn the_hash_is_upper_case_hex_like_the_net_store() {
        let hash = hash_request(br#"{"version":1}"#);
        assert_eq!(hash, hash.to_uppercase());
        assert_eq!(hash.len(), 64);
        // Same bytes, same hash: the stored value is compared, not recomputed loosely.
        assert_eq!(hash, hash_request(br#"{"version":1}"#));
        assert_ne!(hash, hash_request(br#"{"version":2}"#));
    }

    #[test]
    fn an_anonymous_replay_is_refused_even_on_an_auth_endpoint() {
        let error = replay_may_be_served(None).expect("anonymous replay must be refused");
        assert_eq!(error.code, "not_signed_in");
        assert!(replay_may_be_served(Some(7)).is_none());
    }

    #[test]
    fn a_key_from_another_user_is_never_replayed() {
        let result = classify_lookup(
            StoredLookup {
                user: Some(8),
                scope: "PATCH /row",
                hash: "HASH",
                status: Some(200),
                body: Some("private response"),
            },
            &current(Some(7)),
        );
        let Lookup::Refusal(response) = result else {
            panic!("another user's key must be refused");
        };
        assert_eq!(response.status(), StatusCode::CONFLICT);

        let anonymous = classify_lookup(
            StoredLookup {
                user: Some(8),
                scope: "PATCH /row",
                hash: "HASH",
                status: Some(200),
                body: Some("private response"),
            },
            &current(None),
        );
        let Lookup::Refusal(response) = anonymous else {
            panic!("an anonymous caller must not learn that a key exists");
        };
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }

    #[test]
    fn an_empty_success_body_is_still_a_replay() {
        let result = classify_lookup(
            StoredLookup {
                user: Some(7),
                scope: "PATCH /row",
                hash: "HASH",
                status: Some(204),
                body: None,
            },
            &current(Some(7)),
        );
        assert!(matches!(
            result,
            Lookup::Replay { status: 204, body } if body.is_empty()
        ));
        let result = classify_lookup(
            StoredLookup {
                user: Some(7),
                scope: "PATCH /row",
                hash: "HASH",
                status: None,
                body: None,
            },
            &current(Some(7)),
        );
        assert!(matches!(result, Lookup::InFlight));
    }

    #[test]
    fn qc_write_scopes_are_distinct_per_verb_and_path() {
        use crate::idempotency::scope_of;
        use axum::http::Method;

        let inspections = "/api/v1/projects/P/qc/inspections";
        let holds = "/api/v1/projects/P/qc/holds";
        let result7 = "/api/v1/projects/P/qc/inspections/7:result";
        let result8 = "/api/v1/projects/P/qc/inspections/8:result";
        assert_eq!(
            scope_of(&Method::POST, inspections),
            "POST /api/v1/projects/P/qc/inspections"
        );
        assert_ne!(
            scope_of(&Method::POST, inspections),
            scope_of(&Method::POST, holds)
        );
        assert_ne!(
            scope_of(&Method::POST, result7),
            scope_of(&Method::POST, result8)
        );
        assert_ne!(
            scope_of(&Method::POST, inspections),
            scope_of(&Method::PATCH, inspections)
        );
    }

    #[test]
    fn the_scope_names_the_verb_and_the_path() {
        assert_eq!(
            scope_of(&Method::PATCH, "/api/v1/materials/12"),
            "PATCH /api/v1/materials/12"
        );
        // Two rows, two scopes: the same body on a different row is a different
        // request, and replaying one answer for the other would be a silent wrong
        // write.
        assert_ne!(
            scope_of(&Method::PATCH, "/api/v1/materials/12"),
            scope_of(&Method::PATCH, "/api/v1/materials/13")
        );
    }
}
