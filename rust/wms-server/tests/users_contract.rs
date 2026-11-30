//! PostgreSQL-backed contract tests for application-account management.
//!
//! <para>Each run creates a new database from `WMS_TEST_CONNECTION`, applies the
//! repository's real migrations and drops the scratch database on both success
//! and failure. Fixture passwords are random and never reach the shared `wms`
//! database. The route table is built here because route mounting belongs to the
//! integrator's `routes.rs`, outside this task's file scope.</para>

use std::time::{SystemTime, UNIX_EPOCH};

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request as HttpRequest, StatusCode};
use axum::routing::{get, patch, post};
use futures_util::FutureExt;
use serde_json::{Value, json};
use tower::util::ServiceExt;
use wms_server::auth::Sessions;
use wms_server::config::Config;
use wms_server::db::{self, PgPool};
use wms_server::permission_gate;
use wms_server::security;
use wms_server::{AppState, users};

struct ScratchDatabase {
    admin: PgPool,
    name: String,
}

impl ScratchDatabase {
    async fn create(base_url: &str) -> Self {
        Self {
            admin: db::connect(base_url).await.expect("connect to PostgreSQL"),
            name: String::new(),
        }
    }

    async fn prepare(&mut self, base_url: &str) -> String {
        self.name = format!(
            "wms_users_test_{}_{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("clock is after the Unix epoch")
                .as_nanos()
        );
        db::query(&format!("CREATE DATABASE {}", self.name))
            .execute(&self.admin)
            .await
            .expect("create scratch database");
        self.url(base_url)
    }

    async fn cleanup(&self) {
        if self.name.is_empty() {
            return;
        }
        if let Err(error) = db::query(&format!(
            "DROP DATABASE IF EXISTS {} WITH (FORCE)",
            self.name
        ))
        .execute(&self.admin)
        .await
        {
            eprintln!(
                "warning: could not drop scratch database {}: {error}",
                self.name
            );
        }
    }

    fn url(&self, base_url: &str) -> String {
        // Only the database name changes. The base URL is a trusted test setting,
        // never a value copied from a response.
        let (prefix, _) = base_url
            .rsplit_once('/')
            .expect("PostgreSQL URL has a database path");
        format!("{prefix}/{}", self.name)
    }
}

async fn scratch() -> Option<(String, ScratchDatabase, PgPool)> {
    let base = std::env::var("WMS_TEST_CONNECTION")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())?;
    let base_url = super_database_url(&base);
    let mut database = ScratchDatabase::create(&base_url).await;
    let url = database.prepare(&base_url).await;
    let pool = db::connect(&url)
        .await
        .expect("connect to scratch database");
    Some((url, database, pool))
}

fn scratch_migrations() -> Vec<wms_server::migrations::Migration> {
    let crate_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let workspace = crate_dir
        .parent()
        .expect("crate has a parent")
        .parent()
        .expect("crate parent has a parent");
    wms_server::migrations::load_from_dir(&workspace.join("db/migrations"))
        .expect("load real migrations")
}

/// Maintenance connections must not target the database named by the gate:
/// PostgreSQL refuses CREATE/DROP DATABASE while connected to that database.
fn super_database_url(connection: &str) -> String {
    if connection.contains("://") {
        let mut url = connection
            .parse::<url::Url>()
            .expect("parse WMS_TEST_CONNECTION URL");
        url.set_path("/postgres");
        return url.to_string();
    }
    let mut host = "localhost".to_string();
    let mut port = 5432u16;
    let mut username = String::new();
    let mut password = String::new();
    let mut sslmode = String::new();
    for part in connection.split(';') {
        let Some((key, value)) = part.split_once('=') else {
            continue;
        };
        let (key, value) = (key.trim(), value.trim());
        match key.to_ascii_lowercase().as_str() {
            "host" | "server" => host = value.to_string(),
            "port" => port = value.parse().expect("parse PostgreSQL port"),
            "username" | "user id" | "user" | "uid" => username = value.to_string(),
            "password" | "pwd" => password = value.to_string(),
            "sslmode" => sslmode = value.to_string(),
            _ => {}
        }
    }
    let userinfo = if password.is_empty() {
        encode_component(&username)
    } else {
        format!(
            "{}:{}",
            encode_component(&username),
            encode_component(&password)
        )
    };
    let query = if sslmode.is_empty() {
        String::new()
    } else {
        format!("?sslmode={}", encode_component(&sslmode))
    };
    format!("postgres://{userinfo}@{host}:{port}/postgres{query}")
}

fn encode_component(text: &str) -> String {
    let mut result = String::new();
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            result.push(byte as char);
        } else {
            result.push_str(&format!("%{byte:02X}"));
        }
    }
    result
}

fn random_secret() -> String {
    format!("{}-UsersA9!", uuid::Uuid::new_v4().simple())
}

