//! Database-gated parity tests for the four register write ports: welders,
//! certificates, drawings, projects.
//!
//! <para>The same shape as `materials_write`: an isolated PostgreSQL database
//! created from `WMS_TEST_CONNECTION`, the repository's real migrations, the
//! real authentication middleware and the real Idempotency-Key store, dropped
//! again on both success and failure. The role needs CREATEDB. Set
//! `WMS_TEST_CONNECTION` to the .NET-style connection string; without it the
//! test skips at runtime.</para>
//!
//! <para>One flow per register, each covering: create + read-back shape,
//! the 400 validation envelope, a byte-for-byte idempotent replay, the 422
//! unique-violation on the natural key, the 409 with the server's current row,
//! the org fence (cross-org = 404, or the .NET 400 for a certificate under
//! another org's welder), the permission/membership fences, and the audit
//! rows written in the same transaction as the change.</para>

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
            "wms_registers_test_{}_{}",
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
async fn register_writes_match_the_reference_contract() {
    let Some((url, database, pool)) = scratch().await else {
        eprintln!("skip: WMS_TEST_CONNECTION is not set");
        return;
    };
    let migrations = scratch_migrations();
    let result = std::panic::AssertUnwindSafe(async {
        wms_server::migrations::apply(&pool, &migrations)
            .await
            .expect("apply real migrations");
        verify_registers_contract(&pool, &url)
            .await
            .expect("register write contract");
        Ok::<(), ()>(())
    })
    .catch_unwind()
    .await;

    // Closing the scratch pool before DROP removes the last active connection;
    // assertions then unwind AFTER cleanup, so a red test still leaves no DB.
    drop(pool);
    database.cleanup().await;
    let _ = result.expect("register write contract");
}

struct Fixture {
    app: axum::Router,
    admin_id: i64,
    outsider_id: i64,
    admin_token: String,
    editor_token: String,
    member_limited_token: String,
    nonmember_token: String,
    outsider_token: String,
    project_code: &'static str,
}

async fn verify_registers_contract(pool: &PgPool, database_url: &str) -> Result<(), String> {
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

    let admin_id = insert_user(pool, org_id, "admin", "Nguyen Admin", "Admin").await;
    let outsider_id = insert_user(pool, other_org_id, "outsider", "Outside Admin", "Admin").await;
    let editor_id = insert_user(pool, org_id, "editor", "Editor", "Operator").await;
    let member_limited_id = insert_user(pool, org_id, "limited", "Limited", "Operator").await;
    insert_user(pool, org_id, "nonmember", "Nonmember", "Operator").await;

    // The project under test carries a Drawing field set, so the extra-value
    // rule has something real to check against.
    let project_id: i64 = db::query_scalar::<_, i64>(
        "INSERT INTO project(org_id, code, name, field_sets)
         VALUES ($1, 'REG', 'Registers', $2::jsonb) RETURNING id",
    )
    .bind(org_id)
    .bind(json!({
        "Drawing": {
            "customFields": [
                { "key": "area", "type": "Text" }
            ]
        }
    }))
    .fetch_one(pool)
    .await
    .expect("insert project");
    db::query("INSERT INTO project(org_id, code, name) VALUES ($1, 'LIMITED', 'Limited')")
        .bind(org_id)
        .execute(pool)
        .await
        .expect("insert second project");

    let editor_role: i64 = db::query_scalar::<_, i64>(
        "INSERT INTO app_role(key, name) VALUES ('register-editor', 'Register editor') RETURNING id",
    )
    .fetch_one(pool)
    .await
    .expect("insert editor role");
    for key in [
        "project.view",
        "project.edit",
        "drawing.view",
        "drawing.edit",
    ] {
        db::query("INSERT INTO app_role_permission(role_id, permission_key) VALUES ($1, $2)")
            .bind(editor_role)
            .bind(key)
            .execute(pool)
            .await
            .expect("grant editor role permission");
    }
    let limited_role: i64 = db::query_scalar::<_, i64>(
        "INSERT INTO app_role(key, name) VALUES ('limited-viewer', 'Limited viewer') RETURNING id",
    )
    .fetch_one(pool)
    .await
    .expect("insert limited role");
    db::query("INSERT INTO app_role_permission(role_id, permission_key) VALUES ($1, $2)")
        .bind(limited_role)
        .bind("project.view")
        .execute(pool)
        .await
        .expect("grant limited role permission");

    for (user_id, role_id) in [(editor_id, editor_role), (member_limited_id, limited_role)] {
        db::query(
            "INSERT INTO project_member(org_id, user_id, project_id, role_id) VALUES ($1, $2, $3, $4)",
        )
        .bind(org_id)
        .bind(user_id)
        .bind(project_id)
        .bind(role_id)
        .execute(pool)
        .await
        .expect("add member to project");
    }

    // Real authentication middleware, like materials_write: a request extension
    // would prove the handler contract, not that the token survives every layer.
    let sign_in = |name: &'static str| {
        let pool = pool.clone();
        async move {
            wms_server::auth::Sessions::new(&pool)
                .sign_in(name, TEST_PASSWORD, Some("registers parity test"))
                .await
                .expect("sign in")
        }
    };
    let fixture = Fixture {
        app: router(pool, database_url),
        admin_id,
        outsider_id,
        admin_token: sign_in("admin").await.access_token,
        editor_token: sign_in("editor").await.access_token,
        member_limited_token: sign_in("limited").await.access_token,
        nonmember_token: sign_in("nonmember").await.access_token,
        outsider_token: sign_in("outsider").await.access_token,
        project_code: "REG",
    };

    verify_welders(pool, &fixture).await?;
    verify_certificates(pool, &fixture).await?;
    verify_drawings(pool, &fixture).await?;
    verify_projects(pool, &fixture).await?;
    Ok(())
}

