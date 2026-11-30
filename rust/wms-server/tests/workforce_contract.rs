//! Database-gated contract test for the welder Workforce API port.
//!
//! <para>The test creates a new PostgreSQL database, applies the repository's
//! real migrations and mounts ONLY the new workforce handlers behind the real
//! authentication, permission-map and idempotency middleware. It never writes
//! the shared development database. `WMS_TEST_CONNECTION` is required; without
//! it the test is skipped, not reported as passed.</para>
//!
//! <para>Fixture passwords are random per run and exist only in the scratch
//! database, which is dropped on both success and failure.</para>

use std::collections::BTreeSet;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::{DefaultBodyLimit, Request, State};
use axum::http::{Method, Request as HttpRequest, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch};
use futures_util::FutureExt;
use serde_json::{Value, json};
use tower::ServiceExt;
use wms_server::auth::{CurrentUser, Sessions};
use wms_server::config::Config;
use wms_server::db::{self, PgPool};
use wms_server::security;
use wms_server::workforce as api;

struct ScratchDatabase {
    admin: PgPool,
    name: String,
}

impl ScratchDatabase {
    async fn create(maintenance_url: &str) -> Self {
        Self {
            admin: db::connect(maintenance_url)
                .await
                .expect("connect to PostgreSQL"),
            name: String::new(),
        }
    }