struct Fixture {
    own_org: i64,
    other_org: i64,
    admin_id: i64,
    operator_id: i64,
    other_admin_id: i64,
    admin_password: String,
    operator_password: String,
    admin_token: String,
    operator_token: String,
    other_token: String,
    own_project: String,
    other_project: String,
}

impl Fixture {
    async fn create(pool: &PgPool) -> Self {
        let suffix = uuid::Uuid::new_v4().simple().to_string();
        let own_org: i64 =
            db::query_scalar("INSERT INTO org(code, name) VALUES ($1, $2) RETURNING id")
                .bind(format!("UA-{suffix}"))
                .bind("Users test A")
                .fetch_one(pool)
                .await
                .expect("insert own org");
        let other_org: i64 =
            db::query_scalar("INSERT INTO org(code, name) VALUES ($1, $2) RETURNING id")
                .bind(format!("UB-{suffix}"))
                .bind("Users test B")
                .fetch_one(pool)
                .await
                .expect("insert other org");

        let admin_password = random_secret();
        let operator_password = random_secret();
        let other_password = random_secret();
        let admin_username = format!("admin-{suffix}");
        let operator_username = format!("operator-{suffix}");
        let other_username = format!("other-{suffix}");
        let admin_id = insert_user(pool, own_org, &admin_username, "Admin", &admin_password).await;
        let operator_id = insert_user(
            pool,
            own_org,
            &operator_username,
            "Operator",
            &operator_password,
        )
        .await;
        let other_admin_id =
            insert_user(pool, other_org, &other_username, "Admin", &other_password).await;
        let own_project = insert_project(pool, own_org, &format!("UPA-{suffix}")).await;
        let other_project = insert_project(pool, other_org, &format!("UPB-{suffix}")).await;
        let admin_token = sign_in(pool, &admin_username, &admin_password).await;
        let operator_token = sign_in(pool, &operator_username, &operator_password).await;
        let other_token = sign_in(pool, &other_username, &other_password).await;

        Self {
            own_org,
            other_org,
            admin_id,
            operator_id,
            other_admin_id,
            admin_password,
            operator_password,
            admin_token,
            operator_token,
            other_token,
            own_project,
            other_project,
        }
    }
}

async fn insert_user(
    pool: &PgPool,
    org_id: i64,
    username: &str,
    role: &str,
    password: &str,
) -> i64 {
    db::query_scalar(
        "INSERT INTO app_user(org_id, username, display_name, password_hash, role)
         VALUES ($1, $2, $2, $3, $4) RETURNING id",
    )
    .bind(org_id)
    .bind(username)
    // A lower iteration count keeps the fixture fast while exercising the exact
    // stored format verified by the security module's .NET-compatibility tests.
    .bind(security::hash_password(password, 1_000))
    .bind(role)
    .fetch_one(pool)
    .await
    .expect("insert fixture user")
}

async fn insert_project(pool: &PgPool, org_id: i64, code: &str) -> String {
    db::query_scalar(
        "INSERT INTO project(org_id, code, name, client)
         VALUES ($1, $2, $2, 'Users test client') RETURNING code::text",
    )
    .bind(org_id)
    .bind(code)
    .fetch_one(pool)
    .await
    .expect("insert fixture project")
}

async fn sign_in(pool: &PgPool, username: &str, password: &str) -> String {
    Sessions::new(pool)
        .sign_in(username, password, Some("users parity test"))
        .await
        .expect("sign in fixture user")
        .access_token
}

fn app(pool: PgPool, database_url: &str, enable_writes: bool) -> Router {
    let state = AppState::new(
        pool.clone(),
        Config {
            database_url: database_url.into(),
            bind: "127.0.0.1:0".into(),
            migrations_dir: "db/migrations".into(),
            enable_writes,
            enable_export_logging: false,
        },
    );
    let mut api = Router::new()
        .route("/api/v1/users", get(users::list))
        .route("/api/v1/users/{id}", get(users::get))
        .route("/api/v1/users/{id}/sessions", get(users::list_sessions));
    if enable_writes {
        // The handler never reads this flag. This test mirrors the production
        // router's ownership decision so disabled writes stay absent.
        api = api
            .route("/api/v1/users", post(users::create))
            .route("/api/v1/users/{id}", patch(users::update))
            .route("/api/v1/users/{id}/password", post(users::change_password));
    }
    api.layer(axum::middleware::from_fn_with_state(
        pool.clone(),
        permission_gate::load_for_request,
    ))
    .layer(axum::middleware::from_fn_with_state(
        state.clone(),
        wms_server::idempotency::middleware,
    ))
    // Resolve the real bearer token through the same session service as the
    // production router. Its private wrapper supplies only request extensions.
    .layer(axum::middleware::from_fn_with_state(pool, authenticate))
    .with_state(state)
}

