//! PostgreSQL-backed contract tests for the read-only welder detail port.
//!
//! <para>The route table is built here because mounting belongs to the integrator's
//! `routes.rs`, outside this task's file scope. Every run creates an isolated
//! database from `WMS_TEST_CONNECTION`, applies the real migrations and drops the
//! scratch database on both success and failure. Fixture credentials are random
//! and exist only in that database; the shared development `wms` database is never
//! mutated. Without `WMS_TEST_CONNECTION` the database test skips at runtime.</para>

use std::time::{SystemTime, UNIX_EPOCH};

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::{DefaultBodyLimit, Request, State};
use axum::http::{Method, Request as HttpRequest, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::get as route_get;
use futures_util::FutureExt;
use serde_json::{Value, json};
use tower::util::ServiceExt;
use wms_server::auth::{CurrentUser, Sessions};
use wms_server::config::Config;
use wms_server::db::{self, PgPool};
use wms_server::permission_gate;
use wms_server::security;
use wms_server::welder_detail as api;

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
            "wms_welder_detail_test_{}_{}",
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
    format!("postgresql://{userinfo}@{host}:{port}/postgres")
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
    own_welder: i64,
    other_welder: i64,
    deleted_welder: i64,
    active_certificate: i64,
    soon_certificate: i64,
    expired_certificate: i64,
    superseded_certificate: i64,
    other_certificate: i64,
    deleted_certificate: i64,
    admin_token: String,
    operator_token: String,
    outsider_token: String,
}

impl Fixture {
    async fn create(pool: &PgPool, database_url: &str) -> Self {
        let suffix = uuid::Uuid::new_v4().simple().to_string();
        let password = format!("Wd-{}-A9!", uuid::Uuid::new_v4().simple());
        let own_org = insert_org(pool, &format!("WD-A-{suffix}")).await;
        let other_org = insert_org(pool, &format!("WD-B-{suffix}")).await;
        let _admin = insert_user(
            pool,
            own_org,
            &format!("admin-{suffix}"),
            "Admin",
            &password,
        )
        .await;
        insert_user(
            pool,
            own_org,
            &format!("operator-{suffix}"),
            "Operator",
            &password,
        )
        .await;
        insert_user(
            pool,
            other_org,
            &format!("outsider-{suffix}"),
            "Admin",
            &password,
        )
        .await;

        let own_welder = insert_welder(pool, own_org, "Own welder", "Active").await;
        let other_welder = insert_welder(pool, other_org, "Other welder", "Active").await;
        let deleted_welder = insert_welder(pool, own_org, "Deleted welder", "Active").await;
        db::query("UPDATE welder SET deleted_at = now() WHERE id = $1")
            .bind(deleted_welder)
            .execute(pool)
            .await
            .expect("soft-delete welder fixture");

        // Dates are fixed historical fixtures: standing must not depend on today's
        // wall clock, and detail/list statuses are asserted against that same day.
        let active_certificate = insert_certificate(
            pool,
            own_org,
            own_welder,
            "WD-ACTIVE",
            "2026-01-01",
            "2026-12-31",
            None,
        )
        .await;
        let soon_certificate = insert_certificate(
            pool,
            own_org,
            own_welder,
            "WD-SOON",
            "2026-01-01",
            "2026-03-31",
            None,
        )
        .await;
        let expired_certificate = insert_certificate(
            pool,
            own_org,
            own_welder,
            "WD-EXPIRED",
            "2025-01-01",
            "2026-02-28",
            None,
        )
        .await;
        let superseded_certificate = insert_certificate(
            pool,
            own_org,
            own_welder,
            "WD-SUPERSEDED",
            "2025-01-01",
            "2026-12-31",
            Some(active_certificate),
        )
        .await;
        let other_certificate = insert_certificate(
            pool,
            other_org,
            other_welder,
            "WD-OTHER",
            "2026-01-01",
            "2026-12-31",
            None,
        )
        .await;
        let deleted_certificate = insert_certificate(
            pool,
            own_org,
            own_welder,
            "WD-DELETED",
            "2026-01-01",
            "2026-12-31",
            None,
        )
        .await;
        db::query("UPDATE certificate SET deleted_at = now() WHERE id = $1")
            .bind(deleted_certificate)
            .execute(pool)
            .await
            .expect("soft-delete certificate fixture");

        let admin_token = sign_in(pool, database_url, &format!("admin-{suffix}"), &password).await;
        let operator_token =
            sign_in(pool, database_url, &format!("operator-{suffix}"), &password).await;
        let outsider_token =
            sign_in(pool, database_url, &format!("outsider-{suffix}"), &password).await;
        Self {
            own_org,
            own_welder,
            other_welder,
            deleted_welder,
            active_certificate,
            soon_certificate,
            expired_certificate,
            superseded_certificate,
            other_certificate,
            deleted_certificate,
            admin_token,
            operator_token,
            outsider_token,
        }
    }
}