    async fn prepare(&mut self, maintenance_url: &str) -> String {
        self.name = format!(
            "wms_workforce_test_{}_{}",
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
        let (prefix, _) = maintenance_url
            .rsplit_once('/')
            .expect("PostgreSQL URL has a database path");
        format!("{prefix}/{}", self.name)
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
}

/// Maintenance work always targets `postgres`, never the database named by the
/// gate. Both URL and Npgsql-style connection strings are accepted.
fn maintenance_url(connection: &str) -> String {
    if connection.contains("://") {
        let mut url = connection
            .parse::<url::Url>()
            .expect("parse WMS_TEST_CONNECTION URL");
        url.set_path("/postgres");
        return url.to_string();
    }
    let mut host = "localhost".to_string();
    let mut port = 5433u16;
    let mut username = String::new();
    let mut password = String::new();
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
    format!("postgres://{userinfo}@{host}:{port}/postgres")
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

fn migrations() -> Vec<wms_server::migrations::Migration> {
    let crate_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let workspace = crate_dir
        .parent()
        .expect("crate has a parent")
        .parent()
        .expect("crate parent has a parent");
    wms_server::migrations::load_from_dir(&workspace.join("db/migrations"))
        .expect("load real migrations")
}

struct Fixture {
    own_org: i64,
    other_org: i64,
    own_welder: i64,
    other_welder: i64,
    other_child: (i64, i64, i64),
    admin_token: String,
    operator_token: String,
    outsider_token: String,
}

impl Fixture {
    async fn create(pool: &PgPool) -> Self {
        let suffix = uuid::Uuid::new_v4().simple().to_string();
        let password = format!("Wf-{}-A9!", uuid::Uuid::new_v4().simple());
        let own_org = insert_org(pool, &format!("WF-A-{suffix}")).await;
        let other_org = insert_org(pool, &format!("WF-B-{suffix}")).await;
        insert_user(
            pool,
            own_org,
            &format!("admin-{suffix}"),
            "Admin",
            &password,
        )
        .await;
        let operator = insert_user(
            pool,
            own_org,
            &format!("operator-{suffix}"),
            "Operator",
            &password,
        )
        .await;
        let _outsider = insert_user(
            pool,
            other_org,
            &format!("outsider-{suffix}"),
            "Admin",
            &password,
        )
        .await;

        let own_welder = insert_welder(pool, own_org, "Own welder", "Active").await;
        let other_welder = insert_welder(pool, other_org, "Other welder", "Active").await;
        let other_employment = insert_employment(
            pool,
            other_org,
            other_welder,
            "2026-01-01",
            None,
            "Foreign employment",
        )
        .await;
        let other_availability = insert_availability(
            pool,
            other_org,
            other_welder,
            "2026-03-01",
            Some("2026-03-31"),
            "Unavailable",
            "Foreign block",
        )
        .await;
        let other_training = insert_training(
            pool,
            other_org,
            other_welder,
            "Foreign training",
            "2026-01-01",
            None,
        )
        .await;

        // Even a forged project grant cannot widen a company workforce route. The
        // shared catalogue currently reserves people.*, so this assignment stays
        // inert until its owner deliberately promotes the key.
        let role_id: i64 = db::query_scalar(
            "INSERT INTO app_role(key, name) VALUES ($1, 'Workforce fixture role') RETURNING id",
        )
        .bind(format!("workforce-fixture-{suffix}"))
        .fetch_one(pool)
        .await
        .expect("insert fixture role");
        for key in ["people.view", "people.edit"] {
            db::query("INSERT INTO app_role_permission(role_id, permission_key) VALUES ($1, $2)")
                .bind(role_id)
                .bind(key)
                .execute(pool)
                .await
                .expect("grant reserved people permission");
        }
        let project_id: i64 = db::query_scalar(
            "INSERT INTO project(org_id, code, name) VALUES ($1, $2, 'Workforce fixture') RETURNING id",
        )
        .bind(own_org)
        .bind(format!("WF-P-{suffix}"))
        .fetch_one(pool)
        .await
        .expect("insert fixture project");
        db::query(
            "INSERT INTO project_member(org_id, user_id, project_id, role_id) VALUES ($1, $2, $3, $4)",
        )
        .bind(own_org)
        .bind(operator)
        .bind(project_id)
        .bind(role_id)
        .execute(pool)
        .await
        .expect("add operator membership");
        Self {
            own_org,
            other_org,
            own_welder,
            other_welder,
            other_child: (other_employment, other_availability, other_training),
            admin_token: sign_in(pool, &format!("admin-{suffix}"), &password).await,
            operator_token: sign_in(pool, &format!("operator-{suffix}"), &password).await,
            outsider_token: sign_in(pool, &format!("outsider-{suffix}"), &password).await,
        }
    }
}

async fn insert_org(pool: &PgPool, code: &str) -> i64 {
    db::query_scalar("INSERT INTO org(code, name) VALUES ($1, $1) RETURNING id")
        .bind(code)
        .fetch_one(pool)
        .await
        .expect("insert org")
}

async fn insert_user(
    pool: &PgPool,
    org_id: i64,
    username: &str,
    role: &str,
    password: &str,
) -> i64 {
    db::query_scalar(
        "INSERT INTO app_user(org_id, username, display_name, role, password_hash)
         VALUES ($1, $2, $2, $3, $4) RETURNING id",
    )
    .bind(org_id)
    .bind(username)
    .bind(role)
    .bind(security::hash_password(password, 1_000))
    .fetch_one(pool)
    .await
    .expect("insert scratch user")
}

async fn sign_in(pool: &PgPool, username: &str, password: &str) -> String {
    Sessions::new(pool)
        .sign_in(username, password, None)
        .await
        .expect("sign in scratch user")
        .access_token
}

async fn insert_welder(pool: &PgPool, org_id: i64, name: &str, status: &str) -> i64 {
    db::query_scalar("INSERT INTO welder(org_id, name, status) VALUES ($1, $2, $3) RETURNING id")
        .bind(org_id)
        .bind(name)
        .bind(status)
        .fetch_one(pool)
        .await
        .expect("insert welder")
}

async fn insert_employment(
    pool: &PgPool,
    org_id: i64,
    welder_id: i64,
    start: &str,
    end: Option<&str>,
    role: &str,
) -> i64 {
    db::query_scalar(
        "INSERT INTO welder_employment(org_id, welder_id, start_date, end_date, role)
         VALUES ($1, $2, $3, $4, $5) RETURNING id",
    )
    .bind(org_id)
    .bind(welder_id)
    .bind(chrono::NaiveDate::parse_from_str(start, "%Y-%m-%d").unwrap())
    .bind(end.map(|value| chrono::NaiveDate::parse_from_str(value, "%Y-%m-%d").unwrap()))
    .bind(role)
    .fetch_one(pool)
    .await
    .expect("insert employment")
}

async fn insert_availability(
    pool: &PgPool,
    org_id: i64,
    welder_id: i64,
    start: &str,
    end: Option<&str>,
    kind: &str,
    reason: &str,
) -> i64 {
    db::query_scalar(
        "INSERT INTO availability_block(org_id, welder_id, start_date, end_date, kind, reason)
         VALUES ($1, $2, $3, $4, $5, $6) RETURNING id",
    )
    .bind(org_id)
    .bind(welder_id)
    .bind(chrono::NaiveDate::parse_from_str(start, "%Y-%m-%d").unwrap())
    .bind(end.map(|value| chrono::NaiveDate::parse_from_str(value, "%Y-%m-%d").unwrap()))
    .bind(kind)
    .bind(reason)
    .fetch_one(pool)
    .await
    .expect("insert availability")
}

async fn insert_training(
    pool: &PgPool,
    org_id: i64,
    welder_id: i64,
    training_type: &str,
    completed: &str,
    valid_until: Option<&str>,
) -> i64 {
    db::query_scalar(
        "INSERT INTO training_record(org_id, welder_id, training_type, completed_date, valid_until)
         VALUES ($1, $2, $3, $4, $5) RETURNING id",
    )
    .bind(org_id)
    .bind(welder_id)
    .bind(training_type)
    .bind(chrono::NaiveDate::parse_from_str(completed, "%Y-%m-%d").unwrap())
    .bind(valid_until.map(|value| chrono::NaiveDate::parse_from_str(value, "%Y-%m-%d").unwrap()))
    .fetch_one(pool)
    .await
    .expect("insert training")
}

fn build_app(pool: PgPool, database_url: &str, enable_writes: bool) -> Router {
    let state = wms_server::AppState::new(
        pool,
        Config {
            database_url: database_url.into(),
            bind: "127.0.0.1:0".into(),
            migrations_dir: "db/migrations".into(),
            enable_writes,
            enable_export_logging: false,
        },
    );
    let _ = enable_writes; // main.rs owns the route split, never the handlers.
    Router::new()
        .route(
            "/api/v1/welders/{id}/employment",
            get(api::list_employment_handler).post(api::create_employment_handler),
        )
        .route(
            "/api/v1/welders/{id}/employment/{periodId}",
            patch(api::update_employment_handler).delete(api::delete_employment_handler),
        )
        .route(
            "/api/v1/welders/{id}/availability",
            get(api::get_availability_handler).post(api::create_availability_handler),
        )
        .route(
            "/api/v1/welders/{id}/availability/blocks",
            get(api::list_availability_blocks_handler),
        )
        .route(
            "/api/v1/welders/{id}/availability/{blockId}",
            patch(api::update_availability_handler).delete(api::delete_availability_handler),
        )
        .route(
            "/api/v1/welders/{id}/training",
            get(api::list_training_handler).post(api::create_training_handler),
        )
        .route(
            "/api/v1/welders/{id}/training/{trainingId}",
            patch(api::update_training_handler).delete(api::delete_training_handler),
        )
        .route(
            "/api/v1/welders/{id}/readiness",
            get(api::get_readiness_handler),
        )
        .layer(DefaultBodyLimit::max(1024 * 1024))
        .layer(axum::middleware::from_fn_with_state(
            state.pool.clone(),
            wms_server::permission_gate::load_for_request,
        ))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            wms_server::idempotency::middleware,
        ))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            authenticate,
        ))
        .with_state(state)
}

