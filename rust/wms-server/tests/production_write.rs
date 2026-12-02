//! Database-gated contract test for the first Production write port.
//!
//! <para>The test builds its own scratch database, applies the repository's real
//! migrations, signs in through the real middleware and sends real HTTP requests.
//! It never touches the shared development database. Set `WMS_TEST_CONNECTION`
//! to a PostgreSQL connection string whose role may create databases.</para>

use axum::body::{Body, to_bytes};
use axum::http::{Request as HttpRequest, StatusCode};
use futures_util::FutureExt;
use serde_json::{Value, json};
use tower::util::ServiceExt;
use wms_server::config::Config;
use wms_server::db::{self, PgPool};
use wms_server::routes;

const TEST_PASSWORD: &str = "Matkhau1@";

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
        self.name = format!("wms_production_test_{}", uuid::Uuid::new_v4().simple());
        db::query(&format!("CREATE DATABASE {}", self.name))
            .execute(&self.admin)
            .await
            .expect("create scratch database");
        let (prefix, _) = base_url.rsplit_once('/').expect("database path");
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

/// The test gate uses the repository's Npgsql-style string. Maintenance work
/// targets `postgres`, never the database the fixture is about to create.
fn base_url(connection: &str) -> String {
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
        match key.trim().to_ascii_lowercase().as_str() {
            "host" | "server" => host = value.trim().to_string(),
            "port" => port = value.trim().parse().expect("parse port"),
            "username" | "user id" | "user" | "uid" => username = value.trim().to_string(),
            "password" | "pwd" => password = value.trim().to_string(),
            _ => {}
        }
    }
    let userinfo = if password.is_empty() {
        username
    } else {
        format!("{}:{}", username, password)
    };
    format!("postgres://{userinfo}@{host}:{port}/postgres")
}

fn migrations() -> Vec<wms_server::migrations::Migration> {
    let crate_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let workspace = crate_dir.parent().unwrap().parent().unwrap();
    wms_server::migrations::load_from_dir(&workspace.join("db/migrations"))
        .expect("load real migrations")
}

async fn insert_user(pool: &PgPool, org_id: i64, username: &str, display: &str) -> i64 {
    insert_account(pool, org_id, username, display, "Admin").await
}

/// A non-admin account: the project role map is the ONLY thing that grants it
/// anything, which is what makes the permission-split test meaningful.
async fn insert_operator(pool: &PgPool, org_id: i64, username: &str, display: &str) -> i64 {
    insert_account(pool, org_id, username, display, "Operator").await
}

async fn insert_account(
    pool: &PgPool,
    org_id: i64,
    username: &str,
    display: &str,
    role: &str,
) -> i64 {
    db::query_scalar::<_, i64>(
        "INSERT INTO app_user(org_id, username, display_name, role, password_hash)
         VALUES ($1, $2, $3, $4, $5) RETURNING id",
    )
    .bind(org_id)
    .bind(username)
    .bind(display)
    .bind(role)
    .bind(wms_server::security::hash_password(TEST_PASSWORD, 600_000))
    .fetch_one(pool)
    .await
    .expect("insert test user")
}

async fn send(
    app: &axum::Router,
    token: &str,
    path: &str,
    body: Value,
    key: &str,
) -> (StatusCode, Value, bool) {
    let request = HttpRequest::builder()
        .method("POST")
        .uri(path)
        .header("content-type", "application/json")
        .header("idempotency-key", key)
        .header("authorization", format!("Bearer {token}"))
        .body(Body::from(serde_json::to_vec(&body).expect("JSON request")))
        .expect("request");
    let response = app.clone().oneshot(request).await.expect("response");
    let status = response.status();
    let replay = response.headers().contains_key("idempotent-replay");
    let bytes = to_bytes(response.into_body(), 1024 * 1024)
        .await
        .expect("response body");
    let json = if bytes.is_empty() {
        json!({})
    } else {
        serde_json::from_slice(&bytes).expect("JSON response")
    };
    (status, json, replay)
}

#[tokio::test(flavor = "multi_thread")]
async fn joint_record_is_ordered_append_only_and_idempotent() {
    let Some(connection) = std::env::var("WMS_TEST_CONNECTION")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
    else {
        eprintln!("skip: WMS_TEST_CONNECTION is not set");
        return;
    };
    let maintenance_url = base_url(&connection);
    let mut database = ScratchDatabase::create(&maintenance_url).await;
    let url = database.prepare(&maintenance_url).await;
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
    let _ = result.expect("production write contract");
}