async fn authenticate(
    axum::extract::State(pool): axum::extract::State<PgPool>,
    mut request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    request
        .extensions_mut()
        .insert(None::<wms_server::auth::CurrentUser>);
    let token = request
        .headers()
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| {
            value
                .strip_prefix("Bearer ")
                .or_else(|| value.strip_prefix("bearer "))
        })
        .map(str::trim)
        .filter(|value| !value.is_empty());
    if let Some(token) = token {
        match Sessions::new(&pool).resolve(token).await {
            Ok(Some(user)) => {
                request.extensions_mut().insert(Some(user));
            }
            Ok(None) => {}
            Err(error) => return axum::response::IntoResponse::into_response(error),
        }
    }
    next.run(request).await
}

async fn send(
    app: &Router,
    token: Option<&str>,
    method: &str,
    path: &str,
    body: Value,
) -> (StatusCode, Value, bool) {
    let mut request = HttpRequest::builder()
        .method(method)
        .uri(path)
        .header("content-type", "application/json");
    if let Some(token) = token {
        request = request.header("authorization", format!("Bearer {token}"));
    }
    let response = app
        .clone()
        .oneshot(request.body(Body::from(body.to_string())).expect("request"))
        .await
        .expect("response");
    let status = response.status();
    let replay = response
        .headers()
        .get("idempotent-replay")
        .is_some_and(|value| value == "true");
    let location = response
        .headers()
        .get("location")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_string();
    let bytes = to_bytes(response.into_body(), 1024 * 1024)
        .await
        .expect("response body");
    let mut value = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).expect("JSON response")
    };
    if !location.is_empty() {
        value["_location"] = Value::String(location);
    }
    (status, value, replay)
}

async fn count(pool: &PgPool, sql: &str, user_id: i64) -> i64 {
    db::query_scalar(sql)
        .bind(user_id)
        .fetch_one(pool)
        .await
        .expect("count rows")
}

async fn audit_count(pool: &PgPool, user_id: i64, action: &str) -> i64 {
    db::query_scalar(
        "SELECT count(*) FROM audit_log
         WHERE org_id = (SELECT org_id FROM app_user WHERE id = $1)
           AND entity = 'app_user' AND entity_id = $1::text AND action = $2",
    )
    .bind(user_id)
    .bind(action)
    .fetch_one(pool)
    .await
    .expect("count audit rows")
}

async fn stored_hash(pool: &PgPool, user_id: i64) -> String {
    db::query_scalar("SELECT password_hash FROM app_user WHERE id = $1")
        .bind(user_id)
        .fetch_one(pool)
        .await
        .expect("stored hash")
}

async fn assert_status(
    app: &Router,
    token: Option<&str>,
    method: &str,
    path: &str,
    body: Value,
    expected: StatusCode,
) -> Value {
    let (status, value, _) = send(app, token, method, path, body).await;
    assert_eq!(status, expected, "{method} {path}: {value}");
    value
}

#[tokio::test(flavor = "multi_thread")]
async fn users_operations_match_the_dotnet_contract_and_org_fence() {
    let Some((url, database, pool)) = scratch().await else {
        eprintln!("skip: WMS_TEST_CONNECTION is not set");
        return;
    };
    let migrations = scratch_migrations();
    let result = std::panic::AssertUnwindSafe(async {
        wms_server::migrations::apply(&pool, &migrations)
            .await
            .expect("apply real migrations");
        verify_users_contract(&pool, &url)
            .await
            .expect("users API contract");
        Ok::<(), ()>(())
    })
    .catch_unwind()
    .await;

    // Assertions unwind only after cleanup, so a red test still leaves no DB.
    drop(pool);
    database.cleanup().await;
    let _ = result.expect("users API contract");
}