async fn insert_org(pool: &PgPool, code: &str) -> i64 {
    db::query_scalar("INSERT INTO org(code, name) VALUES ($1, $2) RETURNING id")
        .bind(code)
        .bind("Welder detail contract")
        .fetch_one(pool)
        .await
        .expect("insert organisation")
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
    .bind(security::hash_password(password, 1_000))
    .bind(role)
    .fetch_one(pool)
    .await
    .expect("insert user")
}

async fn insert_welder(pool: &PgPool, org_id: i64, name: &str, status: &str) -> i64 {
    db::query_scalar(
        "INSERT INTO welder(org_id, name, dob, id_number, phone, notes, status)
         VALUES ($1, $2, '1985-04-12', $3, '0900000000', 'Fixture note', $4) RETURNING id",
    )
    .bind(org_id)
    .bind(name)
    .bind(format!("ID-{}", uuid::Uuid::new_v4().simple()))
    .bind(status)
    .fetch_one(pool)
    .await
    .expect("insert welder")
}

#[allow(clippy::too_many_arguments)]
async fn insert_certificate(
    pool: &PgPool,
    org_id: i64,
    welder_id: i64,
    issuer: &str,
    tested: &str,
    valid_until: &str,
    superseded_by: Option<i64>,
) -> i64 {
    db::query_scalar(
        "INSERT INTO certificate
            (org_id, welder_id, discipline, process, position, code, base_metal, od_range,
             thickness_range, backing, consumable_range, date_of_test, valid_until, expiry_date,
             issuer_cert_no, wqt_ref, issued_in_project, origin, qualified_position, note,
             superseded_by)
         VALUES ($1, $2, 'Welding', 'SMAW', '1G', 'ASME IX', 'Carbon steel', '10-20',
                 '6-12', 'Backing', 'E6013', $3, $4, '2028-12-31', $5, 'WQT-1', 'P-1',
                 'New Qualified', '1G-3G', 'Fixture certificate', $6)
         RETURNING id",
    )
    .bind(org_id)
    .bind(welder_id)
    .bind(day(tested))
    .bind(day(valid_until))
    .bind(issuer)
    .bind(superseded_by)
    .fetch_one(pool)
    .await
    .expect("insert certificate")
}

fn day(value: &str) -> chrono::NaiveDate {
    chrono::NaiveDate::parse_from_str(value, "%Y-%m-%d").expect("valid fixture date")
}

fn app(pool: PgPool, database_url: &str) -> Router {
    let state = wms_server::AppState::new(
        pool,
        Config {
            database_url: database_url.into(),
            bind: "127.0.0.1:0".into(),
            migrations_dir: "db/migrations".into(),
            enable_writes: false,
            enable_export_logging: false,
        },
    );
    Router::new()
        .route(
            "/api/v1/welders/{id}",
            route_get(api::get_welder_detail_handler),
        )
        .route(
            "/api/v1/welders/{id}/certificates",
            route_get(api::list_welder_certificates_handler),
        )
        .route(
            "/api/v1/welders/{id}/readiness",
            route_get(api::get_readiness_handler),
        )
        .route(
            "/api/v1/certificates/{id}",
            route_get(api::get_certificate_handler),
        )
        .route(
            "/api/v1/certificates/{id}/standing",
            route_get(api::get_certificate_standing_handler),
        )
        .layer(DefaultBodyLimit::max(1024 * 1024))
        .layer(axum::middleware::from_fn_with_state(
            state.pool.clone(),
            permission_gate::load_for_request,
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
            Ok(Some(user)) => request.extensions_mut().insert(Some(user)),
            Ok(None) => request.extensions_mut().insert(None::<CurrentUser>),
            Err(error) => return error.into_response(),
        };
    }
    next.run(request).await
}