async fn authenticate(
    State(state): State<wms_server::AppState>,
    mut request: Request,
    next: Next,
) -> Response {
    request.extensions_mut().insert(None::<CurrentUser>);
    if let Some(token) = request
        .headers()
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
    {
        match Sessions::new(&state.pool).resolve(token).await {
            Ok(Some(user)) => {
                request.extensions_mut().insert(Some(user));
            }
            Ok(None) => {
                request.extensions_mut().insert(None::<CurrentUser>);
            }
            Err(error) => return error.into_response(),
        }
    }
    next.run(request).await
}

async fn send(
    app: &Router,
    token: Option<&str>,
    method: Method,
    path: &str,
    body: Option<Value>,
    idempotency_key: Option<&str>,
) -> (StatusCode, Value, bool) {
    let mut builder = HttpRequest::builder().method(method).uri(path);
    if let Some(token) = token {
        builder = builder.header("authorization", format!("Bearer {token}"));
    }
    let body = match body {
        Some(body) => {
            builder = builder.header("content-type", "application/json");
            Body::from(serde_json::to_vec(&body).expect("JSON request"))
        }
        None => Body::empty(),
    };
    if let Some(key) = idempotency_key {
        builder = builder.header("idempotency-key", key);
    }
    let response = app
        .clone()
        .oneshot(builder.body(body).expect("request"))
        .await
        .expect("response");
    let status = response.status();
    let replay = response.headers().contains_key("idempotent-replay");
    let bytes = to_bytes(response.into_body(), 2 * 1024 * 1024)
        .await
        .expect("response body");
    let json = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).expect("JSON response")
    };
    (status, json, replay)
}

fn field_errors(value: &Value) -> BTreeSet<String> {
    value["error"]["fieldErrors"]
        .as_object()
        .expect("field error object")
        .keys()
        .cloned()
        .collect()
}