async fn verify_contract(pool: &PgPool, url: &str) -> Result<(), ()> {
    let org_id: i64 =
        db::query_scalar("INSERT INTO org(code, name) VALUES ('RUST', 'Rust') RETURNING id")
            .fetch_one(pool)
            .await
            .expect("insert org");
    let other_org: i64 =
        db::query_scalar("INSERT INTO org(code, name) VALUES ('OTHER', 'Other') RETURNING id")
            .fetch_one(pool)
            .await
            .expect("insert other org");
    let user_id = insert_user(pool, org_id, "admin", "Admin").await;
    let outsider_id = insert_user(pool, other_org, "outsider", "Outsider").await;
    let project_id: i64 = db::query_scalar(
        "INSERT INTO project(org_id, code, name) VALUES ($1, 'WM', 'Weld map') RETURNING id",
    )
    .bind(org_id)
    .fetch_one(pool)
    .await
    .expect("insert project");
    let other_project: i64 = db::query_scalar(
        "INSERT INTO project(org_id, code, name) VALUES ($1, 'OTHER-WM', 'Other') RETURNING id",
    )
    .bind(other_org)
    .fetch_one(pool)
    .await
    .expect("insert other project");
    let role_id: i64 = db::query_scalar(
        "INSERT INTO app_role(key, name) VALUES ('production-writer', 'Production writer') RETURNING id",
    )
    .fetch_one(pool)
    .await
    .expect("insert role");
    for key in ["production.view", "production.submit", "production.judge"] {
        db::query("INSERT INTO app_role_permission(role_id, permission_key) VALUES ($1, $2)")
            .bind(role_id)
            .bind(key)
            .execute(pool)
            .await
            .expect("grant production permission");
    }
    for (id, project) in [(user_id, project_id), (outsider_id, other_project)] {
        db::query(
            "INSERT INTO project_member(org_id, user_id, project_id, role_id) VALUES ($1, $2, $3, $4)",
        )
        .bind(if id == user_id { org_id } else { other_org })
        .bind(id)
        .bind(project)
        .bind(role_id)
        .execute(pool)
        .await
        .expect("add membership");
    }
    // A second account holds only the hand-over half. It proves the split is a
    // permission boundary, not a UI convention.
    let builder_role: i64 = db::query_scalar(
        "INSERT INTO app_role(key, name) VALUES ('submit-only', 'Submit only') RETURNING id",
    )
    .fetch_one(pool)
    .await
    .expect("insert submit-only role");
    for key in ["production.view", "production.submit"] {
        db::query("INSERT INTO app_role_permission(role_id, permission_key) VALUES ($1, $2)")
            .bind(builder_role)
            .bind(key)
            .execute(pool)
            .await
            .expect("grant submit permission");
    }
    let builder_id = insert_operator(pool, org_id, "builder", "Builder").await;
    db::query(
        "INSERT INTO project_member(org_id, user_id, project_id, role_id) VALUES ($1, $2, $3, $4)",
    )
    .bind(org_id)
    .bind(builder_id)
    .bind(project_id)
    .bind(builder_role)
    .execute(pool)
    .await
    .expect("add builder membership");

    let batch_id: i64 = db::query_scalar(
        "INSERT INTO qac_import_batch(project_id, dataset_kind, source_name, source_sha256,
                                      source_sheet, project_code, row_count, mapping_revision)
         VALUES ($1, 'WeldMap', 'weld.xlsx', $2, 'Sheet1', 'WM', 1, 'r1') RETURNING id",
    )
    .bind(project_id)
    .bind("0".repeat(64))
    .fetch_one(pool)
    .await
    .expect("insert batch");
    for (joint, piece) in [("J-1", "P-1"), ("J-2", "P-2")] {
        db::query(
            "INSERT INTO weld_map_row(project_id, weld_map_drawing_no, joint_no, piece_mark_no, batch_id)
             VALUES ($1, 'WM-1', $2, $3, $4)",
        )
        .bind(project_id)
        .bind(joint)
        .bind(piece)
        .bind(batch_id)
        .execute(pool)
        .await
        .expect("insert joint");
    }

    let token = wms_server::auth::Sessions::new(pool)
        .sign_in("admin", TEST_PASSWORD, None)
        .await
        .expect("sign in")
        .access_token;
    let outsider = wms_server::auth::Sessions::new(pool)
        .sign_in("outsider", TEST_PASSWORD, None)
        .await
        .expect("outsider signs in")
        .access_token;
    let builder = wms_server::auth::Sessions::new(pool)
        .sign_in("builder", TEST_PASSWORD, None)
        .await
        .expect("builder signs in")
        .access_token;
    let state = |writes: bool, logging: bool| {
        wms_server::AppState::new(
            pool.clone(),
            Config {
                database_url: url.into(),
                bind: "127.0.0.1:0".into(),
                migrations_dir: "db/migrations".into(),
                enable_writes: writes,
                enable_export_logging: logging,
            },
        )
    };
    let app = routes::router(state(true, false));

    // The write route is deliberately absent until Rust owns writes.
    let no_writes = routes::router(state(false, false));
    let request = HttpRequest::builder()
        .method("POST")
        .uri("/api/v1/projects/WM/joint-production:record")
        .header("content-type", "application/json")
        .header("authorization", format!("Bearer {token}"))
        .body(Body::from(
            serde_json::to_vec(&json!({
                "weldMapDrawingNo": "WM-1", "jointNo": "J-1",
                "stage": "Cutting", "status": "Passed", "eventDate": "2026-11-28"
            }))
            .unwrap(),
        ))
        .unwrap();
    assert_eq!(
        no_writes.oneshot(request).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );

    // Construction's half: declare Cutting done and hand it to QC.
    let body = json!({
        "weldMapDrawingNo": "WM-1", "jointNo": "J-1",
        "stage": "Cutting", "status": "Submitted", "eventDate": "2026-11-28"
    });
    let key = uuid::Uuid::new_v4().to_string();
    let created = send(
        &app,
        &token,
        "/api/v1/projects/WM/joint-production:record",
        body.clone(),
        &key,
    )
    .await;
    assert_eq!(created.0, StatusCode::CREATED, "{created:?}");
    assert_eq!(created.1["outcome"], "Committed");
    // The .NET MutationResult leaves its nullable members on the wire as null.
    // Presence is part of the contract: shadow compares shapes, not just values.
    assert_eq!(created.1.as_object().unwrap().len(), 7, "{created:?}");
    assert!(created.1["fieldErrors"].is_object());
    assert!(created.1["fieldErrors"].as_object().unwrap().is_empty());
    assert_eq!(created.1["warnings"], json!([]));
    assert!(created.1["recoveryAction"].is_null());
    assert!(created.1["userMessage"].is_null());
    assert_eq!(created.1["data"]["currentStage"], "Cutting");
    assert_eq!(created.1["data"]["allPassed"], false);
    assert_eq!(created.1["data"]["stages"][0]["stage"], "Cutting");
    assert_eq!(created.1["data"]["stages"][0]["status"], "Submitted");
    let operation_id = created.1["operationId"].as_str().unwrap().to_string();

    // A replay with the same key and bytes returns the STORED response, not a
    // second append. Append-only means the idempotency record is the only thing
    // standing between a retry and a duplicate quality fact.
    let replayed = send(
        &app,
        &token,
        "/api/v1/projects/WM/joint-production:record",
        body,
        &key,
    )
    .await;
    assert_eq!(replayed.0, StatusCode::CREATED);
    assert!(replayed.2, "the replay header must be present");
    assert_eq!(replayed.1, created.1);
    assert_eq!(event_count(pool).await, 1);
    assert_eq!(audit_count(pool).await, 1);

    // The hand-over is Construction's fact. An account holding only that half
    // cannot turn it into a QC verdict — the 403 comes from the permission, not
    // from a UI convention.
    let builder_cannot_judge = send(
        &app,
        &builder,
        "/api/v1/projects/WM/joint-production:record",
        json!({
            "weldMapDrawingNo": "WM-1", "jointNo": "J-1",
            "stage": "Cutting", "status": "Passed", "eventDate": "2026-11-28"
        }),
        &uuid::Uuid::new_v4().to_string(),
    )
    .await;
    assert_eq!(
        builder_cannot_judge.0,
        StatusCode::FORBIDDEN,
        "{builder_cannot_judge:?}"
    );
    assert_eq!(event_count(pool).await, 1);

    // QC accepts the hand-over: this is the only write that moves the step.
    let accepted = send(
        &app,
        &token,
        "/api/v1/projects/WM/joint-production:record",
        json!({
            "weldMapDrawingNo": "WM-1", "jointNo": "J-1",
            "stage": "Cutting", "status": "Passed", "eventDate": "2026-11-28"
        }),
        &uuid::Uuid::new_v4().to_string(),
    )
    .await;
    assert_eq!(accepted.0, StatusCode::CREATED, "{accepted:?}");
    assert_eq!(accepted.1["data"]["currentStage"], "Dimension");
    assert_eq!(event_count(pool).await, 2);
    assert_eq!(audit_count(pool).await, 2);

    // A later stage cannot be recorded before the pipeline reaches it.
    let too_early = json!({
        "weldMapDrawingNo": "WM-1", "jointNo": "J-1",
        "stage": "NDT", "status": "Passed", "eventDate": "2026-11-28"
    });
    let refused = send(
        &app,
        &token,
        "/api/v1/projects/WM/joint-production:record",
        too_early,
        &uuid::Uuid::new_v4().to_string(),
    )
    .await;
    assert_eq!(refused.0, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(refused.1["error"]["code"], "rejected_by_rule");
    assert_eq!(event_count(pool).await, 2);

    // Cross-org project codes are 404 before membership or permission is judged.
    let cross_org = send(
        &app,
        &outsider,
        "/api/v1/projects/WM/joint-production:record",
        json!({
            "weldMapDrawingNo": "WM-1", "jointNo": "J-1",
            "stage": "Dimension", "status": "Passed", "eventDate": "2026-11-28"
        }),
        &uuid::Uuid::new_v4().to_string(),
    )
    .await;
    assert_eq!(cross_org.0, StatusCode::NOT_FOUND);

    // The next stage is accepted and the audit trail has one fact per write.
    let next = send(
        &app,
        &token,
        "/api/v1/projects/WM/joint-production:record",
        json!({
            "weldMapDrawingNo": "WM-1", "jointNo": "J-1",
            "stage": "Dimension", "status": "Passed", "eventDate": "2026-11-29"
        }),
        &uuid::Uuid::new_v4().to_string(),
    )
    .await;
    assert_eq!(next.0, StatusCode::CREATED, "{next:?}");
    assert_eq!(next.1["data"]["currentStage"], "FitUp");
    assert_ne!(next.1["operationId"], json!(operation_id));
    assert_eq!(event_count(pool).await, 3);
    assert_eq!(audit_count(pool).await, 3);

    // "Start fabrication" on a selection: one transaction, one skipped row.
    // J-1 has already moved past Cutting; J-2 has not started.
    let batch = send(
        &app,
        &token,
        "/api/v1/projects/WM/joint-production:submit-batch",
        json!({
            "stage": "Cutting",
            "joints": [
                {"weldMapDrawingNo": "WM-1", "jointNo": "J-1"},
                {"weldMapDrawingNo": "WM-1", "jointNo": "J-2"}
            ],
            "eventDate": "2026-11-30"
        }),
        &uuid::Uuid::new_v4().to_string(),
    )
    .await;
    assert_eq!(batch.0, StatusCode::CREATED, "{batch:?}");
    assert_eq!(batch.1["submitted"], 1);
    assert_eq!(batch.1["skipped"][0]["jointNo"], "J-1");
    assert_eq!(event_count(pool).await, 4);
    assert_eq!(audit_count(pool).await, 4);

    // Report downloads are GETs but append export_log + audit facts when the
    // capability is enabled. Shadow mode (the default) stays no-commit.
    async fn count_log(pool: &PgPool) -> i64 {
        db::query_scalar("SELECT count(*) FROM export_log")
            .fetch_one(pool)
            .await
            .expect("count export log")
    }
    async fn count_export_audit(pool: &PgPool) -> i64 {
        db::query_scalar(
            "SELECT count(*) FROM audit_log WHERE entity = 'export_log' AND action = 'Exported'",
        )
        .fetch_one(pool)
        .await
        .expect("count export audit")
    }
    let before_logs = count_log(pool).await;
    let before_audit = count_export_audit(pool).await;
    let export_request = HttpRequest::builder()
        .method("GET")
        .uri("/api/v1/projects/WM/joint-production:export?format=xlsx")
        .header("authorization", format!("Bearer {token}"))
        .body(Body::empty())
        .expect("export request");
    let shadow_app = routes::router(state(true, false));
    let response = shadow_app
        .oneshot(export_request)
        .await
        .expect("export response");
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        count_log(pool).await,
        before_logs,
        "shadow export stays no-commit"
    );
    assert_eq!(count_export_audit(pool).await, before_audit);

    let logging_app = routes::router(state(true, true));
    let export_request = HttpRequest::builder()
        .method("GET")
        .uri("/api/v1/projects/WM/joint-production:export?format=xlsx")
        .header("authorization", format!("Bearer {token}"))
        .body(Body::empty())
        .expect("export request");
    let response = logging_app
        .oneshot(export_request)
        .await
        .expect("export response");
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(count_log(pool).await, before_logs + 1);
    assert_eq!(count_export_audit(pool).await, before_audit + 1);
    Ok(())
}

async fn event_count(pool: &PgPool) -> i64 {
    db::query_scalar("SELECT count(*) FROM joint_stage_event")
        .fetch_one(pool)
        .await
        .expect("count events")
}

async fn audit_count(pool: &PgPool) -> i64 {
    db::query_scalar(
        "SELECT count(*) FROM audit_log WHERE entity = 'joint_stage_event' AND action = 'create'",
    )
    .fetch_one(pool)
    .await
    .expect("count audit")
}