async fn sign_in(pool: &PgPool, _database_url: &str, username: &str, password: &str) -> String {
    Sessions::new(pool)
        .sign_in(username, password, Some("welder detail contract test"))
        .await
        .expect("sign in")
        .access_token
}

async fn send(
    app: &Router,
    token: Option<&str>,
    method: Method,
    path: &str,
) -> (StatusCode, Value) {
    let mut builder = HttpRequest::builder().method(method).uri(path);
    if let Some(token) = token {
        builder = builder.header("authorization", format!("Bearer {token}"));
    }
    let response = app
        .clone()
        .oneshot(builder.body(Body::empty()).expect("request"))
        .await
        .expect("response");
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 2 * 1024 * 1024)
        .await
        .expect("response body");
    let json = if bytes.is_empty() {
        json!({})
    } else {
        serde_json::from_slice(&bytes).expect("JSON response")
    };
    (status, json)
}

async fn get(app: &Router, token: &str, path: &str) -> (StatusCode, Value) {
    send(app, Some(token), Method::GET, path).await
}

#[tokio::test(flavor = "multi_thread")]
async fn welder_detail_reads_match_the_dotnet_shape_fence_and_permission_order() {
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
        verify_contract(&pool, &url)
            .await
            .expect("welder detail contract");
        Ok::<(), ()>(())
    })
    .catch_unwind()
    .await;

    // Assertions unwind only after the scratch pool and database are gone.
    drop(pool);
    database.cleanup().await;
    let _ = result.expect("welder detail contract");
}