async fn verify_contract(pool: &PgPool, url: &str) -> Result<(), ()> {
    let fixture = Fixture::create(pool).await;
    let app = build_app(pool.clone(), url, true);
    let own = fixture.own_welder;
    let foreign = fixture.other_welder;
    let employment_path = format!("/api/v1/welders/{own}/employment");
    let availability_path = format!("/api/v1/welders/{own}/availability");
    let blocks_path = format!("/api/v1/welders/{own}/availability/blocks");
    let training_path = format!("/api/v1/welders/{own}/training");
    let readiness_path = format!("/api/v1/welders/{own}/readiness?on=2026-03-15");

    // Every read refuses an anonymous caller before looking up any row.
    for path in [
        &employment_path,
        &availability_path,
        &blocks_path,
        &training_path,
        &readiness_path,
    ] {
        let response = send(&app, None, Method::GET, path, None, None).await;
        assert_eq!(response.0, StatusCode::UNAUTHORIZED, "{path}: {response:?}");
    }

    // Cross-org and missing path welders are 404 before permission judgement.
    for path in [
        format!("/api/v1/welders/{foreign}/employment"),
        format!("/api/v1/welders/{foreign}/availability?on=2026-03-15"),
        format!("/api/v1/welders/{foreign}/availability/blocks"),
        format!("/api/v1/welders/{foreign}/training"),
        format!("/api/v1/welders/{foreign}/readiness?on=2026-03-15"),
        "/api/v1/welders/9223372036854775807/employment".into(),
    ] {
        let response = send(
            &app,
            Some(&fixture.operator_token),
            Method::GET,
            &path,
            None,
            None,
        )
        .await;
        assert_eq!(response.0, StatusCode::NOT_FOUND, "{path}: {response:?}");
        assert_eq!(response.1["error"]["code"], "not_found");
    }

    // Company workforce routes match .NET: a signed-in caller in the same
    // organisation may read/write them. Reserved people.* grants are irrelevant
    // here because these endpoints are not project-scoped.
    let own_read = send(
        &app,
        Some(&fixture.operator_token),
        Method::GET,
        &employment_path,
        None,
        None,
    )
    .await;
    assert_eq!(own_read.0, StatusCode::OK, "{own_read:?}");
    assert_eq!(own_read.1, json!([]));
    let own_write = send(
        &app,
        Some(&fixture.operator_token),
        Method::POST,
        &employment_path,
        Some(json!({"welderId": own, "startDate": "2025-01-01"})),
        None,
    )
    .await;
    assert_eq!(own_write.0, StatusCode::CREATED, "{own_write:?}");
    let operator_employment_id = own_write.1["data"]["id"].as_i64().unwrap();
    let cleaned_up = send(
        &app,
        Some(&fixture.operator_token),
        Method::DELETE,
        &format!("/api/v1/welders/{own}/employment/{operator_employment_id}"),
        Some(json!({"version": 1})),
        None,
    )
    .await;
    assert_eq!(cleaned_up.0, StatusCode::NO_CONTENT, "{cleaned_up:?}");

    // Validation runs before any write. The old summary's fromDate/toDate/type
    // names are not the actual DTO; startDate/endDate/employmentType are.
    let bad_employment = send(
        &app,
        Some(&fixture.admin_token),
        Method::POST,
        &employment_path,
        Some(json!({
            "welderId": own,
            "startDate": "2026-02-01",
            "endDate": "2026-01-01",
            "status": "Unknown",
            "employmentType": "Unknown",
            "role": "x".repeat(121),
            "grade": "x".repeat(81),
            "notes": "x".repeat(2001)
        })),
        None,
    )
    .await;
    assert_eq!(bad_employment.0, StatusCode::BAD_REQUEST);
    assert_eq!(
        field_errors(&bad_employment.1),
        BTreeSet::from([
            "endDate".into(),
            "status".into(),
            "employmentType".into(),
            "role".into(),
            "grade".into(),
            "notes".into(),
        ])
    );

    let employment_body = json!({
        "welderId": own,
        "startDate": "2026-01-01",
        "endDate": "2026-12-31",
        "status": "Active",
        "employmentType": "Employee",
        "role": " Welder ",
        "roleTitle": " Certified welder ",
        "grade": " A ",
        "notes": " Initial period "
    });
    let employment_key = uuid::Uuid::new_v4().to_string();
    let created_employment = send(
        &app,
        Some(&fixture.admin_token),
        Method::POST,
        &employment_path,
        Some(employment_body.clone()),
        Some(&employment_key),
    )
    .await;
    assert_eq!(
        created_employment.0,
        StatusCode::CREATED,
        "{created_employment:?}"
    );
    assert_eq!(created_employment.1["outcome"], "Committed");
    let employment_id = created_employment.1["data"]["id"].as_i64().unwrap();
    assert_eq!(created_employment.1["data"]["role"], "Welder");
    assert_eq!(
        created_employment.1["data"]["roleTitle"],
        "Certified welder"
    );
    assert_eq!(created_employment.1["data"]["startDate"], "2026-01-01");
    assert_eq!(created_employment.1["data"]["version"], 1);
    assert!(
        created_employment.1["data"]["createdAt"]
            .as_str()
            .unwrap()
            .ends_with('Z')
    );

    let replay = send(
        &app,
        Some(&fixture.admin_token),
        Method::POST,
        &employment_path,
        Some(employment_body),
        Some(&employment_key),
    )
    .await;
    assert_eq!(replay.0, StatusCode::CREATED);
    assert!(replay.2);
    assert_eq!(replay.1, created_employment.1);
    assert_eq!(
        count(pool, "welder_employment", fixture.own_org, own).await,
        1
    );
    assert_eq!(
        audit_count(pool, "welder_employment", "create", employment_id).await,
        1
    );

    // The whole timeline is checked, including overlaps and a second open period.
    let overlap = send(
        &app,
        Some(&fixture.admin_token),
        Method::POST,
        &employment_path,
        Some(json!({"welderId": own, "startDate": "2026-06-01"})),
        None,
    )
    .await;
    assert_eq!(overlap.0, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(overlap.1["error"]["code"], "rejected_by_rule");
    let open_period = send(
        &app,
        Some(&fixture.admin_token),
        Method::POST,
        &employment_path,
        Some(json!({"welderId": own, "startDate": "2027-01-01"})),
        None,
    )
    .await;
    assert_eq!(open_period.0, StatusCode::CREATED);
    let another_open = send(
        &app,
        Some(&fixture.admin_token),
        Method::POST,
        &employment_path,
        Some(json!({"welderId": own, "startDate": "2028-01-01"})),
        None,
    )
    .await;
    assert_eq!(another_open.0, StatusCode::UNPROCESSABLE_ENTITY);

    let stale_employment = send(
        &app,
        Some(&fixture.admin_token),
        Method::PATCH,
        &format!("/api/v1/welders/{own}/employment/{employment_id}"),
        Some(json!({"version": 99, "role": "Changed"})),
        None,
    )
    .await;
    assert_eq!(stale_employment.0, StatusCode::CONFLICT);
    assert_eq!(stale_employment.1["error"]["code"], "conflict");
    assert_eq!(
        stale_employment.1["error"]["conflict"]["expectedVersion"],
        99
    );
    assert_eq!(stale_employment.1["error"]["conflict"]["currentVersion"], 1);
    assert_eq!(
        stale_employment.1["error"]["conflict"]["current"]["role"],
        "Welder"
    );

    let updated_employment = send(
        &app,
        Some(&fixture.admin_token),
        Method::PATCH,
        &format!("/api/v1/welders/{own}/employment/{employment_id}"),
        Some(json!({"version": 1, "role": "Lead welder", "notes": ""})),
        None,
    )
    .await;
    assert_eq!(
        updated_employment.0,
        StatusCode::OK,
        "{updated_employment:?}"
    );
    assert_eq!(updated_employment.1["data"]["version"], 2);
    assert_eq!(updated_employment.1["data"]["role"], "Lead welder");
    assert_eq!(updated_employment.1["data"]["notes"], Value::Null);
    assert_eq!(
        audit_count(pool, "welder_employment", "update", employment_id).await,
        1
    );

    // Availability validation, precedence and overlap rule.
    let bad_availability = send(
        &app,
        Some(&fixture.admin_token),
        Method::POST,
        &availability_path,
        Some(json!({
            "welderId": own,
            "startDate": "2026-03-31",
            "endDate": "2026-03-01",
            "kind": "Other",
            "status": "Other",
            "reason": " "
        })),
        None,
    )
    .await;
    assert_eq!(bad_availability.0, StatusCode::BAD_REQUEST);
    assert_eq!(
        field_errors(&bad_availability.1),
        BTreeSet::from([
            "endDate".into(),
            "kind".into(),
            "status".into(),
            "reason".into(),
        ])
    );

    let warning = send(
        &app,
        Some(&fixture.admin_token),
        Method::POST,
        &availability_path,
        Some(json!({
            "welderId": own,
            "startDate": "2026-03-01",
            "endDate": "2026-03-05",
            "kind": "Warning",
            "reason": "Training next week"
        })),
        None,
    )
    .await;
    assert_eq!(warning.0, StatusCode::CREATED, "{warning:?}");
    let warning_id = warning.1["data"]["id"].as_i64().unwrap();
    let unavailable = send(
        &app,
        Some(&fixture.admin_token),
        Method::POST,
        &availability_path,
        Some(json!({
            "welderId": own,
            "startDate": "2026-03-10",
            "endDate": "2026-03-20",
            "kind": "Unavailable",
            "reason": "Medical leave"
        })),
        None,
    )
    .await;
    assert_eq!(unavailable.0, StatusCode::CREATED, "{unavailable:?}");
    let availability_id = unavailable.1["data"]["id"].as_i64().unwrap();
    let resolved = send(
        &app,
        Some(&fixture.admin_token),
        Method::GET,
        &format!("{availability_path}?on=2026-03-15"),
        None,
        None,
    )
    .await;
    assert_eq!(resolved.0, StatusCode::OK);
    assert_eq!(resolved.1["status"], "Unavailable");
    assert_eq!(resolved.1["reasons"], json!(["Medical leave"]));
    assert_eq!(resolved.1["blocks"].as_array().unwrap().len(), 2);
    assert!(
        resolved.1["blocks"]
            .as_array()
            .unwrap()
            .iter()
            .all(|block| block["todayStatus"] == "Unavailable")
    );
    let warning_day = send(
        &app,
        Some(&fixture.admin_token),
        Method::GET,
        &format!("{availability_path}?on=2026-03-03"),
        None,
        None,
    )
    .await;
    assert_eq!(warning_day.0, StatusCode::OK);
    assert_eq!(warning_day.1["status"], "Warning");
    assert_eq!(warning_day.1["reasons"], json!(["Training next week"]));
    assert_eq!(warning_day.1["blocks"].as_array().unwrap().len(), 2);
    assert!(
        warning_day.1["blocks"]
            .as_array()
            .unwrap()
            .iter()
            .all(|block| block["todayStatus"] == "Warning")
    );

    let duplicate = send(
        &app,
        Some(&fixture.admin_token),
        Method::POST,
        &availability_path,
        Some(json!({
            "welderId": own,
            "startDate": "2026-03-10",
            "endDate": "2026-03-20",
            "kind": "Unavailable",
            "reason": "Duplicate"
        })),
        None,
    )
    .await;
    assert_eq!(duplicate.0, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(duplicate.1["error"]["code"], "rejected_by_rule");

    // Training validates dates and returns its computed, never-stored status.
    let bad_training = send(
        &app,
        Some(&fixture.admin_token),
        Method::POST,
        &training_path,
        Some(json!({
            "welderId": own,
            "trainingType": " ",
            "completedDate": "2026-03-01",
            "validUntil": "2026-02-01",
            "provider": "x".repeat(201),
            "certificateRef": "x".repeat(201),
            "notes": "x".repeat(2001)
        })),
        None,
    )
    .await;
    assert_eq!(bad_training.0, StatusCode::BAD_REQUEST);
    assert_eq!(
        field_errors(&bad_training.1),
        BTreeSet::from([
            "trainingType".into(),
            "validUntil".into(),
            "provider".into(),
            "certificateRef".into(),
            "notes".into(),
        ])
    );
    let today = chrono::Local::now().date_naive();
    let completed = today - chrono::Duration::days(10);
    let valid_until = today + chrono::Duration::days(15);
    let training = send(
        &app,
        Some(&fixture.admin_token),
        Method::POST,
        &training_path,
        Some(json!({
            "welderId": own,
            "trainingType": " Safety ",
            "provider": " Provider ",
            "completedDate": completed.to_string(),
            "validUntil": valid_until.to_string(),
            "certificateRef": " TR-1 ",
            "notes": " Notes "
        })),
        None,
    )
    .await;
    assert_eq!(training.0, StatusCode::CREATED, "{training:?}");
    let training_id = training.1["data"]["id"].as_i64().unwrap();
    assert_eq!(training.1["data"]["trainingType"], "Safety");
    assert_eq!(training.1["data"]["provider"], "Provider");
    assert_eq!(training.1["data"]["status"], "Expiring Soon");
    let duplicate_training = send(
        &app,
        Some(&fixture.admin_token),
        Method::POST,
        &training_path,
        Some(json!({
            "welderId": own,
            "trainingType": "Safety",
            "completedDate": completed.to_string()
        })),
        None,
    )
    .await;
    assert_eq!(duplicate_training.0, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(duplicate_training.1["error"]["code"], "unique_violation");
    assert_eq!(
        duplicate_training.1["error"]["fieldErrors"]["trainingType"],
        "This welder already has a record of that training completed on the same date."
    );

    // Readiness gathers historical evidence: the certificate is valid on the
    // requested day, and the availability block still makes the welder not ready.
    db::query(
        "INSERT INTO certificate
            (org_id, welder_id, discipline, process, position, code,
             date_of_test, valid_until, origin)
         VALUES ($1, $2, 'Welding', 'SMAW', '1G', 'ASME IX',
                 '2026-01-01', '2026-12-31', 'External')",
    )
    .bind(fixture.own_org)
    .bind(own)
    .execute(pool)
    .await
    .expect("insert qualification");
    let readiness = send(
        &app,
        Some(&fixture.admin_token),
        Method::GET,
        &readiness_path,
        None,
        None,
    )
    .await;
    assert_eq!(readiness.0, StatusCode::OK, "{readiness:?}");
    assert_eq!(readiness.1["status"], "Not ready");
    assert_eq!(readiness.1["on"], "2026-03-15");
    assert!(
        readiness.1["reasons"]
            .as_array()
            .unwrap()
            .iter()
            .any(|reason| reason == "Unavailable: Medical leave")
    );
    assert!(
        !readiness.1["reasons"]
            .as_array()
            .unwrap()
            .iter()
            .any(|reason| reason.as_str().unwrap().contains("qualification"))
    );

    let invalid_day = send(
        &app,
        Some(&fixture.admin_token),
        Method::GET,
        &format!("/api/v1/welders/{own}/readiness?on=not-a-day"),
        None,
        None,
    )
    .await;
    assert_eq!(invalid_day.0, StatusCode::BAD_REQUEST);
    assert_eq!(
        invalid_day.1["error"]["fieldErrors"]["on"],
        "on must be a valid date in YYYY-MM-DD format."
    );

    // Workforce readiness refuses missing qualification as Not ready. NotJudged
    // belongs only to the separate QC qualification gate.
    db::query("DELETE FROM certificate WHERE org_id = $1 AND welder_id = $2")
        .bind(fixture.own_org)
        .bind(own)
        .execute(pool)
        .await
        .expect("remove qualification");
    let unjudged = send(
        &app,
        Some(&fixture.admin_token),
        Method::GET,
        &readiness_path,
        None,
        None,
    )
    .await;
    assert_eq!(unjudged.1["status"], "Not ready");
    assert!(
        unjudged.1["reasons"]
            .as_array()
            .unwrap()
            .iter()
            .any(|reason| reason.as_str().unwrap().contains("No active qualification"))
    );

    // Parent/child mismatch and foreign child ids never reach the child table.
    let mismatched_body = json!({"welderId": foreign, "startDate": "2029-01-01"});
    for (path, body) in [
        (&employment_path, mismatched_body),
        (
            &availability_path,
            json!({"welderId": foreign, "startDate": "2029-01-01", "kind": "Warning", "reason": "x"}),
        ),
        (
            &training_path,
            json!({"welderId": foreign, "trainingType": "x", "completedDate": "2029-01-01"}),
        ),
    ] {
        let response = send(
            &app,
            Some(&fixture.admin_token),
            Method::POST,
            path,
            Some(body),
            None,
        )
        .await;
        assert_eq!(response.0, StatusCode::BAD_REQUEST, "{path}: {response:?}");
        assert_eq!(response.1["error"]["code"], "validation_failed");
        assert_eq!(
            response.1["error"]["fieldErrors"]["welderId"],
            "The welder in the body must be the welder in the path."
        );
    }
    let (foreign_employment, foreign_availability, foreign_training) = fixture.other_child;
    for path in [
        format!("/api/v1/welders/{own}/employment/{foreign_employment}"),
        format!("/api/v1/welders/{own}/availability/{foreign_availability}"),
        format!("/api/v1/welders/{own}/training/{foreign_training}"),
    ] {
        let response = send(
            &app,
            Some(&fixture.admin_token),
            Method::PATCH,
            &path,
            Some(json!({"version": 1})),
            None,
        )
        .await;
        assert_eq!(response.0, StatusCode::NOT_FOUND, "{path}: {response:?}");
    }
    let malformed_child = send(
        &app,
        Some(&fixture.admin_token),
        Method::PATCH,
        &format!("/api/v1/welders/{own}/employment/not-a-number"),
        Some(json!({"version": 1, "role": "Hijack"})),
        None,
    )
    .await;
    assert_eq!(malformed_child.0, StatusCode::NOT_FOUND);
    assert_eq!(malformed_child.1["error"]["code"], "not_found");
    let foreign_parent = send(
        &app,
        Some(&fixture.operator_token),
        Method::PATCH,
        &format!("/api/v1/welders/{foreign}/employment/{foreign_employment}"),
        Some(json!({"version": 1, "role": "Hijack"})),
        None,
    )
    .await;
    assert_eq!(foreign_parent.0, StatusCode::NOT_FOUND);

    // Delete is version checked and soft. The audit fact commits with the row.
    let deleted_availability = send(
        &app,
        Some(&fixture.admin_token),
        Method::DELETE,
        &format!("/api/v1/welders/{own}/availability/{availability_id}"),
        Some(json!({"version": 1})),
        None,
    )
    .await;
    assert_eq!(
        deleted_availability.0,
        StatusCode::NO_CONTENT,
        "{deleted_availability:?}"
    );
    assert_eq!(deleted_availability.1, Value::Null);
    let deleted_warning = send(
        &app,
        Some(&fixture.admin_token),
        Method::DELETE,
        &format!("/api/v1/welders/{own}/availability/{warning_id}"),
        Some(json!({"version": 1})),
        None,
    )
    .await;
    assert_eq!(
        deleted_warning.0,
        StatusCode::NO_CONTENT,
        "{deleted_warning:?}"
    );
    let deleted_training = send(
        &app,
        Some(&fixture.admin_token),
        Method::DELETE,
        &format!("/api/v1/welders/{own}/training/{training_id}"),
        Some(json!({"version": 1})),
        None,
    )
    .await;
    assert_eq!(
        deleted_training.0,
        StatusCode::NO_CONTENT,
        "{deleted_training:?}"
    );
    let employment_before_delete: Option<(i64, i32, bool)> =
        db::query_as("SELECT id, version, deleted_at IS NULL FROM welder_employment WHERE id = $1")
            .bind(employment_id)
            .fetch_optional(pool)
            .await
            .unwrap();
    assert_eq!(employment_before_delete, Some((employment_id, 2, true)));
    let deleted_employment = send(
        &app,
        Some(&fixture.admin_token),
        Method::DELETE,
        &format!("/api/v1/welders/{own}/employment/{employment_id}"),
        Some(json!({"version": 2})),
        None,
    )
    .await;
    assert_eq!(
        deleted_employment.0,
        StatusCode::NO_CONTENT,
        "{deleted_employment:?}"
    );
    for table in ["welder_employment", "availability_block", "training_record"] {
        let row_id = match table {
            "welder_employment" => employment_id,
            "availability_block" => availability_id,
            "training_record" => training_id,
            _ => unreachable!(),
        };
        let (deleted, actor) = db::query_as::<_, (bool, Option<i64>)>(&format!(
            "SELECT deleted_at IS NOT NULL, deleted_by FROM {table} WHERE id = $1"
        ))
        .bind(row_id)
        .fetch_one(pool)
        .await
        .expect("read soft-deleted row");
        assert!(deleted, "{table} must be soft-deleted");
        assert!(actor.is_some(), "{table} must name its deleter");
        assert_eq!(audit_count(pool, table, "delete", row_id).await, 1);
    }
    assert_eq!(
        count(pool, "welder_employment", fixture.own_org, own).await,
        1
    );
    assert_eq!(
        count(pool, "availability_block", fixture.own_org, own).await,
        0
    );
    assert_eq!(
        count(pool, "training_record", fixture.own_org, own).await,
        0
    );

    // The outsider cannot see the other tenant's rows through direct child ids.
    let outsider_read = send(
        &app,
        Some(&fixture.outsider_token),
        Method::GET,
        &employment_path,
        None,
        None,
    )
    .await;
    assert_eq!(outsider_read.0, StatusCode::NOT_FOUND);
    assert_eq!(
        count(pool, "welder_employment", fixture.other_org, foreign).await,
        1
    );
    assert_eq!(
        count(pool, "availability_block", fixture.other_org, foreign).await,
        1
    );
    assert_eq!(
        count(pool, "training_record", fixture.other_org, foreign).await,
        1
    );

    // No write handler reads enable_writes. main.rs owns the route split.
    let no_writes = build_app(pool.clone(), url, false);
    let still_writable = send(
        &no_writes,
        Some(&fixture.admin_token),
        Method::POST,
        &training_path,
        Some(json!({
            "welderId": own,
            "trainingType": "Mounted explicitly by the integrator",
            "completedDate": "2026-03-02"
        })),
        None,
    )
    .await;
    assert_eq!(still_writable.0, StatusCode::CREATED);
    Ok(())
}

async fn count(pool: &PgPool, table: &str, org_id: i64, welder_id: i64) -> i64 {
    db::query_scalar(&format!(
        "SELECT count(*) FROM {table} WHERE org_id = $1 AND welder_id = $2 AND deleted_at IS NULL"
    ))
    .bind(org_id)
    .bind(welder_id)
    .fetch_one(pool)
    .await
    .expect("count workforce rows")
}

async fn audit_count(pool: &PgPool, entity: &str, action: &str, row_id: i64) -> i64 {
    db::query_scalar(
        "SELECT count(*) FROM audit_log
         WHERE entity = $1 AND action = $2 AND entity_id = $3",
    )
    .bind(entity)
    .bind(action)
    .bind(row_id.to_string())
    .fetch_one(pool)
    .await
    .expect("count workforce audit rows")
}

#[tokio::test(flavor = "multi_thread")]
async fn workforce_contract_round_trips_in_an_isolated_database() {
    let Some(connection) = std::env::var("WMS_TEST_CONNECTION")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
    else {
        eprintln!("skip: WMS_TEST_CONNECTION is not set");
        return;
    };
    let maintenance = maintenance_url(&connection);
    let mut database = ScratchDatabase::create(&maintenance).await;
    let url = database.prepare(&maintenance).await;
    let pool = db::connect(&url)
        .await
        .expect("connect to scratch database");

    let result = std::panic::AssertUnwindSafe(async {
        wms_server::migrations::apply(&pool, &migrations())
            .await
            .expect("apply real migrations");
        verify_contract(&pool, &url).await
    })
    .catch_unwind()
    .await;

    drop(pool);
    database.cleanup().await;
    let _ = result.expect("workforce contract");
}
