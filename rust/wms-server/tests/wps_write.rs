//! HTTP/database tests for the WPS register writes.
//!
//! <para>Creates an isolated PostgreSQL database, applies the repository's real
//! migrations, exercises the real auth/idempotency middleware, and drops the
//! database after both success and failure. Set `WMS_TEST_CONNECTION`; the role
//! needs CREATEDB. The supplied database itself is never mutated.</para>

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Method, Request as HttpRequest, StatusCode};
use futures_util::FutureExt;
use serde_json::{Value, json};
use std::time::{SystemTime, UNIX_EPOCH};
use tower::util::ServiceExt;
use wms_server::auth::Sessions;
use wms_server::config::Config;
use wms_server::db::{self, PgPool};
use wms_server::routes;

const PASSWORD: &str = "Wps-test-password-1!A";

fn config(database_url: &str) -> Config {
    Config {
        database_url: database_url.into(),
        bind: "127.0.0.1:0".into(),
        migrations_dir: "db/migrations".into(),
        enable_writes: true,
    }
}

async fn request(
    app: &Router,
    token: Option<&str>,
    method: Method,
    path: &str,
    body: Value,
) -> (StatusCode, Value) {
    let mut builder = HttpRequest::builder()
        .method(method)
        .uri(path)
        .header("content-type", "application/json");
    if let Some(token) = token {
        builder = builder.header("authorization", format!("Bearer {token}"));
    }
    let request = builder
        .body(Body::from(serde_json::to_vec(&body).expect("JSON request")))
        .expect("request");
    let response = app.clone().oneshot(request).await.expect("response");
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

async fn send(
    app: &Router,
    token: &str,
    method: Method,
    path: &str,
    body: Value,
) -> (StatusCode, Value) {
    let builder = HttpRequest::builder()
        .method(method)
        .uri(path)
        .header("content-type", "application/json")
        .header("idempotency-key", uuid::Uuid::new_v4().to_string())
        .header("authorization", format!("Bearer {token}"));
    let request = builder
        .body(Body::from(serde_json::to_vec(&body).expect("JSON request")))
        .expect("request");
    let response = app.clone().oneshot(request).await.expect("response");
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

async fn upload(
    app: &Router,
    token: &str,
    path: &str,
    file_name: &str,
    bytes: &[u8],
    key: &str,
) -> (StatusCode, Value) {
    let boundary = "wps-test-boundary";
    let mut body = Vec::new();
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{file_name}\"\r\nContent-Type: application/pdf\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(bytes);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    let request = HttpRequest::builder()
        .method(Method::POST)
        .uri(path)
        .header(
            "content-type",
            format!("multipart/form-data; boundary={boundary}"),
        )
        .header("idempotency-key", key)
        .header("authorization", format!("Bearer {token}"))
        .body(Body::from(body))
        .expect("request");
    let response = app.clone().oneshot(request).await.expect("response");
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

async fn get_bytes(app: &Router, token: &str, path: &str) -> (StatusCode, Vec<u8>) {
    let request = HttpRequest::builder()
        .method(Method::GET)
        .uri(path)
        .header("authorization", format!("Bearer {token}"))
        .body(Body::empty())
        .expect("request");
    let response = app.clone().oneshot(request).await.expect("response");
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 2 * 1024 * 1024)
        .await
        .expect("response body");
    (status, bytes.to_vec())
}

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
            "wms_wps_test_{}_{}",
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
async fn wps_register_writes_follow_the_lifecycle_and_the_permissions() {
    let Some((url, database, pool)) = scratch().await else {
        eprintln!("skip: WMS_TEST_CONNECTION is not set");
        return;
    };
    let migrations = scratch_migrations();
    let result = std::panic::AssertUnwindSafe(async {
        wms_server::migrations::apply(&pool, &migrations)
            .await
            .expect("apply real migrations");
        verify_wps_contract(&pool, &url)
            .await
            .expect("WPS contract");
        Ok::<(), ()>(())
    })
    .catch_unwind()
    .await;
    drop(pool);
    database.cleanup().await;
    let _ = result.expect("WPS contract");
}

struct Fixture {
    project_id: i64,
    editor: String,
    approver_only: String,
    drafter_only: String,
}

async fn insert_user(pool: &PgPool, org_id: i64, username: &str, password: &str) -> i64 {
    db::query_scalar::<_, i64>(
        "INSERT INTO app_user(org_id, username, display_name, role, password_hash)
         VALUES ($1, $2, $2, 'Operator', $3) RETURNING id",
    )
    .bind(org_id)
    .bind(username)
    .bind(wms_server::security::hash_password(password, 1_000))
    .fetch_one(pool)
    .await
    .expect("insert test user")
}

async fn insert_role(pool: &PgPool, key: &str, permissions: &[&str]) -> i64 {
    let role_id: i64 =
        db::query_scalar("INSERT INTO app_role(key, name) VALUES ($1, $1) RETURNING id")
            .bind(key)
            .fetch_one(pool)
            .await
            .expect("insert role");
    for permission in permissions {
        db::query("INSERT INTO app_role_permission(role_id, permission_key) VALUES ($1, $2)")
            .bind(role_id)
            .bind(permission)
            .execute(pool)
            .await
            .expect("grant permission");
    }
    role_id
}

async fn seed(pool: &PgPool) -> Fixture {
    let suffix = uuid::Uuid::new_v4().simple().to_string();
    let org_id: i64 =
        db::query_scalar("INSERT INTO org(code, name) VALUES ($1, 'WPS test org') RETURNING id")
            .bind(format!("WPSO-{suffix}"))
            .fetch_one(pool)
            .await
            .expect("insert organisation");
    let project_id: i64 = db::query_scalar(
        "INSERT INTO project(org_id, code, name, client, location, site,
                             id_prefix, id_width, cert_no_prefix, cert_no_width)
         VALUES ($1, $2, $2, 'Client', 'Location', 'Site', 'J', 4, 'C', 5) RETURNING id",
    )
    .bind(org_id)
    .bind(format!("WPSP-{suffix}"))
    .fetch_one(pool)
    .await
    .expect("insert project");

    let editor_role = insert_role(
        pool,
        &format!("wps-editor-{suffix}"),
        &["project.view", "wps.view", "wps.edit", "quality.approve"],
    )
    .await;
    // Can approve but not edit: exactly the QC shape before the seed change.
    let approver_role = insert_role(
        pool,
        &format!("wps-approver-{suffix}"),
        &["project.view", "wps.view", "quality.approve"],
    )
    .await;
    // Can edit but not approve: the engineer shape.
    let drafter_role = insert_role(
        pool,
        &format!("wps-drafter-{suffix}"),
        &["project.view", "wps.view", "wps.edit"],
    )
    .await;

    let mut tokens = Vec::new();
    for (role_id, label) in [
        (editor_role, "editor"),
        (approver_role, "approver"),
        (drafter_role, "drafter"),
    ] {
        let username = format!("wps-{label}-{suffix}");
        let user_id = insert_user(pool, org_id, &username, PASSWORD).await;
        db::query(
            "INSERT INTO project_member(org_id, user_id, project_id, role_id)
             VALUES ($1, $2, $3, $4)",
        )
        .bind(org_id)
        .bind(user_id)
        .bind(project_id)
        .bind(role_id)
        .execute(pool)
        .await
        .expect("grant project membership");
        let session = Sessions::new(pool)
            .sign_in(&username, PASSWORD, None)
            .await
            .expect("sign in");
        tokens.push(session.access_token);
    }

    Fixture {
        project_id,
        editor: tokens[0].clone(),
        approver_only: tokens[1].clone(),
        drafter_only: tokens[2].clone(),
    }
}

async fn verify_wps_contract(pool: &PgPool, database_url: &str) -> Result<(), String> {
    // The migration must have handed QC the edit right the user asked for.
    let qc_grants: i64 = db::query_scalar(
        "SELECT count(*) FROM app_role_permission rp
         JOIN app_role r ON r.id = rp.role_id
         WHERE r.key = 'qc' AND rp.permission_key = 'wps.edit'",
    )
    .fetch_one(pool)
    .await
    .map_err(|error| error.to_string())?;
    assert_eq!(qc_grants, 1, "QC keeps the edit grant from migration 0040");

    let fixture = seed(pool).await;
    let app = routes::router(wms_server::AppState::new(
        pool.clone(),
        config(database_url),
    ));
    let code = db::query_scalar::<_, String>("SELECT code FROM project WHERE id = $1")
        .bind(fixture.project_id)
        .fetch_one(pool)
        .await
        .map_err(|error| error.to_string())?;
    let base = format!("/api/v1/projects/{code}/wps");

    // A draft-only role cannot approve, and the approve-only role cannot edit.
    let (status, _) = send(
        &app,
        &fixture.drafter_only,
        Method::POST,
        &base,
        json!({
            "wpsNo": "P-WPS-001",
            "subcontractor": "SUPPLYBASE",
        }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    // The same number twice is a 422, never a 409 (409 is about versions).
    let (status, _) = send(
        &app,
        &fixture.editor,
        Method::POST,
        &base,
        json!({
            "wpsNo": "P-WPS-001",
        }),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    // The approver-only role may not create.
    let (status, _) = send(
        &app,
        &fixture.approver_only,
        Method::POST,
        &base,
        json!({
            "wpsNo": "P-WPS-002",
        }),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (status, list) =
        request(&app, Some(&fixture.editor), Method::GET, &base, Value::Null).await;
    assert_eq!(status, StatusCode::OK);
    let document_id = list["items"][0]["id"].as_i64().expect("document id");
    assert_eq!(list["items"][0]["subcontractor"], "SUPPLYBASE");

    // A first revision: the process is normalised on the way in.
    let (status, created) = send(
        &app,
        &fixture.editor,
        Method::POST,
        &format!("/api/v1/wps/{document_id}/revisions"),
        json!({
            "revision": "A",
            "title": "Root and fill",
            "process": "gtaw / fcaw",
            "discipline": "Structural",
            "issuedDate": "2026-01-10",
            "approvalDate": "2026-01-12",
        }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let revision_a = created["data"]["revisions"][0].clone();
    let revision_a_id = revision_a["id"].as_i64().expect("revision id");
    assert_eq!(revision_a["process"], "GTAW/FCAW");
    assert_eq!(revision_a["status"], "Draft");

    // The drafter cannot approve; the approver can, without editing.
    let approve_path = format!("/api/v1/wps/revisions/{revision_a_id}:approve");
    let (status, _) = send(
        &app,
        &fixture.drafter_only,
        Method::POST,
        &approve_path,
        json!({ "version": revision_a["version"] }),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (status, approved) = send(
        &app,
        &fixture.approver_only,
        Method::POST,
        &approve_path,
        json!({ "version": revision_a["version"] }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let revision_a = approved["data"]["revisions"][0].clone();
    assert_eq!(revision_a["status"], "Approved");

    // An approved document is immutable in place.
    let (status, _) = send(
        &app,
        &fixture.editor,
        Method::PATCH,
        &format!("/api/v1/wps/revisions/{revision_a_id}"),
        json!({ "version": revision_a["version"], "title": "Edited in place" }),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    // A stale head version is the 409.
    let (status, _) = send(
        &app,
        &fixture.editor,
        Method::PATCH,
        &format!("/api/v1/wps/{document_id}"),
        json!({ "version": 999, "subcontractor": "OTHER" }),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);

    // Revision B approved: A is demoted to Obsolete in the same transaction.
    let (status, created_b) = send(
        &app,
        &fixture.editor,
        Method::POST,
        &format!("/api/v1/wps/{document_id}/revisions"),
        json!({
            "revision": "B",
            "title": "Second issue",
            "cloneFromRevisionId": revision_a_id,
        }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let revision_b = created_b["data"]["revisions"]
        .as_array()
        .expect("revisions")
        .iter()
        .find(|row| row["revision"] == "B")
        .expect("revision B")
        .clone();
    assert_eq!(revision_b["process"], "GTAW/FCAW", "clone copies fields");

    let (status, approved_b) = send(
        &app,
        &fixture.editor,
        Method::POST,
        &format!("/api/v1/wps/revisions/{}:approve", revision_b["id"]),
        json!({ "version": revision_b["version"] }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let revisions = approved_b["data"]["revisions"]
        .as_array()
        .expect("revisions");
    let a_now = revisions
        .iter()
        .find(|row| row["id"].as_i64() == Some(revision_a_id))
        .expect("revision A");
    assert_eq!(a_now["status"], "Obsolete");
    assert_eq!(
        revisions
            .iter()
            .filter(|row| row["status"] == "Approved")
            .count(),
        1,
        "exactly one approved revision survives"
    );

    // A revision used by a joint cannot be deleted.
    db::query(
        "INSERT INTO joint(project_id, weld_map_drawing_no, joint_no, wps_revision_id)
         VALUES ($1, 'D-1', 'J-1', $2)",
    )
    .bind(fixture.project_id)
    .bind(revision_a_id)
    .execute(pool)
    .await
    .map_err(|error| error.to_string())?;
    let (status, _) = send(
        &app,
        &fixture.editor,
        Method::DELETE,
        &format!("/api/v1/wps/revisions/{revision_a_id}"),
        json!({ "version": a_now["version"] }),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    // A Draft with no references can be deleted.
    let (status, created_c) = send(
        &app,
        &fixture.editor,
        Method::POST,
        &format!("/api/v1/wps/{document_id}/revisions"),
        json!({ "revision": "C", "title": "Throwaway" }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let revision_c = created_c["data"]["revisions"]
        .as_array()
        .expect("revisions")
        .iter()
        .find(|row| row["revision"] == "C")
        .expect("revision C")
        .clone();
    let (status, _) = send(
        &app,
        &fixture.editor,
        Method::DELETE,
        &format!("/api/v1/wps/revisions/{}", revision_c["id"]),
        json!({ "version": revision_c["version"] }),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // ---- P5: the joint link ------------------------------------------------
    // A joint whose weld-map WPS number matched nothing waits in the review
    // queue with the raw text the file carried.
    db::query(
        "INSERT INTO joint(project_id, weld_map_drawing_no, joint_no, wps_no_raw, wps_needs_review)
         VALUES ($1, 'D-2', 'J-2', 'RAW-WPS', true)",
    )
    .bind(fixture.project_id)
    .execute(pool)
    .await
    .map_err(|error| error.to_string())?;

    let review_path = format!("/api/v1/projects/{code}/wps-review");
    let (status, queue) = request(
        &app,
        Some(&fixture.editor),
        Method::GET,
        &review_path,
        Value::Null,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let groups = queue.as_array().expect("groups");
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0]["wpsNoRaw"], "RAW-WPS");
    assert_eq!(groups[0]["jointCount"], 1);

    // An Obsolete revision is not a valid target: work must cite an approved
    // document.
    let (status, _) = send(
        &app,
        &fixture.editor,
        Method::POST,
        &format!("/api/v1/projects/{code}/wps-review:resolve"),
        json!({ "wpsNoRaw": "RAW-WPS", "revisionId": revision_a_id }),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    let revision_b = approved_b["data"]["revisions"]
        .as_array()
        .expect("revisions")
        .iter()
        .find(|row| row["revision"] == "B")
        .expect("revision B")
        .clone();
    let (status, resolved) = send(
        &app,
        &fixture.editor,
        Method::POST,
        &format!("/api/v1/projects/{code}/wps-review:resolve"),
        json!({ "wpsNoRaw": "RAW-WPS", "revisionId": revision_b["id"] }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "resolve body: {resolved}");
    assert_eq!(resolved["data"]["updated"], 1);

    let (_, queue) = request(
        &app,
        Some(&fixture.editor),
        Method::GET,
        &review_path,
        Value::Null,
    )
    .await;
    assert_eq!(queue.as_array().expect("groups").len(), 0);

    // Where-used names both joints and the status of the revision each cites.
    let (status, usage) = request(
        &app,
        Some(&fixture.editor),
        Method::GET,
        &format!("/api/v1/wps/{document_id}/usage"),
        Value::Null,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let usage = usage.as_array().expect("usage");
    assert_eq!(usage.len(), 2);
    assert!(
        usage
            .iter()
            .any(|row| { row["jointNo"] == "J-1" && row["revisionStatus"] == "Obsolete" })
    );
    assert!(
        usage
            .iter()
            .any(|row| { row["jointNo"] == "J-2" && row["revisionStatus"] == "Approved" })
    );

    // ---- P3: file bytes round-trip through the content-addressed store ----
    let root =
        std::env::temp_dir().join(format!("wms-wps-files-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&root).map_err(|error| error.to_string())?;
    // SAFETY: this test binary runs a single test, so no other thread reads the
    // environment while it is changed.
    unsafe { std::env::set_var("WMS_FILE_ROOT", &root) };

    let revision_b_id = revision_b["id"].as_i64().expect("revision B id");
    let pdf = b"%PDF-1.4 WPS file".to_vec();
    let (status, with_file) = upload(
        &app,
        &fixture.editor,
        &format!("/api/v1/wps/revisions/{revision_b_id}/files?kind=PrimaryPdf"),
        "wps-b.pdf",
        &pdf,
        &uuid::Uuid::new_v4().to_string(),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "upload body: {with_file}");
    let file = with_file["revisions"]
        .as_array()
        .expect("revisions")
        .iter()
        .flat_map(|revision| revision["files"].as_array().cloned().unwrap_or_default())
        .find(|file| file["kind"] == "PrimaryPdf")
        .expect("the uploaded file is listed");
    let file_id = file["id"].as_i64().expect("file id");
    assert_eq!(file["sizeBytes"], pdf.len() as i64);

    let path = format!("/api/v1/wps/revisions/{revision_b_id}/files?kind=Supporting");
    let key = uuid::Uuid::new_v4().to_string();
    let initial_upload = upload(&app, &fixture.editor, &path, "appendix.pdf", &pdf, &key).await;
    let retry_upload = upload(&app, &fixture.editor, &path, "appendix.pdf", &pdf, &key).await;
    assert_eq!(initial_upload.0, StatusCode::CREATED);
    assert_eq!(initial_upload, retry_upload);
    let matching_files: i64 = db::query_scalar(
        "SELECT count(*) FROM wps_file WHERE wps_revision_id = $1 AND original_name = 'appendix.pdf'"
    ).bind(revision_b_id).fetch_one(pool).await.unwrap();
    assert_eq!(matching_files, 1);

    // One primary PDF per revision.
    let (status, _) = upload(
        &app,
        &fixture.editor,
        &format!("/api/v1/wps/revisions/{revision_b_id}/files?kind=PrimaryPdf"),
        "second.pdf",
        &pdf,
        &uuid::Uuid::new_v4().to_string(),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    let (status, served) = get_bytes(
        &app,
        &fixture.editor,
        &format!("/api/v1/wps/files/{file_id}/content"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(served, pdf);

    let (status, delete_body) = send(
        &app,
        &fixture.editor,
        Method::DELETE,
        &format!("/api/v1/wps/files/{file_id}"),
        json!({}),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "delete body: {delete_body}");
    let (status, _) = get_bytes(
        &app,
        &fixture.editor,
        &format!("/api/v1/wps/files/{file_id}/content"),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    unsafe { std::env::remove_var("WMS_FILE_ROOT") };
    std::fs::remove_dir_all(&root).ok();

    Ok(())
}
