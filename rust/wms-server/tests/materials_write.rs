//! Database-gated parity tests for the Materials write pilot.
//!
//! <para>These tests create an isolated PostgreSQL database, apply the repository's
//! real migrations, exercise the HTTP router and drop the database on both success
//! and failure. Set `WMS_TEST_CONNECTION` to the same .NET-style connection string
//! used by `WMS.Server.Tests`; the role needs CREATEDB. No test touches the shared
//! `wms` database beyond reading its connection settings.</para>

use axum::body::{Body, to_bytes};
use axum::http::{Request as HttpRequest, StatusCode};
use futures_util::FutureExt;
use serde_json::{Value, json};
use std::time::{SystemTime, UNIX_EPOCH};
use tower::util::ServiceExt;
use wms_server::config::Config;
use wms_server::db::{self, PgPool, Row};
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
        self.name = format!(
            "wms_material_test_{}_{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("clock is after the Unix epoch")
                .as_millis()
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
        // Only the database name changes. The base URL supplied by the test gate is
        // a trusted repository setting, never a value copied from a response.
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

/// PostgreSQL maintenance connections must not target the database the test gate
/// names: creating or dropping a database while connected to it is refused.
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

#[tokio::test(flavor = "multi_thread")]
async fn materials_writes_match_the_reference_contract() {
    let Some((url, database, pool)) = scratch().await else {
        eprintln!("skip: WMS_TEST_CONNECTION is not set");
        return;
    };
    let migrations = scratch_migrations();
    let result = std::panic::AssertUnwindSafe(async {
        wms_server::migrations::apply(&pool, &migrations)
            .await
            .expect("apply real migrations");
        verify_materials_contract(&pool, &url)
            .await
            .expect("Materials write contract");
        Ok::<(), ()>(())
    })
    .catch_unwind()
    .await;

    // Closing the scratch pool before DROP removes the last active connection;
    // assertions then unwind AFTER cleanup, so a red test still leaves no DB.
    drop(pool);
    database.cleanup().await;
    let _ = result.expect("Materials write contract");
}

async fn verify_materials_contract(pool: &PgPool, database_url: &str) -> Result<(), String> {
    let org_id: i64 = db::query_scalar::<_, i64>(
        "INSERT INTO org(code, name) VALUES ('RUST', 'Rust test') RETURNING id",
    )
    .fetch_one(pool)
    .await
    .expect("insert organisation");
    let other_org_id: i64 = db::query_scalar::<_, i64>(
        "INSERT INTO org(code, name) VALUES ('OTHER', 'Other test') RETURNING id",
    )
    .fetch_one(pool)
    .await
    .expect("insert second organisation");

    insert_user(pool, org_id, "admin", "Admin", "Admin").await;
    let editor_id = insert_user(pool, org_id, "editor", "Editor", "Operator").await;
    insert_user(pool, other_org_id, "outsider", "Outsider", "Admin").await;
    let project_id: i64 = db::query_scalar::<_, i64>(
        "INSERT INTO project(org_id, code, name, field_sets)
         VALUES ($1, 'MAT', 'Materials', $2::jsonb) RETURNING id",
    )
    .bind(org_id)
    .bind(json!({
        "Material": {
            "customFields": [
                { "key": "batch", "type": "Text" },
                { "key": "lot", "type": "Number" },
                { "key": "expiry", "type": "Date" }
            ]
        }
    }))
    .fetch_one(pool)
    .await
    .expect("insert project");
    let role_id: i64 = db::query_scalar::<_, i64>(
        "INSERT INTO app_role(key, name) VALUES ('material-editor', 'Material editor') RETURNING id",
    )
    .fetch_one(pool)
    .await
        .expect("insert role");
    for key in ["material.view", "material.edit"] {
        db::query("INSERT INTO app_role_permission(role_id, permission_key) VALUES ($1, $2)")
            .bind(role_id)
            .bind(key)
            .execute(pool)
            .await
            .expect("grant role permission");
    }
    db::query(
        "INSERT INTO project_member(org_id, user_id, project_id, role_id) VALUES ($1, $2, $3, $4)",
    )
    .bind(org_id)
    .bind(editor_id)
    .bind(project_id)
    .bind(role_id)
    .execute(pool)
    .await
    .expect("add editor to project");

    // Exercise the real authentication middleware rather than injecting an identity:
    // a request extension only proves the handler contract, not that a bearer token
    // survives every route layer and reaches the write.
    let tokens = wms_server::auth::Sessions::new(pool)
        .sign_in("editor", TEST_PASSWORD, Some("materials parity test"))
        .await
        .expect("editor signs in");
    let access_token = tokens.access_token;
    let other_tokens = wms_server::auth::Sessions::new(pool)
        .sign_in("outsider", TEST_PASSWORD, Some("materials cross-org test"))
        .await
        .expect("outsider signs in");
    let other_token = other_tokens.access_token;

    let state = wms_server::AppState::new(
        pool.clone(),
        Config {
            database_url: database_url.into(),
            bind: "127.0.0.1:0".into(),
            migrations_dir: "db/migrations".into(),
            enable_writes: true,
        },
    );
    let app = routes::router(state);

    // Validation keeps the form open through the SAME error envelope as .NET,
    // never a success-shaped Rejected mutation.
    let rejected = send_json(
        &app,
        &access_token,
        "POST",
        "/api/v1/projects/MAT/materials",
        json!({ "heatNo": "   ", "qty": -1 }),
    )
    .await;
    assert_eq!(rejected.0, StatusCode::BAD_REQUEST, "{rejected:?}");
    assert_eq!(rejected.1["error"]["code"], "validation_failed");
    assert_eq!(
        rejected.1["error"]["fieldErrors"]["heatNo"],
        "Heat number is required — it is what a trace runs on."
    );
    assert_eq!(
        rejected.1["error"]["fieldErrors"]["qty"],
        "The quantity cannot be negative."
    );
    assert!(rejected.1.get("outcome").is_none());
    assert_eq!(count_audit(pool, "create").await, 0);

    // A missing heat number reaches the domain rule, exactly like an empty one;
    // the .NET minimal API can bind the non-nullable record property as null.
    let missing_heat = send_json(
        &app,
        &access_token,
        "POST",
        "/api/v1/projects/MAT/materials",
        json!({}),
    )
    .await;
    assert_eq!(missing_heat.0, StatusCode::BAD_REQUEST);
    assert_eq!(missing_heat.1["error"]["code"], "validation_failed");
    assert_eq!(
        missing_heat.1["error"]["fieldErrors"]["heatNo"],
        "Heat number is required — it is what a trace runs on."
    );

    // Create uses the project role, trims fields, preserves typed extras and stores
    // its audit fact atomically. The exact key is replayed byte-for-byte later.
    let key = uuid::Uuid::new_v4().to_string();
    let create_body = json!({
        "heatNo": " H-100 ",
        "mtcNo": " MTC-1 ",
        "description": " First heat ",
        "qty": 12.5,
        "unit": " kg ",
        "receivedDate": "2026-11-28",
        "location": " A-1 ",
        "extra": { "batch": "B-1", "lot": 7, "expiry": "2027-01-31" }
    });
    let created = send_json_with_key(
        &app,
        &access_token,
        "POST",
        "/api/v1/projects/MAT/materials",
        create_body.clone(),
        &key,
    )
    .await;
    assert_eq!(created.0, StatusCode::CREATED, "{created:?}");
    assert_eq!(created.1["outcome"], "Committed");
    assert_eq!(created.1["data"]["heatNo"], "H-100");
    assert_eq!(created.1["data"]["mtcNo"], "MTC-1");
    assert_eq!(created.1["data"]["qty"], json!(12.5));
    assert_eq!(created.1["data"]["extra"]["lot"], json!(7));
    assert_eq!(created.1["data"]["version"], json!(1));
    let material_id = created.1["data"]["id"].as_i64().expect("created id");
    assert_eq!(created.1["recoveryAction"], Value::Null);
    assert_eq!(created.1["userMessage"], Value::Null);
    assert_eq!(count_audit(pool, "create").await, 1);

    let replayed = send_json_with_key(
        &app,
        &access_token,
        "POST",
        "/api/v1/projects/MAT/materials",
        create_body,
        &key,
    )
    .await;
    assert_eq!(replayed.0, StatusCode::CREATED);
    assert!(replayed.2, "the second response is the stored replay");
    assert_eq!(replayed.1, created.1, "replay preserves every body field");
    assert_eq!(count_audit(pool, "create").await, 1);
    assert_eq!(count_rows(pool, "material_item").await, 1);

    let duplicate = send_json(
        &app,
        &access_token,
        "POST",
        "/api/v1/projects/MAT/materials",
        json!({ "heatNo": "h-100" }),
    )
    .await;
    assert_eq!(duplicate.0, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(duplicate.1["error"]["code"], "unique_violation");
    assert!(
        duplicate.1["error"]["fieldErrors"]["heatNo"]
            .as_str()
            .is_some()
    );
    assert_eq!(
        count_audit(pool, "create").await,
        1,
        "duplicate creates no audit"
    );

    // Cross-org access is refused before a row-specific permission can disclose it.
    let cross_org = send_json(
        &app,
        &other_token,
        "GET",
        &format!("/api/v1/materials/{material_id}"),
        Value::Null,
    )
    .await;
    assert_eq!(cross_org.0, StatusCode::NOT_FOUND);

    let first_update_key = uuid::Uuid::new_v4().to_string();
    let updated = send_json_with_key(
        &app,
        &access_token,
        "PATCH",
        &format!("/api/v1/materials/{material_id}"),
        json!({ "version": 1, "description": " Changed ", "qty": 20, "extra": {} }),
        &first_update_key,
    )
    .await;
    assert_eq!(updated.0, StatusCode::OK);
    assert_eq!(updated.1["data"]["description"], "Changed");
    assert_eq!(updated.1["data"]["qty"], json!(20));
    assert_eq!(updated.1["data"]["receivedDate"], "2026-11-28");
    assert_eq!(updated.1["data"]["extra"], Value::Null);
    assert_eq!(updated.1["data"]["version"], json!(2));
    assert_eq!(count_audit(pool, "update").await, 1);

    let stale = send_json(
        &app,
        &access_token,
        "PATCH",
        &format!("/api/v1/materials/{material_id}"),
        json!({ "version": 1, "description": "Stale" }),
    )
    .await;
    assert_eq!(stale.0, StatusCode::CONFLICT);
    assert_eq!(stale.1["error"]["code"], "conflict");
    assert_eq!(stale.1["error"]["conflict"]["currentVersion"], json!(2));
    assert_eq!(
        stale.1["error"]["conflict"]["current"]["description"],
        "Changed"
    );
    assert_eq!(
        stale.1["error"]["conflict"]["changedBy"]["displayName"],
        "Editor"
    );
    assert_eq!(
        count_audit(pool, "update").await,
        1,
        "stale update creates no audit"
    );

    // Reusing a completed key for different bytes is bookkeeping failure, not a
    // version conflict. It must not perform the second mutation.
    let reused = send_json_with_key(
        &app,
        &access_token,
        "PATCH",
        &format!("/api/v1/materials/{material_id}"),
        json!({ "version": 2, "description": "Different" }),
        &first_update_key,
    )
    .await;
    assert_eq!(reused.0, StatusCode::CONFLICT);
    assert_eq!(reused.1["error"]["code"], "idempotency_key_reuse");
    assert_eq!(count_audit(pool, "update").await, 1);

    let cleared = send_json(
        &app,
        &access_token,
        "PATCH",
        &format!("/api/v1/materials/{material_id}"),
        json!({"version": 2, "qty": null, "receivedDate": null}),
    )
    .await;
    assert_eq!(cleared.0, StatusCode::OK, "{cleared:?}");
    assert_eq!(cleared.1["data"]["qty"], Value::Null);
    assert_eq!(cleared.1["data"]["receivedDate"], Value::Null);
    assert_eq!(cleared.1["data"]["version"], json!(3));
    assert_eq!(count_audit(pool, "update").await, 2);

    let deleted = send_json(
        &app,
        &access_token,
        "DELETE",
        &format!("/api/v1/materials/{material_id}"),
        json!({ "version": 3 }),
    )
    .await;
    assert_eq!(deleted.0, StatusCode::NO_CONTENT);
    assert!(deleted.1.as_object().is_some_and(|map| map.is_empty()));
    assert_eq!(count_audit(pool, "delete").await, 1);
    let gone = send_json(
        &app,
        &access_token,
        "GET",
        &format!("/api/v1/materials/{material_id}"),
        Value::Null,
    )
    .await;
    assert_eq!(gone.0, StatusCode::NOT_FOUND);
    assert_eq!(
        count_rows(pool, "material_item").await,
        1,
        "delete stays soft"
    );

    // Auth now writes its own facts into the same trail; scope this assertion
    // to the register rows it is actually checking.
    let audit = db::query("SELECT action, actor_id, project_id, before_json::text, after_json::text, diff_json::text FROM audit_log WHERE entity = 'material' ORDER BY id")
        .fetch_all(pool)
        .await
        .expect("read audit");
    assert_eq!(audit.len(), 4);
    for row in &audit {
        assert_eq!(row.get::<i64, _>("actor_id"), editor_id);
        assert_eq!(row.get::<Option<i64>, _>("project_id"), Some(project_id));
        assert!(row.get::<Option<String>, _>("after_json").is_some());
    }
    assert!(audit[0].get::<Option<String>, _>("before_json").is_none());
    assert!(audit[1].get::<Option<String>, _>("before_json").is_some());
    assert!(audit[2].get::<Option<String>, _>("before_json").is_some());
    let update_diff: Value =
        serde_json::from_str(&audit[1].get::<String, _>("diff_json")).expect("audit diff is JSON");
    assert_eq!(update_diff["fields"]["description"]["after"], "Changed");
    assert_eq!(update_diff["fields"]["extra"]["after"], Value::Null);
    let clear_diff: Value = serde_json::from_str(&audit[2].get::<String, _>("diff_json")).unwrap();
    assert_eq!(clear_diff["fields"]["qty"]["after"], Value::Null);
    assert_eq!(clear_diff["fields"]["received_date"]["after"], Value::Null);
    assert_eq!(audit[3].get::<String, _>("action"), "delete");

    // Weld Map settings are project configuration: the PUT writes project.weld_map,
    // carries the project version (409 when stale), and needs project.edit - the
    // material editor deliberately does not have that key.
    let admin_token = wms_server::auth::Sessions::new(pool)
        .sign_in("admin", TEST_PASSWORD, Some("weld-map settings parity"))
        .await
        .expect("admin signs in")
        .access_token;
    let path = "/api/v1/projects/MAT/weld-map-settings";
    let current = send_json(&app, &admin_token, "GET", path, Value::Null).await;
    assert_eq!(current.0, StatusCode::OK, "{current:?}");
    let version = current.1["version"].as_i64().expect("project version") as i32;
    let mut settings = current.1["settings"].clone();

    // The editor can read the settings but must not be able to change project
    // configuration; a well-formed body is required so the gate, not the JSON
    // extractor, makes that decision.
    let forbidden = send_json(
        &app,
        &access_token,
        "PUT",
        path,
        json!({ "version": version, "settings": settings }),
    )
    .await;
    assert_eq!(forbidden.0, StatusCode::FORBIDDEN, "{forbidden:?}");

    settings["columns"][0]["header"] = json!("Project code");
    let body = json!({ "version": version, "settings": settings });
    let written = send_json(&app, &admin_token, "PUT", path, body.clone()).await;
    assert_eq!(written.0, StatusCode::OK, "{written:?}");
    assert_eq!(written.1["version"], version + 1);
    assert_eq!(
        written.1["settings"]["columns"][0]["header"],
        "Project code"
    );
    let stored: Value = db::query_scalar::<_, Value>(
        "SELECT weld_map FROM project WHERE code = 'MAT' AND org_id = $1",
    )
    .bind(org_id)
    .fetch_one(pool)
    .await
    .expect("weld_map was written on the project row");
    assert_eq!(stored["columns"][0]["header"], "Project code");

    let stale = send_json(&app, &admin_token, "PUT", path, body).await;
    assert_eq!(stale.0, StatusCode::CONFLICT, "{stale:?}");
    assert_eq!(stale.1["error"]["code"], "conflict");

    let mut invalid = settings;
    invalid["columns"] = json!([{ "field": "X", "header": "X", "order": 0, "hidden": false }]);
    let rejected = send_json(
        &app,
        &admin_token,
        "PUT",
        path,
        json!({ "version": version + 1, "settings": invalid }),
    )
    .await;
    assert_eq!(rejected.0, StatusCode::BAD_REQUEST, "{rejected:?}");
    assert_eq!(rejected.1["error"]["code"], "validation_failed");
    assert_eq!(
        rejected.1["error"]["message"],
        "The column configuration has problems."
    );
    assert!(rejected.1["error"]["fieldErrors"]["columns[0]"].is_string());
    Ok(())
}

async fn insert_user(pool: &PgPool, org_id: i64, username: &str, display: &str, role: &str) -> i64 {
    let hash = wms_server::security::hash_password(TEST_PASSWORD, 600_000);
    db::query_scalar::<_, i64>(
        "INSERT INTO app_user(org_id, username, display_name, role, password_hash)
         VALUES ($1, $2, $3, $4, $5) RETURNING id",
    )
    .bind(org_id)
    .bind(username)
    .bind(display)
    .bind(role)
    .bind(hash)
    .fetch_one(pool)
    .await
    .expect("insert test user")
}

async fn send_json(
    app: &axum::Router,
    token: &str,
    method: &str,
    path: &str,
    body: Value,
) -> (StatusCode, Value, bool) {
    let key = uuid::Uuid::new_v4().to_string();
    send_json_with_key(app, token, method, path, body, &key).await
}

async fn send_json_with_key(
    app: &axum::Router,
    access_token: &str,
    method: &str,
    path: &str,
    body: Value,
    key: &str,
) -> (StatusCode, Value, bool) {
    let request = HttpRequest::builder()
        .method(method)
        .uri(path)
        .header("content-type", "application/json")
        .header("idempotency-key", key)
        .header("authorization", format!("Bearer {access_token}"))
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

async fn count_rows(pool: &PgPool, table: &str) -> i64 {
    assert!(
        matches!(table, "material_item"),
        "table name comes from the test only"
    );
    db::query_scalar::<_, i64>("SELECT count(*) FROM material_item")
        .fetch_one(pool)
        .await
        .expect("count rows")
}

async fn count_audit(pool: &PgPool, action: &str) -> i64 {
    db::query_scalar::<_, i64>(
        "SELECT count(*) FROM audit_log WHERE entity = 'material' AND action = $1",
    )
    .bind(action)
    .fetch_one(pool)
    .await
    .expect("count audit rows")
}