async fn verify_contract(pool: &PgPool, database_url: &str) -> Result<(), String> {
    let fixture = Fixture::create(pool, database_url).await;
    let app = app(pool.clone(), database_url);
    let detail_path = format!("/api/v1/welders/{}", fixture.own_welder);

    let unauthenticated = send(&app, None, Method::GET, &detail_path).await;
    assert_eq!(
        unauthenticated.0,
        StatusCode::UNAUTHORIZED,
        "{unauthenticated:?}"
    );

    let detail = get(&app, &fixture.admin_token, &detail_path).await;
    assert_eq!(detail.0, StatusCode::OK, "{detail:?}");
    let body = &detail.1;
    assert_eq!(body.as_object().unwrap().len(), 2);
    assert_eq!(body["welder"]["id"], fixture.own_welder);
    assert_eq!(body["welder"]["name"], "Own welder");
    assert_eq!(body["welder"]["dob"], "1985-04-12");
    assert_eq!(body["welder"]["status"], "Active");
    assert_eq!(body["welder"]["version"], 1);
    let welder_keys: Vec<_> = body["welder"]
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect();
    for key in [
        "id",
        "name",
        "dob",
        "idNumber",
        "phone",
        "photoRel",
        "notes",
        "status",
        "createdAt",
        "createdBy",
        "updatedAt",
        "updatedBy",
        "version",
    ] {
        assert!(
            welder_keys.iter().any(|actual| actual == key),
            "welder field {key}"
        );
    }
    let certificates = body["certificates"].as_array().unwrap();
    assert_eq!(
        certificates.len(),
        4,
        "deleted and foreign certificates stay hidden"
    );
    let ids: Vec<_> = certificates
        .iter()
        .map(|row| row["id"].as_i64().unwrap())
        .collect();
    assert_eq!(
        ids,
        vec![
            fixture.expired_certificate,
            fixture.soon_certificate,
            fixture.active_certificate,
            fixture.superseded_certificate,
        ]
    );
    for certificate in certificates {
        let keys: Vec<_> = certificate.as_object().unwrap().keys().cloned().collect();
        for key in [
            "id",
            "welderId",
            "discipline",
            "process",
            "position",
            "code",
            "baseMetal",
            "odRange",
            "thicknessRange",
            "backing",
            "consumableRange",
            "dateOfTest",
            "validUntil",
            "expiryDate",
            "issuerCertNo",
            "wqtRef",
            "issuedInProject",
            "origin",
            "qualifiedPosition",
            "note",
            "supersededBy",
            "status",
            "createdAt",
            "createdBy",
            "updatedAt",
            "updatedBy",
            "version",
        ] {
            assert!(
                keys.iter().any(|actual| actual == key),
                "certificate field {key}"
            );
        }
        assert_eq!(certificate["welderId"], fixture.own_welder);
        assert_eq!(certificate["dateOfTest"].as_str().unwrap().len(), 10);
        assert!(certificate["createdAt"].as_str().unwrap().ends_with('Z'));
    }

    // Today is deliberately not fixed. Compare each DTO status with the same core
    // rule instead of pretending a 2026 fixture is still current on every run date.
    for certificate in certificates {
        let until = day(certificate["validUntil"].as_str().unwrap());
        let superseded = certificate["supersededBy"].as_i64();
        assert_eq!(
            certificate["status"],
            wms_core::registers::cert_computed_status(
                until,
                superseded,
                wms_core::registers::today_local(),
            )
        );
    }

    let list_path = format!("{detail_path}/certificates?page=2&pageSize=2");
    let list = get(&app, &fixture.admin_token, &list_path).await;
    assert_eq!(list.0, StatusCode::OK, "{list:?}");
    assert_eq!(list.1["total"], 4);
    assert_eq!(list.1["page"], 2);
    assert_eq!(list.1["pageSize"], 2);
    assert_eq!(list.1["pageCount"], 2);
    assert!(!list.1["hasMore"].as_bool().unwrap());
    assert!(!list.1["isEmpty"].as_bool().unwrap());
    assert_eq!(
        list.1["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["id"].as_i64().unwrap())
            .collect::<Vec<_>>(),
        vec![fixture.active_certificate, fixture.superseded_certificate]
    );
    let zero = get(
        &app,
        &fixture.admin_token,
        &format!("{detail_path}/certificates?page=9&pageSize=0"),
    )
    .await;
    assert_eq!(zero.1["pageSize"], 0);
    assert_eq!(zero.1["items"].as_array().unwrap().len(), 4);
    let unknown = get(
        &app,
        &fixture.admin_token,
        &format!("{detail_path}/certificates?status=Demob%2FInactive"),
    )
    .await;
    assert_eq!(unknown.1["items"], json!([]));
    assert_eq!(unknown.1["total"], 0);
    let superseded = get(
        &app,
        &fixture.admin_token,
        &format!("{detail_path}/certificates?status=Superseded"),
    )
    .await;
    assert_eq!(superseded.1["total"], 1);
    assert_eq!(
        superseded.1["items"][0]["id"],
        fixture.superseded_certificate
    );

    let on = "2026-03-31";
    let standing_path = format!(
        "/api/v1/certificates/{}/standing?on={on}",
        fixture.soon_certificate
    );
    let standing = get(&app, &fixture.admin_token, &standing_path).await;
    assert_eq!(standing.0, StatusCode::OK, "{standing:?}");
    assert_eq!(
        standing.1,
        json!({
            "certificateId": fixture.soon_certificate,
            "on": on,
            "status": "Expiring Soon",
            "wasValid": true,
            "daysUntilExpiry": 0,
            "reason": null
        })
    );
    let next_day = get(
        &app,
        &fixture.admin_token,
        &format!(
            "/api/v1/certificates/{}/standing?on=2026-04-01",
            fixture.soon_certificate
        ),
    )
    .await;
    assert_eq!(next_day.1["status"], "Expired");
    assert_eq!(next_day.1["wasValid"], false);
    assert_eq!(next_day.1["daysUntilExpiry"], -1);
    assert_eq!(
        next_day.1["reason"],
        "This certificate expired on 2026-03-31."
    );
    let superseded_standing = get(
        &app,
        &fixture.admin_token,
        &format!(
            "/api/v1/certificates/{}/standing?on=2026-04-01",
            fixture.superseded_certificate
        ),
    )
    .await;
    assert_eq!(superseded_standing.1["status"], "Superseded");
    assert_eq!(superseded_standing.1["wasValid"], false);
    assert_eq!(
        superseded_standing.1["reason"],
        "This certificate was superseded by a newer one."
    );
    let invalid_day = get(
        &app,
        &fixture.admin_token,
        &format!(
            "/api/v1/certificates/{}/standing?on=2026-02-30",
            fixture.active_certificate
        ),
    )
    .await;
    assert_eq!(invalid_day.0, StatusCode::BAD_REQUEST);
    assert_eq!(invalid_day.1["error"]["code"], "validation_failed");
    assert_eq!(
        invalid_day.1["error"]["fieldErrors"]["on"],
        "on must be a valid date in YYYY-MM-DD format."
    );

    let single = get(
        &app,
        &fixture.admin_token,
        &format!("/api/v1/certificates/{}", fixture.active_certificate),
    )
    .await;
    assert_eq!(single.0, StatusCode::OK);
    assert_eq!(single.1["id"], fixture.active_certificate);
    assert_eq!(single.1["issuerCertNo"], "WD-ACTIVE");

    // The read model consumed by the wider workforce screen already exists. It is
    // re-exported, not reimplemented, and missing qualification stays NotJudged.
    let empty_welder = insert_welder(pool, fixture.own_org, "No qualification", "Active").await;
    let readiness = get(
        &app,
        &fixture.admin_token,
        &format!("/api/v1/welders/{empty_welder}/readiness?on=2026-03-15"),
    )
    .await;
    assert_eq!(readiness.0, StatusCode::OK, "{readiness:?}");
    assert_eq!(readiness.1["welderId"], empty_welder);
    assert_eq!(readiness.1["on"], "2026-03-15");
    assert_eq!(readiness.1["status"], "NotJudged");
    assert!(!readiness.1["reasons"].as_array().unwrap().is_empty());

    // Org/deletion fences run BEFORE people.view. An Operator gets 404 for a
    // foreign id but 403 for a visible id, so existence is never leaked by 403.
    let fenced_paths = [
        format!("/api/v1/welders/{}", fixture.other_welder),
        format!("/api/v1/welders/{}/certificates", fixture.other_welder),
        format!("/api/v1/welders/{}", fixture.deleted_welder),
        format!("/api/v1/welders/{}/certificates", fixture.deleted_welder),
        format!("/api/v1/certificates/{}", fixture.other_certificate),
        format!(
            "/api/v1/certificates/{}/standing?on=2026-03-31",
            fixture.other_certificate
        ),
        format!("/api/v1/certificates/{}", fixture.deleted_certificate),
        format!(
            "/api/v1/certificates/{}/standing?on=2026-03-31",
            fixture.deleted_certificate
        ),
        "/api/v1/welders/9223372036854775807".to_string(),
        "/api/v1/certificates/9223372036854775807".to_string(),
    ];
    for path in fenced_paths {
        let response = get(&app, &fixture.operator_token, &path).await;
        assert_eq!(response.0, StatusCode::NOT_FOUND, "{path}: {response:?}");
        assert_eq!(response.1["error"]["code"], "not_found");
    }
    for path in [
        detail_path.clone(),
        format!("{detail_path}/certificates"),
        format!("/api/v1/certificates/{}", fixture.active_certificate),
        format!(
            "/api/v1/certificates/{}/standing?on=2026-03-31",
            fixture.active_certificate
        ),
    ] {
        let response = get(&app, &fixture.operator_token, &path).await;
        assert_eq!(response.0, StatusCode::FORBIDDEN, "{path}: {response:?}");
        assert_eq!(response.1["error"]["code"], "forbidden");
        assert!(
            response.1["error"]["message"]
                .as_str()
                .unwrap()
                .contains("people.view")
        );
    }
    // The outsider Admin bypass does not widen the organisation fence.
    for path in [
        format!("/api/v1/welders/{}", fixture.own_welder),
        format!("/api/v1/certificates/{}", fixture.active_certificate),
    ] {
        assert_eq!(
            get(&app, &fixture.outsider_token, &path).await.0,
            StatusCode::NOT_FOUND
        );
    }

    // No write handler is mounted, even though the rest of the server may opt in.
    for (method, path) in [
        (Method::POST, detail_path.clone()),
        (Method::PATCH, detail_path.clone()),
        (Method::DELETE, detail_path),
        (
            Method::POST,
            format!("/api/v1/certificates/{}", fixture.active_certificate),
        ),
    ] {
        assert_eq!(
            send(&app, Some(&fixture.admin_token), method, &path)
                .await
                .0,
            StatusCode::METHOD_NOT_ALLOWED
        );
    }
    Ok(())
}