async fn verify_users_contract(pool: &PgPool, database_url: &str) -> Result<(), String> {
    let fixture = Fixture::create(pool).await;
    assert_eq!(
        db::query_scalar::<_, i64>("SELECT org_id FROM app_user WHERE id = $1")
            .bind(fixture.other_admin_id)
            .fetch_one(pool)
            .await
            .unwrap(),
        fixture.other_org,
        "the foreign fixture really belongs to the other organisation"
    );
    // A stale PBKDF2 hash is upgraded on the next successful sign-in, on
    // both hosts, in the same statement that clears the lockout.
    db::query("UPDATE app_user SET password_hash = $1 WHERE id = $2")
        .bind(wms_server::security::hash_password(
            &fixture.admin_password,
            1_000,
        ))
        .bind(fixture.admin_id)
        .execute(pool)
        .await
        .expect("downgrade the stored hash");
    let rehash_username: String =
        db::query_scalar("SELECT username::text FROM app_user WHERE id = $1")
            .bind(fixture.admin_id)
            .fetch_one(pool)
            .await
            .expect("fixture username");
    assert!(
        Sessions::new(pool)
            .sign_in(&rehash_username, &fixture.admin_password, None)
            .await
            .is_ok()
    );
    let upgraded: String =
        db::query_scalar("SELECT password_hash::text FROM app_user WHERE id = $1")
            .bind(fixture.admin_id)
            .fetch_one(pool)
            .await
            .expect("upgraded hash");
    assert_eq!(
        wms_server::security::iterations_in(&upgraded),
        Some(wms_server::security::DEFAULT_ITERATIONS)
    );

    // The parity fixture below asserts one session per account; the extra
    // rehash sign-in is a test artefact, so remove it now that it proved the
    // upgrade. Keep the fixture's original token alive.
    db::query(
        "DELETE FROM auth_session WHERE user_id = $1 AND id NOT IN
         (SELECT id FROM auth_session WHERE user_id = $1 ORDER BY id LIMIT 1)",
    )
    .bind(fixture.admin_id)
    .execute(pool)
    .await
    .expect("remove the test-only rehash session");

    // Auth events are facts in the same audit trail as admin writes. The old
    // bare INSERT omitted diff_json (NOT NULL), so every failed sign-in was
    // silently swallowed; .NET writes one row with diff '{}' per attempt.
    assert_eq!(
        audit_count(pool, fixture.admin_id, "sign-in").await,
        2,
        "every successful sign-in writes an audit fact"
    );
    let admin_username: String =
        db::query_scalar("SELECT username::text FROM app_user WHERE id = $1")
            .bind(fixture.admin_id)
            .fetch_one(pool)
            .await
            .expect("fixture username");
    let failed_before = audit_count(pool, fixture.admin_id, "sign-in-failed:wrong_password").await;
    assert!(
        Sessions::new(pool)
            .sign_in(&admin_username, "definitely-not-the-password", None)
            .await
            .is_err()
    );
    assert_eq!(
        audit_count(pool, fixture.admin_id, "sign-in-failed:wrong_password").await,
        failed_before + 1
    );
    let diff: String = db::query_scalar(
        "SELECT diff_json::text FROM audit_log
         WHERE entity = 'app_user' AND entity_id = $1::text
           AND action = 'sign-in-failed:wrong_password'
         ORDER BY id DESC LIMIT 1",
    )
    .bind(fixture.admin_id)
    .fetch_one(pool)
    .await
    .expect("failed sign-in audit row");
    assert_eq!(diff, "{}");
    assert!(
        Sessions::new(pool)
            .sign_in("no-such-user-for-audit", "x", None)
            .await
            .is_err()
    );
    assert_eq!(
        db::query_scalar::<_, i64>(
            "SELECT count(*) FROM audit_log WHERE entity_id = 'no-such-user-for-audit'"
        )
        .fetch_one(pool)
        .await
        .unwrap(),
        0,
        "an unknown name has no trustworthy org to attribute an audit row to"
    );

    let test_app = app(pool.clone(), database_url, true);

    // Authentication and Admin-only management fences use the common envelope.
    assert_status(
        &test_app,
        None,
        "GET",
        "/api/v1/users",
        Value::Null,
        StatusCode::UNAUTHORIZED,
    )
    .await;
    let operator_list = assert_status(
        &test_app,
        Some(&fixture.operator_token),
        "GET",
        "/api/v1/users",
        Value::Null,
        StatusCode::FORBIDDEN,
    )
    .await;
    assert_eq!(operator_list["error"]["code"], "forbidden");

    // Org fence runs BEFORE the permission gate: the other organisation's Admin
    // and an unknown id are both 404, including for an Operator caller.
    for token in [
        Some(fixture.admin_token.as_str()),
        Some(fixture.operator_token.as_str()),
    ] {
        for id in [fixture.other_admin_id, i64::MAX] {
            assert_status(
                &test_app,
                token,
                "GET",
                &format!("/api/v1/users/{id}"),
                Value::Null,
                StatusCode::NOT_FOUND,
            )
            .await;
            assert_status(
                &test_app,
                token,
                "GET",
                &format!("/api/v1/users/{id}/sessions"),
                Value::Null,
                StatusCode::NOT_FOUND,
            )
            .await;
        }
    }
    assert_status(
        &test_app,
        Some(&fixture.other_token),
        "PATCH",
        &format!("/api/v1/users/{}", fixture.admin_id),
        json!({"displayName":"Cross-org overwrite"}),
        StatusCode::NOT_FOUND,
    )
    .await;
    assert_status(
        &test_app,
        Some(&fixture.other_token),
        "POST",
        &format!("/api/v1/users/{}/password", fixture.admin_id),
        json!({"currentPassword":fixture.admin_password,"newPassword":random_secret()}),
        StatusCode::NOT_FOUND,
    )
    .await;

    // Same-org other-user management is 403, while self sessions remain open to
    // an Operator. No hash or token appears in either response shape.
    assert_status(
        &test_app,
        Some(&fixture.operator_token),
        "GET",
        &format!("/api/v1/users/{}", fixture.admin_id),
        Value::Null,
        StatusCode::FORBIDDEN,
    )
    .await;
    assert_status(
        &test_app,
        Some(&fixture.operator_token),
        "GET",
        &format!("/api/v1/users/{}/sessions", fixture.admin_id),
        Value::Null,
        StatusCode::FORBIDDEN,
    )
    .await;
    let admin_sessions = assert_status(
        &test_app,
        Some(&fixture.admin_token),
        "GET",
        &format!("/api/v1/users/{}/sessions", fixture.admin_id),
        Value::Null,
        StatusCode::OK,
    )
    .await;
    assert_eq!(admin_sessions.as_array().unwrap().len(), 1);
    assert_status(
        &test_app,
        Some(&fixture.operator_token),
        "POST",
        &format!("/api/v1/users/{}/password", fixture.admin_id),
        json!({"currentPassword":fixture.admin_password,"newPassword":random_secret()}),
        StatusCode::FORBIDDEN,
    )
    .await;
    assert_status(
        &test_app,
        Some(&fixture.operator_token),
        "PATCH",
        &format!("/api/v1/users/{}", fixture.admin_id),
        json!({"displayName":"Forbidden"}),
        StatusCode::FORBIDDEN,
    )
    .await;
    let own_sessions = assert_status(
        &test_app,
        Some(&fixture.operator_token),
        "GET",
        &format!("/api/v1/users/{}/sessions", fixture.operator_id),
        Value::Null,
        StatusCode::OK,
    )
    .await;
    assert!(own_sessions.is_array());
    assert_eq!(own_sessions.as_array().unwrap().len(), 1);
    assert_eq!(own_sessions[0]["deviceLabel"], "users parity test");
    assert_eq!(own_sessions[0]["isCurrent"], false);
    assert!(own_sessions[0].get("accessTokenHash").is_none());

    // Validation follows .NET's field names and messages, without creating a row
    // or claiming an audit fact for a refused write.
    let invalid = assert_status(
        &test_app,
        Some(&fixture.admin_token),
        "POST",
        "/api/v1/users",
        json!({"username":"  ","displayName":"","password":"short","role":"Operator"}),
        StatusCode::BAD_REQUEST,
    )
    .await;
    assert_eq!(invalid["error"]["code"], "validation_failed");
    assert_eq!(
        invalid["error"]["fieldErrors"]["username"],
        "Enter a username."
    );
    assert_eq!(
        invalid["error"]["fieldErrors"]["displayName"],
        "Enter a name."
    );
    assert_eq!(
        invalid["error"]["fieldErrors"]["password"],
        "Use at least 8 characters."
    );
    assert_eq!(
        count(
            pool,
            "SELECT count(*) FROM app_user WHERE org_id = $1",
            fixture.own_org
        )
        .await,
        2
    );

    // Create trims values, stores a PBKDF2 hash, grants same-org projects only,
    // and commits its non-secret audit row. Replaying the same key/body returns
    // the exact stored response without creating a second account or audit row.
    let created_password = random_secret();
    let created_username = format!("created-{}", uuid::Uuid::new_v4().simple());
    let create_body = json!({
        "username": format!("  {created_username}  "),
        "displayName": "  Created Operator  ",
        "password": created_password,
        "role": "Operator",
        "projectCodes": [fixture.own_project, fixture.other_project, "DOES-NOT-EXIST"]
    });
    let key = uuid::Uuid::new_v4().to_string();
    let request = HttpRequest::post("/api/v1/users")
        .header("authorization", format!("Bearer {}", fixture.admin_token))
        .header("idempotency-key", &key)
        .header("content-type", "application/json")
        .body(Body::from(create_body.to_string()))
        .unwrap();
    let response = test_app.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
    let location = response.headers()["location"].to_str().unwrap().to_string();
    let created: Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 1024 * 1024).await.unwrap())
            .unwrap();
    let created_id = created["id"].as_i64().expect("created account id");
    assert_eq!(location, format!("/api/v1/users/{created_id}"));
    assert_eq!(created.as_object().unwrap().len(), 1);

    let (replay_status, replay_body, replay) = send_with_key(
        &test_app,
        Some(&fixture.admin_token),
        "POST",
        "/api/v1/users",
        create_body,
        &key,
    )
    .await;
    assert_eq!(replay_status, StatusCode::CREATED);
    assert!(replay);
    assert_eq!(replay_body, created);
    assert_eq!(audit_count(pool, created_id, "create").await, 1);

    let created_summary = assert_status(
        &test_app,
        Some(&fixture.admin_token),
        "GET",
        &format!("/api/v1/users/{created_id}"),
        Value::Null,
        StatusCode::OK,
    )
    .await;
    assert_eq!(created_summary["username"], created_username);
    assert_eq!(created_summary["displayName"], "Created Operator");
    assert_eq!(created_summary["role"], "Operator");
    assert_eq!(created_summary["isActive"], true);
    assert_eq!(
        created_summary["projectCodes"],
        json!([fixture.own_project])
    );
    assert!(created_summary.get("passwordHash").is_none());

    let hash = stored_hash(pool, created_id).await;
    assert!(hash.starts_with("pbkdf2$sha256$600000$"));
    assert_ne!(hash, created_password);
    assert!(security::verify_password(&created_password, &hash));
    let audit_text: String = db::query_scalar(
        "SELECT after_json::text FROM audit_log
         WHERE entity = 'app_user' AND entity_id = $1::text AND action = 'create'",
    )
    .bind(created_id)
    .fetch_one(pool)
    .await
    .unwrap();
    assert!(!audit_text.to_lowercase().contains("password"));
    assert!(!audit_text.contains(&created_password));
    let create_diff: String = db::query_scalar(
        "SELECT diff_json::text FROM audit_log
         WHERE entity = 'app_user' AND entity_id = $1::text AND action = 'create'",
    )
    .bind(created_id)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&create_diff).unwrap(),
        json!({})
    );

    let duplicate = assert_status(
        &test_app,
        Some(&fixture.admin_token),
        "POST",
        "/api/v1/users",
        json!({
            "username": created_summary["username"].as_str().unwrap().to_uppercase(),
            "displayName":"Duplicate",
            "password":random_secret(),
            "role":"Operator"
        }),
        StatusCode::BAD_REQUEST,
    )
    .await;
    assert_eq!(duplicate["error"]["code"], "validation_failed");
    assert_eq!(
        duplicate["error"]["fieldErrors"]["username"],
        "That username is already taken."
    );

    // List is a bare, username-ordered array containing only this org's users.
    let list = assert_status(
        &test_app,
        Some(&fixture.admin_token),
        "GET",
        "/api/v1/users",
        Value::Null,
        StatusCode::OK,
    )
    .await;
    let items = list.as_array().expect("bare account array");
    assert_eq!(items.len(), 3);
    assert!(
        items
            .iter()
            .all(|item| item["id"] != fixture.other_admin_id)
    );
    let names: Vec<&str> = items
        .iter()
        .map(|item| item["username"].as_str().unwrap())
        .collect();
    let mut sorted = names.clone();
    sorted.sort();
    assert_eq!(names, sorted);

    // The explicit self-disable safeguard is an intentional addition to the .NET
    // app-account service. It is refused before the last-admin rule can be counted.
    for body in [json!({"role":"Operator"}), json!({"isActive":false})] {
        let refused = assert_status(
            &test_app,
            Some(&fixture.admin_token),
            "PATCH",
            &format!("/api/v1/users/{}", fixture.admin_id),
            body,
            StatusCode::UNPROCESSABLE_ENTITY,
        )
        .await;
        assert_eq!(refused["error"]["code"], "rejected_by_rule");
        assert_eq!(
            refused["error"]["message"],
            "You cannot deactivate or demote your own account."
        );
    }
    assert_eq!(audit_count(pool, fixture.admin_id, "update").await, 0);
    assert_eq!(
        count(
            pool,
            "SELECT count(*) FROM auth_session WHERE user_id = $1 AND revoked_at IS NULL",
            fixture.admin_id
        )
        .await,
        1
    );

    // A second local Admin makes weakening legal. An inactive target loses every
    // live session; a global-role change does too. Empty projectCodes removes all
    // memberships while absent projectCodes preserves them.
    let second_admin_password = random_secret();
    let second_admin_username = format!("second-{}", uuid::Uuid::new_v4().simple());
    let second_admin_id = insert_user(
        pool,
        fixture.own_org,
        &second_admin_username,
        "Admin",
        &second_admin_password,
    )
    .await;
    let second_admin_token = sign_in(pool, &second_admin_username, &second_admin_password).await;
    // Deactivating an account invalidates its already-issued token. The
    // inactive second Admin cannot be used as the caller for the weakening.
    db::query("UPDATE app_user SET is_active = FALSE WHERE id = $1")
        .bind(second_admin_id)
        .execute(pool)
        .await
        .unwrap();
    assert_status(
        &test_app,
        Some(&second_admin_token),
        "PATCH",
        &format!("/api/v1/users/{}", fixture.admin_id),
        json!({"role":"Operator"}),
        StatusCode::UNAUTHORIZED,
    )
    .await;

    db::query("UPDATE app_user SET is_active = TRUE WHERE id = $1")
        .bind(second_admin_id)
        .execute(pool)
        .await
        .unwrap();
    let second_admin_token = sign_in(pool, &second_admin_username, &second_admin_password).await;
    assert_status(
        &test_app,
        Some(&second_admin_token),
        "PATCH",
        &format!("/api/v1/users/{}", fixture.admin_id),
        json!({"displayName":"Renamed Admin","role":"Operator"}),
        StatusCode::NO_CONTENT,
    )
    .await;
    assert_eq!(audit_count(pool, fixture.admin_id, "update").await, 1);
    let previous_display_name: String =
        db::query_scalar("SELECT username::text FROM app_user WHERE id = $1")
            .bind(fixture.admin_id)
            .fetch_one(pool)
            .await
            .unwrap();
    let update_audit: (Option<String>, Option<String>, String) = db::query_as(
        "SELECT before_json::text, after_json::text, diff_json::text FROM audit_log
         WHERE entity = 'app_user' AND entity_id = $1::text AND action = 'update'
         ORDER BY id DESC LIMIT 1",
    )
    .bind(fixture.admin_id)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(update_audit.0, None);
    assert_eq!(update_audit.1, None);
    let update_diff: Value = serde_json::from_str(&update_audit.2).unwrap();
    assert_eq!(update_diff["displayName"]["before"], previous_display_name);
    assert_eq!(update_diff["displayName"]["after"], "Renamed Admin");
    assert_eq!(update_diff["role"]["before"], "Admin");
    assert_eq!(update_diff["role"]["after"], "Operator");
    assert_eq!(update_diff["isActive"]["before"], true);
    assert_eq!(update_diff["isActive"]["after"], true);
    assert!(!update_audit.2.to_lowercase().contains("password"));
    assert_eq!(
        count(
            pool,
            "SELECT count(*) FROM auth_session WHERE user_id = $1 AND revoked_at IS NULL",
            fixture.admin_id
        )
        .await,
        0
    );
    let role_changed = assert_status(
        &test_app,
        Some(&second_admin_token),
        "GET",
        &format!("/api/v1/users/{}", fixture.admin_id),
        Value::Null,
        StatusCode::OK,
    )
    .await;
    assert_eq!(role_changed["displayName"], "Renamed Admin");
    assert_eq!(role_changed["role"], "Operator");

    assert_status(
        &test_app,
        Some(&second_admin_token),
        "PATCH",
        &format!("/api/v1/users/{created_id}"),
        json!({"displayName":"Grant retained"}),
        StatusCode::NO_CONTENT,
    )
    .await;
    let retained = assert_status(
        &test_app,
        Some(&second_admin_token),
        "GET",
        &format!("/api/v1/users/{created_id}"),
        Value::Null,
        StatusCode::OK,
    )
    .await;
    assert_eq!(retained["projectCodes"], json!([fixture.own_project]));
    assert_status(
        &test_app,
        Some(&second_admin_token),
        "PATCH",
        &format!("/api/v1/users/{created_id}"),
        json!({"projectCodes":[],"isActive":false}),
        StatusCode::NO_CONTENT,
    )
    .await;
    let disabled = assert_status(
        &test_app,
        Some(&second_admin_token),
        "GET",
        &format!("/api/v1/users/{created_id}"),
        Value::Null,
        StatusCode::OK,
    )
    .await;
    assert_eq!(disabled["isActive"], false);
    assert_eq!(disabled["projectCodes"], json!([]));
    assert_status(
        &test_app,
        Some(&fixture.operator_token),
        "GET",
        &format!("/api/v1/users/{created_id}"),
        Value::Null,
        StatusCode::FORBIDDEN,
    )
    .await;

    // Self password change needs no Admin, verifies the current credential,
    // clears lockout, hashes at 600k, revokes every session and writes a secret-free
    // audit row atomically. The old token can no longer authenticate.
    db::query(
        "UPDATE app_user SET failed_attempts = 5, locked_until = now() + interval '1 minute'
         WHERE id = $1",
    )
    .bind(fixture.operator_id)
    .execute(pool)
    .await
    .unwrap();
    // Clear the artificial lock only long enough to create a second real session,
    // then restore it. Authentication checks is_active but not the lock stamp, so
    // the already-issued request token still reaches the password rule.
    let operator_username: String =
        db::query_scalar("SELECT username::text FROM app_user WHERE id = $1")
            .bind(fixture.operator_id)
            .fetch_one(pool)
            .await
            .unwrap();
    db::query("UPDATE app_user SET locked_until = NULL, failed_attempts = 0 WHERE id = $1")
        .bind(fixture.operator_id)
        .execute(pool)
        .await
        .unwrap();
    let extra_operator_token = sign_in(pool, &operator_username, &fixture.operator_password).await;
    db::query(
        "UPDATE app_user SET failed_attempts = 5, locked_until = now() + interval '1 minute'
         WHERE id = $1",
    )
    .bind(fixture.operator_id)
    .execute(pool)
    .await
    .unwrap();

    let wrong_current = assert_status(
        &test_app,
        Some(&fixture.operator_token),
        "POST",
        &format!("/api/v1/users/{}/password", fixture.operator_id),
        json!({"currentPassword":"not-current","newPassword":random_secret()}),
        StatusCode::BAD_REQUEST,
    )
    .await;
    assert_eq!(
        wrong_current["error"]["fieldErrors"]["currentPassword"],
        "That is not the current password."
    );
    let short_new = assert_status(
        &test_app,
        Some(&fixture.operator_token),
        "POST",
        &format!("/api/v1/users/{}/password", fixture.operator_id),
        json!({"currentPassword":fixture.operator_password,"newPassword":"short"}),
        StatusCode::BAD_REQUEST,
    )
    .await;
    assert_eq!(
        short_new["error"]["fieldErrors"]["newPassword"],
        "Use at least 8 characters."
    );

    let new_password = random_secret();
    assert_status(
        &test_app,
        Some(&fixture.operator_token),
        "POST",
        &format!("/api/v1/users/{}/password", fixture.operator_id),
        json!({"currentPassword":fixture.operator_password,"newPassword":new_password}),
        StatusCode::NO_CONTENT,
    )
    .await;
    assert_eq!(
        count(
            pool,
            "SELECT count(*) FROM auth_session WHERE user_id = $1 AND revoked_at IS NULL",
            fixture.operator_id
        )
        .await,
        0
    );
    let new_hash = stored_hash(pool, fixture.operator_id).await;
    assert!(security::verify_password(&new_password, &new_hash));
    assert!(!security::verify_password(
        &fixture.operator_password,
        &new_hash
    ));
    let lock_state: (i32, Option<chrono::DateTime<chrono::Utc>>) =
        db::query_as("SELECT failed_attempts, locked_until FROM app_user WHERE id = $1")
            .bind(fixture.operator_id)
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(lock_state, (0, None));
    assert_eq!(
        audit_count(pool, fixture.operator_id, "password-changed").await,
        1
    );
    let password_audit: (Option<String>, Option<String>, String, i64) = db::query_as(
        "SELECT before_json::text, after_json::text, diff_json::text, actor_id FROM audit_log
         WHERE entity = 'app_user' AND entity_id = $1::text AND action = 'password-changed'",
    )
    .bind(fixture.operator_id)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(password_audit.0, None);
    assert_eq!(password_audit.1, None);
    assert_eq!(password_audit.2, "{}");
    assert_eq!(password_audit.3, fixture.operator_id);
    assert_status(
        &test_app,
        Some(&fixture.operator_token),
        "GET",
        &format!("/api/v1/users/{}/sessions", fixture.operator_id),
        Value::Null,
        StatusCode::UNAUTHORIZED,
    )
    .await;
    assert_status(
        &test_app,
        Some(&extra_operator_token),
        "GET",
        &format!("/api/v1/users/{}/sessions", fixture.operator_id),
        Value::Null,
        StatusCode::UNAUTHORIZED,
    )
    .await;

    // With writes disabled the two write routes are absent, while account reads
    // remain mounted. Handlers themselves contain no visibility decision.
    let read_only = app(pool.clone(), database_url, false);
    for (method, path, body, expected) in [
        (
            "POST",
            "/api/v1/users".to_string(),
            json!({}),
            StatusCode::METHOD_NOT_ALLOWED,
        ),
        (
            "POST",
            format!("/api/v1/users/{}/password", fixture.operator_id),
            json!({}),
            StatusCode::NOT_FOUND,
        ),
        (
            "PATCH",
            format!("/api/v1/users/{}", fixture.operator_id),
            json!({}),
            StatusCode::METHOD_NOT_ALLOWED,
        ),
    ] {
        let (status, _, _) =
            send(&read_only, Some(&fixture.other_token), method, &path, body).await;
        assert_eq!(status, expected, "{method} {path}");
    }
    assert_status(
        &read_only,
        Some(&fixture.other_token),
        "GET",
        "/api/v1/users",
        Value::Null,
        StatusCode::OK,
    )
    .await;
    Ok(())
}

async fn send_with_key(
    app: &Router,
    token: Option<&str>,
    method: &str,
    path: &str,
    body: Value,
    key: &str,
) -> (StatusCode, Value, bool) {
    let mut request = HttpRequest::builder()
        .method(method)
        .uri(path)
        .header("content-type", "application/json")
        .header("idempotency-key", key);
    if let Some(token) = token {
        request = request.header("authorization", format!("Bearer {token}"));
    }
    let response = app
        .clone()
        .oneshot(request.body(Body::from(body.to_string())).expect("request"))
        .await
        .expect("response");
    let status = response.status();
    let replay = response
        .headers()
        .get("idempotent-replay")
        .is_some_and(|value| value == "true");
    let value: Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 1024 * 1024).await.unwrap())
            .expect("JSON response");
    (status, value, replay)
}