fn router(pool: &PgPool, database_url: &str) -> axum::Router {
    routes::router(wms_server::AppState::new(
        pool.clone(),
        Config {
            database_url: database_url.into(),
            bind: "127.0.0.1:0".into(),
            migrations_dir: "db/migrations".into(),
            enable_writes: true,
        },
    ))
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

async fn audit_count(pool: &PgPool, entity: &str, action: &str) -> i64 {
    db::query_scalar::<_, i64>("SELECT count(*) FROM audit_log WHERE entity = $1 AND action = $2")
        .bind(entity)
        .bind(action)
        .fetch_one(pool)
        .await
        .expect("count audit rows")
}

async fn audit_rows(pool: &PgPool, entity: &str) -> Vec<(String, Option<i64>, Option<i64>)> {
    let rows = db::query(
        "SELECT action, project_id, actor_id FROM audit_log WHERE entity = $1 ORDER BY id",
    )
    .bind(entity)
    .fetch_all(pool)
    .await
    .expect("read audit rows");
    rows.into_iter()
        .map(|row| {
            (
                row.get::<String, _>("action"),
                row.get::<Option<i64>, _>("project_id"),
                row.get::<Option<i64>, _>("actor_id"),
            )
        })
        .collect()
}

// -------------------------------------------------------------- welders

async fn verify_welders(pool: &PgPool, f: &Fixture) -> Result<(), String> {
    // An Operator holds no company verb: the roster is Admin's alone, and the
    // refusal names the verb the .NET AccessGate names.
    let forbidden = send_json(
        &f.app,
        &f.editor_token,
        "POST",
        "/api/v1/welders",
        json!({ "name": "Van B" }),
    )
    .await;
    assert_eq!(forbidden.0, StatusCode::FORBIDDEN, "{forbidden:?}");
    assert_eq!(forbidden.1["error"]["code"], "forbidden");
    assert_eq!(
        forbidden.1["error"]["message"],
        "Your role (Operator) may not perform 'ManagePeople'. Ask an administrator if you need this."
    );
    assert_eq!(audit_count(pool, "welder", "create").await, 0);

    // Validation is the domain rule's, through the SAME 400 envelope as .NET.
    let rejected = send_json(
        &f.app,
        &f.admin_token,
        "POST",
        "/api/v1/welders",
        json!({ "name": "   ", "status": "Archive", "dob": "2999-01-01" }),
    )
    .await;
    assert_eq!(rejected.0, StatusCode::BAD_REQUEST, "{rejected:?}");
    assert_eq!(rejected.1["error"]["code"], "validation_failed");
    assert_eq!(
        rejected.1["error"]["fieldErrors"]["name"],
        "Name is required."
    );
    assert_eq!(
        rejected.1["error"]["fieldErrors"]["status"],
        "Status must be Active, Inactive or Blacklist."
    );
    assert_eq!(
        rejected.1["error"]["fieldErrors"]["dob"],
        "The date of birth cannot be in the future."
    );

    // Create: the name is canonicalised (đ → D, diacritics stripped, upper),
    // the fields are trimmed, and the advisory CCCD warning rides the SUCCESS
    // envelope — it never blocks the write.
    let key = uuid::Uuid::new_v4().to_string();
    let create_body = json!({
        "name": " đặng tuyệt vời ",
        "dob": "1990-05-05",
        "idNumber": "001200456789",
        "phone": " 0912345678 ",
        "notes": " first welder "
    });
    let created = send_json_with_key(
        &f.app,
        &f.admin_token,
        "POST",
        "/api/v1/welders",
        create_body.clone(),
        &key,
    )
    .await;
    assert_eq!(created.0, StatusCode::CREATED, "{created:?}");
    assert_eq!(created.1["outcome"], "Committed");
    assert_eq!(created.1["data"]["name"], "DANG TUYET VOI");
    assert_eq!(created.1["data"]["dob"], "1990-05-05");
    assert_eq!(created.1["data"]["idNumber"], "001200456789");
    assert_eq!(created.1["data"]["phone"], "0912345678");
    assert_eq!(created.1["data"]["status"], "Active");
    assert_eq!(created.1["data"]["version"], json!(1));
    assert_eq!(created.1["fieldErrors"], json!({}));
    assert_eq!(created.1["recoveryAction"], Value::Null);
    let warnings = created.1["warnings"].as_array().expect("warnings array");
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(
        warnings[0]
            .as_str()
            .expect("warning text")
            .starts_with("ID number: CCCD encodes birth year 2000"),
        "{warnings:?}"
    );
    let welder_id = created.1["data"]["id"].as_i64().expect("created id");
    assert_eq!(audit_count(pool, "welder", "create").await, 1);

    // Replay with the SAME key and the SAME bytes replays the stored answer.
    let replayed = send_json_with_key(
        &f.app,
        &f.admin_token,
        "POST",
        "/api/v1/welders",
        create_body,
        &key,
    )
    .await;
    assert_eq!(replayed.0, StatusCode::CREATED);
    assert!(replayed.2, "the second response is the stored replay");
    assert_eq!(replayed.1, created.1, "replay preserves every body field");
    assert_eq!(audit_count(pool, "welder", "create").await, 1);

    // A duplicate identity number is 422 unique_violation on the id field —
    // never a 409, which is about versions — and no audit row for a refusal.
    let duplicate = send_json(
        &f.app,
        &f.admin_token,
        "POST",
        "/api/v1/welders",
        json!({ "name": "Van A", "idNumber": " 001200456789 " }),
    )
    .await;
    assert_eq!(
        duplicate.0,
        StatusCode::UNPROCESSABLE_ENTITY,
        "{duplicate:?}"
    );
    assert_eq!(duplicate.1["error"]["code"], "unique_violation");
    assert_eq!(
        duplicate.1["error"]["fieldErrors"]["idNumber"],
        "This identity number already exists in the roster."
    );
    assert_eq!(audit_count(pool, "welder", "create").await, 1);

    let updated = send_json(
        &f.app,
        &f.admin_token,
        "PATCH",
        &format!("/api/v1/welders/{welder_id}"),
        json!({ "version": 1, "phone": " 0922222222 ", "notes": "" }),
    )
    .await;
    assert_eq!(updated.0, StatusCode::OK, "{updated:?}");
    assert_eq!(updated.1["data"]["phone"], "0922222222");
    // A present-but-empty value is an explicit clear; an absent one keeps.
    assert_eq!(updated.1["data"]["notes"], Value::Null);
    assert_eq!(updated.1["data"]["name"], "DANG TUYET VOI");
    assert_eq!(updated.1["data"]["version"], json!(2));
    assert_eq!(audit_count(pool, "welder", "update").await, 1);

    let stale = send_json(
        &f.app,
        &f.admin_token,
        "PATCH",
        &format!("/api/v1/welders/{welder_id}"),
        json!({ "version": 1, "phone": "0999" }),
    )
    .await;
    assert_eq!(stale.0, StatusCode::CONFLICT, "{stale:?}");
    assert_eq!(stale.1["error"]["code"], "conflict");
    assert_eq!(stale.1["error"]["conflict"]["resource"], "welder");
    assert_eq!(stale.1["error"]["conflict"]["expectedVersion"], json!(1));
    assert_eq!(stale.1["error"]["conflict"]["currentVersion"], json!(2));
    assert_eq!(
        stale.1["error"]["conflict"]["changedBy"]["displayName"],
        "Nguyen Admin"
    );
    assert_eq!(
        stale.1["error"]["conflict"]["current"]["phone"],
        "0922222222"
    );
    assert_eq!(
        audit_count(pool, "welder", "update").await,
        1,
        "stale update creates no audit"
    );

    // The org fence: the outsider's welder does not exist for this caller.
    let other_welder = send_json(
        &f.app,
        &f.outsider_token,
        "POST",
        "/api/v1/welders",
        json!({ "name": "Outside Welder" }),
    )
    .await;
    assert_eq!(other_welder.0, StatusCode::CREATED, "{other_welder:?}");
    let other_welder_id = other_welder.1["data"]["id"].as_i64().expect("other id");
    let cross_org = send_json(
        &f.app,
        &f.admin_token,
        "PATCH",
        &format!("/api/v1/welders/{other_welder_id}"),
        json!({ "version": 1, "phone": "0911111111" }),
    )
    .await;
    assert_eq!(cross_org.0, StatusCode::NOT_FOUND, "{cross_org:?}");
    let cross_org_delete = send_json(
        &f.app,
        &f.admin_token,
        "DELETE",
        &format!("/api/v1/welders/{other_welder_id}"),
        json!({ "version": 1 }),
    )
    .await;
    assert_eq!(cross_org_delete.0, StatusCode::NOT_FOUND);

    // A welder with welds behind them cannot be deleted — the welds are the
    // record of what was built and by whom. The rule reads the EVENT tables
    // (assignment → weld_event), not a soft-deleted view.
    let reg_project_id = project_id_of(pool, "REG").await;
    db::query(
        "INSERT INTO joint(project_id, weld_map_drawing_no, joint_no) VALUES ($1, 'WM-1', 'J-1')",
    )
    .bind(reg_project_id)
    .execute(pool)
    .await
    .expect("insert joint");
    db::query(
        "INSERT INTO joint_stage_event(project_id, weld_map_drawing_no, joint_no, stage, status, event_date, welder_id)
         VALUES ($1, 'WM-1', 'J-1', 'Welding', 'Passed', '2026-01-01', $2)",
    )
    .bind(reg_project_id)
    .bind(welder_id)
    .execute(pool)
    .await
    .expect("insert welding stage event");

    let refused = send_json(
        &f.app,
        &f.admin_token,
        "DELETE",
        &format!("/api/v1/welders/{welder_id}"),
        json!({ "version": 2 }),
    )
    .await;
    assert_eq!(refused.0, StatusCode::UNPROCESSABLE_ENTITY, "{refused:?}");
    assert_eq!(refused.1["error"]["code"], "rejected_by_rule");
    assert_eq!(
        refused.1["error"]["message"],
        "This welder has 1 weld record(s) and cannot be deleted. \
         Set the status to Inactive or Blacklist instead."
    );
    assert_eq!(audit_count(pool, "welder", "delete").await, 0);

    // A welder without welds deletes softly: 204, one delete audit, gone.
    let deletable = send_json(
        &f.app,
        &f.admin_token,
        "POST",
        "/api/v1/welders",
        json!({ "name": "  tran van b  " }),
    )
    .await;
    assert_eq!(deletable.0, StatusCode::CREATED, "{deletable:?}");
    assert_eq!(deletable.1["data"]["name"], "TRAN VAN B");
    let deletable_id = deletable.1["data"]["id"].as_i64().expect("deletable id");
    let deleted = send_json(
        &f.app,
        &f.admin_token,
        "DELETE",
        &format!("/api/v1/welders/{deletable_id}"),
        json!({ "version": 1 }),
    )
    .await;
    assert_eq!(deleted.0, StatusCode::NO_CONTENT, "{deleted:?}");
    assert!(deleted.1.as_object().is_some_and(|map| map.is_empty()));
    assert_eq!(audit_count(pool, "welder", "delete").await, 1);
    // The Rust read surface carries the roster LIST only (the .NET single-row
    // GET is a separate read-parity step), so the soft delete is verified on
    // the row itself: marked, not erased.
    let deleted_at: Option<Value> =
        db::query_scalar("SELECT to_jsonb(deleted_at) FROM welder WHERE id = $1")
            .bind(deletable_id)
            .fetch_one(pool)
            .await
            .expect("read deleted welder");
    assert!(deleted_at.is_some(), "the delete stays soft");

    // The audit trail carries the exact create/update/delete actions of the
    // writes above — each stored beside its change, org-scoped by the row it
    // describes (welder carries no project, so project_id is None), and the
    // OTHER org's create is its own row, never mixed into this org's story.
    let rows = audit_rows(pool, "welder").await;
    assert_eq!(
        rows,
        vec![
            ("create".into(), None, Some(f.admin_id)),
            ("update".into(), None, Some(f.admin_id)),
            ("create".into(), None, Some(f.outsider_id)),
            ("create".into(), None, Some(f.admin_id)),
            ("delete".into(), None, Some(f.admin_id)),
        ],
        "{rows:?}"
    );
    Ok(())
}

async fn project_id_of(pool: &PgPool, code: &str) -> i64 {
    db::query_scalar::<_, i64>("SELECT id FROM project WHERE code = $1")
        .bind(code)
        .fetch_one(pool)
        .await
        .expect("read project id")
}

// ---------------------------------------------------------- certificates

async fn verify_certificates(pool: &PgPool, f: &Fixture) -> Result<(), String> {
    // A certificate hangs under its welder — POST /api/v1/welders/{id}/certificates
    // is the only certificate POST, and the desktop outbox queues that path.
    // The policy fills Valid Until (test + 180 days) with a warning, the
    // issuing body's prefix suggests the printed expiry with another warning,
    // and the origin defaults to New Qualified.
    let key = uuid::Uuid::new_v4().to_string();
    let welder_id = db::query_scalar::<_, i64>(
        "SELECT id FROM welder WHERE name = 'DANG TUYET VOI' AND deleted_at IS NULL",
    )
    .fetch_one(pool)
    .await
    .expect("read welder id");
    let create_body = json!({
        "discipline": " DW ",
        "process": " GTAW ",
        "position": " 6G ",
        "code": " ASME IX ",
        "dateOfTest": "2020-01-15",
        "baseMetal": " P1 ",
        "issuerCertNo": " INY-CER.26.1126 "
    });
    let created = send_json_with_key(
        &f.app,
        &f.admin_token,
        "POST",
        &format!("/api/v1/welders/{welder_id}/certificates"),
        create_body.clone(),
        &key,
    )
    .await;
    assert_eq!(created.0, StatusCode::CREATED, "{created:?}");
    assert_eq!(created.1["outcome"], "Committed");
    let data = &created.1["data"];
    assert_eq!(data["welderId"], json!(welder_id));
    assert_eq!(data["discipline"], "DW");
    assert_eq!(data["process"], "GTAW");
    assert_eq!(data["position"], "6G");
    assert_eq!(data["code"], "ASME IX");
    assert_eq!(data["validUntil"], "2020-07-13");
    assert_eq!(data["origin"], "New Qualified");
    // A certificate written years ago is Expired by the derived rule — the
    // same SQL CASE the list endpoint runs.
    assert_eq!(data["status"], "Expired");
    assert_eq!(data["expiryDate"], "2023-01-15");
    let warnings = created.1["warnings"].as_array().expect("warnings array");
    assert_eq!(warnings.len(), 2, "{warnings:?}");
    let policy_warning = warnings[0].as_str().expect("warning text");
    assert!(
        policy_warning.contains("Valid Until was set to the policy value"),
        "{warnings:?}"
    );
    assert!(policy_warning.contains("180 days"));
    let expiry_warning = warnings[1].as_str().expect("warning text");
    assert!(expiry_warning.contains("Bureau Veritas"), "{warnings:?}");
    let cert_id = data["id"].as_i64().expect("cert id");
    assert_eq!(audit_count(pool, "certificate", "create").await, 1);

    // Replay of the nested route is stored and served byte-for-byte.
    let replayed = send_json_with_key(
        &f.app,
        &f.admin_token,
        "POST",
        &format!("/api/v1/welders/{welder_id}/certificates"),
        create_body,
        &key,
    )
    .await;
    assert_eq!(replayed.0, StatusCode::CREATED);
    assert!(replayed.2, "nested replay");
    assert_eq!(replayed.1, created.1, "replay preserves every body field");
    assert_eq!(audit_count(pool, "certificate", "create").await, 1);

    // The holder must exist in the CALLER's organisation — .NET answers this
    // through the 400 validation envelope, not a 404.
    let no_holder = send_json(
        &f.app,
        &f.admin_token,
        "POST",
        "/api/v1/welders/999999/certificates",
        json!({ "discipline": "DW", "process": "GTAW", "position": "6G", "code": "X", "dateOfTest": "2026-01-15" }),
    )
    .await;
    assert_eq!(no_holder.0, StatusCode::BAD_REQUEST, "{no_holder:?}");
    assert_eq!(
        no_holder.1["error"]["fieldErrors"]["welder"],
        "The certificate holder does not exist in the roster."
    );
    let missing_fields = send_json(
        &f.app,
        &f.admin_token,
        "POST",
        &format!("/api/v1/welders/{welder_id}/certificates"),
        json!({ "discipline": " ", "dateOfTest": "2026-01-15" }),
    )
    .await;
    assert_eq!(missing_fields.0, StatusCode::BAD_REQUEST);
    let fields = missing_fields.1["error"]["fieldErrors"]
        .as_object()
        .unwrap();
    for field in ["discipline", "process", "position", "code"] {
        assert!(fields.contains_key(field), "{fields:?}");
    }

    // A Pre-Qualified certificate earned elsewhere must carry its own
    // Valid Until — the 180-day policy does not reach it.
    let pre_qualified = send_json(
        &f.app,
        &f.admin_token,
        "POST",
        &format!("/api/v1/welders/{welder_id}/certificates"),
        json!({ "discipline": "DW", "process": "SMAW", "position": "3G", "code": "ISO",
                "dateOfTest": "2020-01-15", "origin": "Pre-Qualified" }),
    )
    .await;
    assert_eq!(
        pre_qualified.0,
        StatusCode::BAD_REQUEST,
        "{pre_qualified:?}"
    );
    assert_eq!(
        pre_qualified.1["error"]["fieldErrors"]["validUntil"],
        "Valid until must be a valid date in YYYY-MM-DD format."
    );

    // The issuer number is unique per organisation: a second certificate with
    // the same number is 422, with the field the form knows.
    let duplicate = send_json(
        &f.app,
        &f.admin_token,
        "POST",
        &format!("/api/v1/welders/{welder_id}/certificates"),
        json!({ "discipline": "DW", "process": "SMAW", "position": "3G", "code": "ISO",
                "dateOfTest": "2020-01-15", "validUntil": "2020-07-13",
                "issuerCertNo": " iny-cer.26.1126 " }),
    )
    .await;
    assert_eq!(
        duplicate.0,
        StatusCode::UNPROCESSABLE_ENTITY,
        "{duplicate:?}"
    );
    assert_eq!(duplicate.1["error"]["code"], "unique_violation");
    assert!(
        duplicate.1["error"]["fieldErrors"]["issuerCertNo"]
            .as_str()
            .expect("field error")
            // The server echoes the caller's own bytes (the .NET message
            // writes {request.IssuerCertNo} raw), so the lowercase body sent
            // above comes back lowercase.
            .contains("iny-cer.26.1126")
    );

    // An EDIT may not write a state the policy forbids: a Valid Until that is
    // not test + 180 days is refused on the merged row.
    let policy_breach = send_json(
        &f.app,
        &f.admin_token,
        "PATCH",
        &format!("/api/v1/certificates/{cert_id}"),
        json!({ "version": 1, "validUntil": "2020-07-20" }),
    )
    .await;
    assert_eq!(
        policy_breach.0,
        StatusCode::BAD_REQUEST,
        "{policy_breach:?}"
    );
    assert!(
        policy_breach.1["error"]["fieldErrors"]["validUntil"]
            .as_str()
            .expect("field error")
            .contains("180 days after the date of test (2020-07-13)")
    );

    // A Pre-Qualified row is NOT measured by the policy: the same date far
    // from the policy value passes once the origin says so.
    let pre = send_json(
        &f.app,
        &f.admin_token,
        "POST",
        &format!("/api/v1/welders/{welder_id}/certificates"),
        json!({ "discipline": "DW", "process": "SMAW", "position": "3G", "code": "ISO",
                "dateOfTest": "2020-01-15", "validUntil": "2033-01-15",
                "origin": "pre qualified", "issuerCertNo": "VTU-77" }),
    )
    .await;
    assert_eq!(pre.0, StatusCode::CREATED, "{pre:?}");
    assert_eq!(pre.1["data"]["origin"], "Pre-Qualified");
    assert_eq!(pre.1["data"]["validUntil"], "2033-01-15");
    // The printed-expiry SUGGESTION is not origin-dependent — .NET's
    // ResolveExpiryDate applies it whenever the request did not state an
    // expiry, and VTU is Lloyd's Register + 2y (2022-01-15). Only the
    // 180-day POLICY is origin-dependent, and this row escaped it.
    assert_eq!(pre.1["data"]["expiryDate"], "2022-01-15");
    let pre_warnings = pre.1["warnings"].as_array().unwrap();
    assert_eq!(pre_warnings.len(), 1, "{pre_warnings:?}");
    assert!(
        pre_warnings[0]
            .as_str()
            .expect("warning text")
            .contains("Lloyd's Register")
    );
    let pre_id = pre.1["data"]["id"].as_i64().expect("pre id");

    let updated = send_json(
        &f.app,
        &f.admin_token,
        "PATCH",
        &format!("/api/v1/certificates/{cert_id}"),
        json!({ "version": 1, "note": " renewed ", "baseMetal": "" }),
    )
    .await;
    assert_eq!(updated.0, StatusCode::OK, "{updated:?}");
    assert_eq!(updated.1["data"]["note"], "renewed");
    assert_eq!(updated.1["data"]["baseMetal"], Value::Null);
    assert_eq!(updated.1["data"]["version"], json!(2));
    assert_eq!(audit_count(pool, "certificate", "update").await, 1);

    let stale = send_json(
        &f.app,
        &f.admin_token,
        "PATCH",
        &format!("/api/v1/certificates/{cert_id}"),
        json!({ "version": 1, "note": "Stale" }),
    )
    .await;
    assert_eq!(stale.0, StatusCode::CONFLICT, "{stale:?}");
    assert_eq!(stale.1["error"]["conflict"]["resource"], "certificate");
    assert_eq!(stale.1["error"]["conflict"]["currentVersion"], json!(2));
    assert_eq!(stale.1["error"]["conflict"]["current"]["note"], "renewed");

    // The company fence again: an Operator writes no qualifications.
    let forbidden = send_json(
        &f.app,
        &f.editor_token,
        "POST",
        &format!("/api/v1/welders/{welder_id}/certificates"),
        json!({ "discipline": "DW", "process": "GTAW", "position": "6G", "code": "X", "dateOfTest": "2026-01-15" }),
    )
    .await;
    assert_eq!(forbidden.0, StatusCode::FORBIDDEN, "{forbidden:?}");
    assert!(
        forbidden.1["error"]["message"]
            .as_str()
            .expect("message")
            .contains("ManagePeople")
    );

    // Cross-org: the caller of another organisation sees no certificate row
    // (404) and cannot hang a certificate on a welder of this org (400, the
    // .NET validation shape).
    let outsider_patch = send_json(
        &f.app,
        &f.outsider_token,
        "PATCH",
        &format!("/api/v1/certificates/{cert_id}"),
        json!({ "version": 2, "note": "x" }),
    )
    .await;
    assert_eq!(
        outsider_patch.0,
        StatusCode::NOT_FOUND,
        "{outsider_patch:?}"
    );
    let outsider_create = send_json(
        &f.app,
        &f.outsider_token,
        "POST",
        &format!("/api/v1/welders/{welder_id}/certificates"),
        json!({ "discipline": "DW", "process": "GTAW", "position": "6G", "code": "X", "dateOfTest": "2026-01-15" }),
    )
    .await;
    assert_eq!(
        outsider_create.0,
        StatusCode::BAD_REQUEST,
        "{outsider_create:?}"
    );

    // Delete the certificate that is registered nowhere; the row that a
    // register entry points at would be refused (the entry test lives with
    // the .NET owner). Delete the Pre-Qualified row and then the first.
    let deleted_pre = send_json(
        &f.app,
        &f.admin_token,
        "DELETE",
        &format!("/api/v1/certificates/{pre_id}"),
        json!({ "version": 1 }),
    )
    .await;
    assert_eq!(deleted_pre.0, StatusCode::NO_CONTENT, "{deleted_pre:?}");
    let deleted = send_json(
        &f.app,
        &f.admin_token,
        "DELETE",
        &format!("/api/v1/certificates/{cert_id}"),
        json!({ "version": 2 }),
    )
    .await;
    assert_eq!(deleted.0, StatusCode::NO_CONTENT, "{deleted:?}");
    assert_eq!(audit_count(pool, "certificate", "delete").await, 2);
    let deleted_at: Option<Value> =
        db::query_scalar("SELECT to_jsonb(deleted_at) FROM certificate WHERE id = $1")
            .bind(cert_id)
            .fetch_one(pool)
            .await
            .expect("read deleted certificate");
    assert!(deleted_at.is_some(), "the delete stays soft");
    Ok(())
}

// -------------------------------------------------------------- drawings

async fn verify_drawings(pool: &PgPool, f: &Fixture) -> Result<(), String> {
    let path = format!("/api/v1/projects/{}/drawings", f.project_code);

    // The fence in the .NET order: membership first (403), then the finer
    // permission (403), the org (404).
    let outsider = send_json(
        &f.app,
        &f.outsider_token,
        "POST",
        &path,
        json!({ "number": "D-9" }),
    )
    .await;
    assert_eq!(outsider.0, StatusCode::NOT_FOUND, "{outsider:?}");
    let nonmember = send_json(
        &f.app,
        &f.nonmember_token,
        "POST",
        &path,
        json!({ "number": "D-9" }),
    )
    .await;
    assert_eq!(nonmember.0, StatusCode::FORBIDDEN, "{nonmember:?}");
    assert_eq!(
        nonmember.1["error"]["message"],
        "You have not been granted access to project 'REG'. Ask an administrator."
    );
    let limited = send_json(
        &f.app,
        &f.member_limited_token,
        "POST",
        &path,
        json!({ "number": "D-9" }),
    )
    .await;
    assert_eq!(limited.0, StatusCode::FORBIDDEN, "{limited:?}");
    assert!(
        limited.1["error"]["message"]
            .as_str()
            .expect("message")
            .contains("drawing.edit"),
        "{limited:?}"
    );

    // An extra key the project's Drawing field set never defined is refused,
    // exactly like the material pilot's rule but for the Drawing block.
    let bad_extra = send_json(
        &f.app,
        &f.editor_token,
        "POST",
        &path,
        json!({ "number": " D-1 ", "revision": " A ", "extra": { "area": "A1", "bogus": 1 } }),
    )
    .await;
    assert_eq!(bad_extra.0, StatusCode::BAD_REQUEST, "{bad_extra:?}");
    assert_eq!(
        bad_extra.1["error"]["fieldErrors"]["extra.bogus"],
        "'bogus' is not a column this project has defined."
    );

    // Create, trimmed, with the typed extra preserved and the audit entry
    // written in the same transaction.
    let key = uuid::Uuid::new_v4().to_string();
    let create_body = json!({
        "number": " D-1 ",
        "revision": " A ",
        "title": " First sheet ",
        "discipline": " Struct ",
        "issueDate": "2026-01-31",
        "receivedDate": "2026-02-01",
        "extra": { "area": "A1" }
    });
    let created = send_json_with_key(
        &f.app,
        &f.editor_token,
        "POST",
        &path,
        create_body.clone(),
        &key,
    )
    .await;
    assert_eq!(created.0, StatusCode::CREATED, "{created:?}");
    assert_eq!(created.1["data"]["number"], "D-1");
    assert_eq!(created.1["data"]["revision"], "A");
    assert_eq!(created.1["data"]["status"], "Current");
    assert_eq!(created.1["data"]["issueDate"], "2026-01-31");
    assert_eq!(created.1["data"]["extra"]["area"], "A1");
    assert_eq!(created.1["data"]["version"], json!(1));
    let drawing_id = created.1["data"]["id"].as_i64().expect("drawing id");
    assert_eq!(audit_count(pool, "drawing", "create").await, 1);

    // Replay, byte for byte.
    let replayed =
        send_json_with_key(&f.app, &f.editor_token, "POST", &path, create_body, &key).await;
    assert_eq!(replayed.0, StatusCode::CREATED);
    assert!(replayed.2, "drawing replay");
    assert_eq!(replayed.1, created.1, "replay preserves every body field");
    assert_eq!(audit_count(pool, "drawing", "create").await, 1);

    // The natural key (project, number, revision) refuses a duplicate with 422.
    let duplicate = send_json(
        &f.app,
        &f.editor_token,
        "POST",
        &path,
        json!({ "number": " d-1 ", "revision": "a" }),
    )
    .await;
    assert_eq!(
        duplicate.0,
        StatusCode::UNPROCESSABLE_ENTITY,
        "{duplicate:?}"
    );
    assert_eq!(duplicate.1["error"]["code"], "unique_violation");
    assert!(
        duplicate.1["error"]["fieldErrors"]["number"]
            .as_str()
            .expect("field error")
            .contains("idx_drawing_number_rev")
    );

    // An unknown status is a field refusal, before any row is written.
    let bad_status = send_json(
        &f.app,
        &f.editor_token,
        "POST",
        &path,
        json!({ "number": "D-2", "status": "Archive" }),
    )
    .await;
    assert_eq!(bad_status.0, StatusCode::BAD_REQUEST, "{bad_status:?}");
    assert!(
        bad_status.1["error"]["fieldErrors"]["status"]
            .as_str()
            .expect("field error")
            .starts_with("Status must be one of: Current, Superseded")
    );

    // A revision may supersede a revision of the SAME project, and never itself.
    let superseded = send_json(
        &f.app,
        &f.editor_token,
        "POST",
        &path,
        json!({ "number": "D-1", "revision": "B", "supersedesId": drawing_id }),
    )
    .await;
    assert_eq!(superseded.0, StatusCode::CREATED, "{superseded:?}");
    assert_eq!(superseded.1["data"]["supersedesId"], json!(drawing_id));
    let superseded_id = superseded.1["data"]["id"].as_i64().expect("superseding id");

    let self_supersede = send_json(
        &f.app,
        &f.editor_token,
        "PATCH",
        &format!("/api/v1/drawings/{drawing_id}"),
        json!({ "version": 1, "supersedesId": drawing_id }),
    )
    .await;
    assert_eq!(
        self_supersede.0,
        StatusCode::BAD_REQUEST,
        "{self_supersede:?}"
    );
    assert_eq!(
        self_supersede.1["error"]["fieldErrors"]["supersedesId"],
        "A revision cannot supersede itself."
    );

    // A chain that would close into a loop is refused: B already supersedes A.
    let cycle = send_json(
        &f.app,
        &f.editor_token,
        "PATCH",
        &format!("/api/v1/drawings/{drawing_id}"),
        json!({ "version": 1, "supersedesId": superseded_id }),
    )
    .await;
    assert_eq!(cycle.0, StatusCode::BAD_REQUEST, "{cycle:?}");
    assert_eq!(
        cycle.1["error"]["fieldErrors"]["supersedesId"],
        "That supersedes chain would close into a loop."
    );

    let updated = send_json(
        &f.app,
        &f.editor_token,
        "PATCH",
        &format!("/api/v1/drawings/{drawing_id}"),
        json!({ "version": 1, "title": " Renamed sheet ", "extra": {} }),
    )
    .await;
    assert_eq!(updated.0, StatusCode::OK, "{updated:?}");
    assert_eq!(updated.1["data"]["title"], "Renamed sheet");
    assert_eq!(updated.1["data"]["issueDate"], "2026-01-31");
    assert_eq!(updated.1["data"]["receivedDate"], "2026-02-01");
    // A present-empty extra object clears the custom values.
    assert_eq!(updated.1["data"]["extra"], Value::Null);
    assert_eq!(updated.1["data"]["number"], "D-1");
    assert_eq!(updated.1["data"]["version"], json!(2));
    assert_eq!(audit_count(pool, "drawing", "update").await, 1);

    let stale = send_json(
        &f.app,
        &f.editor_token,
        "PATCH",
        &format!("/api/v1/drawings/{drawing_id}"),
        json!({ "version": 1, "title": "Stale" }),
    )
    .await;
    assert_eq!(stale.0, StatusCode::CONFLICT, "{stale:?}");
    assert_eq!(stale.1["error"]["conflict"]["resource"], "drawing");
    assert_eq!(stale.1["error"]["conflict"]["currentVersion"], json!(2));
    assert_eq!(
        stale.1["error"]["conflict"]["changedBy"]["displayName"],
        "Editor"
    );

    // The id-addressed PATCH resolves the row's project under the CALLER's org:
    // for the outsider the project does not exist, so the drawing is a 404.
    let cross_org = send_json(
        &f.app,
        &f.outsider_token,
        "PATCH",
        &format!("/api/v1/drawings/{drawing_id}"),
        json!({ "version": 2, "title": "x" }),
    )
    .await;
    assert_eq!(cross_org.0, StatusCode::NOT_FOUND, "{cross_org:?}");

    // And the finer permission is loaded by the handler itself for the
    // id-addressed route (the path names a row, not a project).
    let limited_patch = send_json(
        &f.app,
        &f.member_limited_token,
        "PATCH",
        &format!("/api/v1/drawings/{drawing_id}"),
        json!({ "version": 2, "title": "x" }),
    )
    .await;
    assert_eq!(limited_patch.0, StatusCode::FORBIDDEN, "{limited_patch:?}");
    assert!(
        limited_patch.1["error"]["message"]
            .as_str()
            .expect("message")
            .contains("drawing.edit")
    );

    let cleared = send_json(
        &f.app,
        &f.editor_token,
        "PATCH",
        &format!("/api/v1/drawings/{drawing_id}"),
        json!({"version": 2, "issueDate": null, "receivedDate": null}),
    )
    .await;
    assert_eq!(cleared.0, StatusCode::OK, "{cleared:?}");
    assert_eq!(cleared.1["data"]["issueDate"], Value::Null);
    assert_eq!(cleared.1["data"]["receivedDate"], Value::Null);
    assert_eq!(cleared.1["data"]["version"], json!(3));

    let deleted = send_json(
        &f.app,
        &f.editor_token,
        "DELETE",
        &format!("/api/v1/drawings/{drawing_id}"),
        json!({ "version": 3 }),
    )
    .await;
    assert_eq!(deleted.0, StatusCode::NO_CONTENT, "{deleted:?}");
    assert_eq!(audit_count(pool, "drawing", "delete").await, 1);

    // The drawing audit rows are project-scoped: the org comes from the
    // project in the SAME statement that wrote the row. The flow above wrote
    // two creates (D-1 A, D-1 B), two updates and one soft delete.
    let rows = audit_rows(pool, "drawing").await;
    let reg = project_id_of(pool, f.project_code).await;
    assert_eq!(rows.len(), 5, "{rows:?}");
    assert_eq!(rows[0].0, "create");
    assert_eq!(rows[1].0, "create");
    assert_eq!(rows[2].0, "update");
    assert_eq!(rows[3].0, "update");
    assert_eq!(rows[4].0, "delete");
    for (_action, project_id, _actor) in &rows {
        assert_eq!(project_id, &Some(reg));
    }
    let detached = send_json(
        &f.app,
        &f.editor_token,
        "PATCH",
        &format!("/api/v1/drawings/{superseded_id}"),
        json!({"version": 1, "supersedesId": null}),
    )
    .await;
    assert_eq!(detached.0, StatusCode::OK, "{detached:?}");
    assert_eq!(detached.1["data"]["supersedesId"], Value::Null);
    Ok(())
}

// -------------------------------------------------------------- projects

async fn verify_projects(pool: &PgPool, f: &Fixture) -> Result<(), String> {
    // Creating a project is the Admin's alone.
    let forbidden = send_json(
        &f.app,
        &f.editor_token,
        "POST",
        "/api/v1/projects",
        json!({ "code": "W-RUST" }),
    )
    .await;
    assert_eq!(forbidden.0, StatusCode::FORBIDDEN, "{forbidden:?}");
    assert_eq!(
        forbidden.1["error"]["message"],
        "Your role (Operator) may not manage projects. Ask an administrator."
    );

    // Field rules through the same 400 envelope.
    let bad = send_json(
        &f.app,
        &f.admin_token,
        "POST",
        "/api/v1/projects",
        json!({ "code": "   ", "idWidth": 14, "certNoWidth": 0 }),
    )
    .await;
    assert_eq!(bad.0, StatusCode::BAD_REQUEST, "{bad:?}");
    let fields = bad.1["error"]["fieldErrors"].as_object().unwrap();
    assert_eq!(fields["code"], "Code is required.");
    assert_eq!(
        fields["idWidth"],
        "The id width must be between 1 and 12 digits."
    );
    assert_eq!(
        fields["certNoWidth"],
        "The certificate number width must be between 1 and 12 digits."
    );

    // Create: the creator becomes the project's manager via the STABLE role
    // key, and no audit row is written (the .NET repository records none).
    let key = uuid::Uuid::new_v4().to_string();
    let create_body = json!({
        "code": " w-rust ",
        "name": " Weld Rust ",
        "client": " Client ",
        "location": " HCM ",
        "site": " Nha be ",
        "idPrefix": " W ",
        "idWidth": 5,
        "certNoPrefix": " C ",
        "certNoWidth": 6
    });
    let created = send_json_with_key(
        &f.app,
        &f.admin_token,
        "POST",
        "/api/v1/projects",
        create_body.clone(),
        &key,
    )
    .await;
    assert_eq!(created.0, StatusCode::CREATED, "{created:?}");
    assert_eq!(created.1["data"]["code"], "w-rust");
    assert_eq!(created.1["data"]["name"], "Weld Rust");
    assert_eq!(created.1["data"]["idPrefix"], "W");
    assert_eq!(created.1["data"]["idWidth"], json!(5));
    assert_eq!(created.1["data"]["certNoPrefix"], "C");
    assert_eq!(created.1["data"]["certNoWidth"], json!(6));
    assert_eq!(created.1["data"]["version"], json!(1));
    assert_eq!(audit_count(pool, "project", "create").await, 0);
    let project_id = created.1["data"]["id"].as_i64().expect("project id");

    let membership: Option<i64> = db::query_scalar(
        "SELECT role_id FROM project_member WHERE user_id = (SELECT id FROM app_user WHERE username = 'admin')
         AND project_id = $1",
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .expect("read membership");
    let role_key: Option<String> = match membership {
        Some(role_id) => db::query_scalar("SELECT key FROM app_role WHERE id = $1")
            .bind(role_id)
            .fetch_optional(pool)
            .await
            .expect("read role key"),
        None => None,
    };
    assert_eq!(
        role_key.as_deref(),
        Some("project-manager"),
        "the creator manages the project"
    );

    // The two Operators need membership in THIS project before the test can
    // distinguish "not a member" (403 membership) from "no project.edit"
    // (403 permission). Their fixture roles are reused, not copied.
    for (username, role) in [("editor", "register-editor"), ("limited", "limited-viewer")] {
        let user_id: i64 = db::query_scalar("SELECT id FROM app_user WHERE username = $1")
            .bind(username)
            .fetch_one(pool)
            .await
            .expect("find operator");
        let role_id: i64 = db::query_scalar("SELECT id FROM app_role WHERE key = $1")
            .bind(role)
            .fetch_one(pool)
            .await
            .expect("find operator role");
        db::query(
            "INSERT INTO project_member(org_id, user_id, project_id, role_id)
             SELECT org_id, $1, $2, $3 FROM project WHERE id = $2",
        )
        .bind(user_id)
        .bind(project_id)
        .bind(role_id)
        .execute(pool)
        .await
        .expect("grant operator membership in the new project");
    }

    // Replay.
    let replayed = send_json_with_key(
        &f.app,
        &f.admin_token,
        "POST",
        "/api/v1/projects",
        create_body,
        &key,
    )
    .await;
    assert_eq!(replayed.0, StatusCode::CREATED);
    assert!(replayed.2, "project replay");
    assert_eq!(replayed.1, created.1, "replay preserves every body field");

    // The code is unique among live rows and citext — the trimmed lowercase
    // body still collides, as 422, never 409.
    let duplicate = send_json(
        &f.app,
        &f.admin_token,
        "POST",
        "/api/v1/projects",
        json!({ "code": " W-RUST " }),
    )
    .await;
    assert_eq!(
        duplicate.0,
        StatusCode::UNPROCESSABLE_ENTITY,
        "{duplicate:?}"
    );
    assert_eq!(duplicate.1["error"]["code"], "unique_violation");
    assert!(
        duplicate.1["error"]["fieldErrors"]["code"]
            .as_str()
            .expect("field error")
            .contains("idx_project_code")
    );

    // PATCH: membership (403) then project.edit (403) then the write.
    let nonmember = send_json(
        &f.app,
        &f.nonmember_token,
        "PATCH",
        "/api/v1/projects/w-rust",
        json!({ "version": 1, "name": "x" }),
    )
    .await;
    assert_eq!(nonmember.0, StatusCode::FORBIDDEN, "{nonmember:?}");
    let limited = send_json(
        &f.app,
        &f.member_limited_token,
        "PATCH",
        "/api/v1/projects/w-rust",
        json!({ "version": 1, "name": "x" }),
    )
    .await;
    assert_eq!(limited.0, StatusCode::FORBIDDEN, "{limited:?}");
    assert!(
        limited.1["error"]["message"]
            .as_str()
            .expect("message")
            .contains("project.edit"),
        "{limited:?}"
    );

    // The per-project fine gate: the editor's role carries project.edit, so a
    // member who is not an Admin may edit THIS project.
    let editor_update = send_json(
        &f.app,
        &f.editor_token,
        "PATCH",
        "/api/v1/projects/w-rust",
        json!({ "version": 1, "location": " Dong nai " }),
    )
    .await;
    assert_eq!(editor_update.0, StatusCode::OK, "{editor_update:?}");
    assert_eq!(editor_update.1["data"]["location"], "Dong nai");
    assert_eq!(editor_update.1["data"]["version"], json!(2));
    assert_eq!(audit_count(pool, "project", "update").await, 0);

    let stale = send_json(
        &f.app,
        &f.admin_token,
        "PATCH",
        "/api/v1/projects/w-rust",
        json!({ "version": 1, "name": "Stale" }),
    )
    .await;
    assert_eq!(stale.0, StatusCode::CONFLICT, "{stale:?}");
    assert_eq!(stale.1["error"]["conflict"]["resource"], "project");
    assert_eq!(stale.1["error"]["conflict"]["currentVersion"], json!(2));
    assert_eq!(
        stale.1["error"]["conflict"]["current"]["location"],
        "Dong nai"
    );

    // The org fence: the outsider's org does not hold the code.
    let cross_org = send_json(
        &f.app,
        &f.outsider_token,
        "PATCH",
        "/api/v1/projects/w-rust",
        json!({ "version": 2, "name": "x" }),
    )
    .await;
    assert_eq!(cross_org.0, StatusCode::NOT_FOUND, "{cross_org:?}");
    let missing = send_json(
        &f.app,
        &f.admin_token,
        "PATCH",
        "/api/v1/projects/no-such-code",
        json!({ "version": 1, "name": "x" }),
    )
    .await;
    assert_eq!(missing.0, StatusCode::NOT_FOUND, "{missing:?}");
    Ok(())
}
