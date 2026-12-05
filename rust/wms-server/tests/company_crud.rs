//! HTTP/database parity tests for Tasks, Notifications and Attachments.
//!
//! <para>Route inventory and DTO tests run without PostgreSQL. The CRUD test
//! creates an isolated database, applies the repository's real migrations,
//! exercises the real authentication/idempotency middleware, and drops the
//! database after both success and failure. Set `WMS_TEST_CONNECTION`; the role
//! needs CREATEDB. The supplied database itself is never mutated.</para>

use std::collections::BTreeSet;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Method, Request as HttpRequest, StatusCode};
use futures_util::FutureExt;
use serde_json::{Value, json};
use std::time::{SystemTime, UNIX_EPOCH};
use tower::util::ServiceExt;
use wms_contract::workforce::TaskDueBucket;
use wms_core::workforce::TaskDueRules;
use wms_server::auth::Sessions;
use wms_server::config::Config;
use wms_server::db::{self, PgPool};
use wms_server::routes;

fn config(database_url: &str, enable_writes: bool) -> Config {
    Config {
        database_url: database_url.into(),
        bind: "127.0.0.1:0".into(),
        migrations_dir: "db/migrations".into(),
        enable_writes,
        enable_export_logging: false,
    }
}

fn lazy_app(enable_writes: bool) -> Router {
    routes::router(wms_server::AppState::new(
        db::connect_lazy("postgres://wms:wms@127.0.0.1:55433/wms")
            .expect("lazy pool does not connect"),
        config("postgres://wms:wms@127.0.0.1:55433/wms", enable_writes),
    ))
}

async fn request(
    app: &Router,
    token: Option<&str>,
    method: Method,
    path: &str,
    body: Value,
    idempotency_key: Option<&str>,
) -> (StatusCode, Value, bool) {
    let mut builder = HttpRequest::builder()
        .method(method)
        .uri(path)
        .header("content-type", "application/json");
    if let Some(token) = token {
        builder = builder.header("authorization", format!("Bearer {token}"));
    }
    if let Some(key) = idempotency_key {
        builder = builder.header("idempotency-key", key);
    }
    let request = builder
        .body(Body::from(serde_json::to_vec(&body).expect("JSON request")))
        .expect("request");
    let response = app.clone().oneshot(request).await.expect("response");
    let status = response.status();
    let replay = response.headers().contains_key("idempotent-replay");
    let bytes = to_bytes(response.into_body(), 2 * 1024 * 1024)
        .await
        .expect("response body");
    let json = if bytes.is_empty() {
        json!({})
    } else {
        serde_json::from_slice(&bytes).expect("JSON response")
    };
    (status, json, replay)
}

async fn send(
    app: &Router,
    token: &str,
    method: Method,
    path: &str,
    body: Value,
) -> (StatusCode, Value, bool) {
    request(
        app,
        Some(token),
        method,
        path,
        body,
        Some(&uuid::Uuid::new_v4().to_string()),
    )
    .await
}

/// The published catalogue must describe the routes the router mounts.
///
/// <para>The catalogue is built from the router source at compile time, so this
/// test cannot fail because the two drifted apart — it fails when the CATALOGUE
/// stops being published, or when it publishes an operation the router does not
/// answer. The probe script (`scripts/verify-api.py`) reads this document and
/// calls every operation it names; an operation that answers 404 there is a
/// broken gate, and a broken gate is worse than no gate.</para>
///
/// <para>The URL that gets called is the PUBLIC one from the catalogue, not the
/// router's internal template: the two spell a verb action differently
/// (`{id}:release` and `{tail}`), and the public spelling is the one a client
/// uses. A route that answers 404 for the wrong verb answers 405 with an
/// `Allow` header — so 404 means the ROUTE is missing, which is the failure
/// this test exists to catch.</para>
#[tokio::test]
async fn the_published_catalogue_describes_only_routes_the_router_answers() {
    let app = lazy_app(true);
    let response = request(
        &app,
        None,
        Method::GET,
        "/openapi/v1.json",
        Value::Null,
        None,
    )
    .await;
    assert_eq!(
        response.0,
        StatusCode::OK,
        "the catalogue must be published without a token"
    );
    let document = response.1;
    let paths = document
        .get("paths")
        .and_then(Value::as_object)
        .expect("the catalogue names its paths");

    let mut checked = 0usize;
    for (path, operations) in paths {
        let Some(operations) = operations.as_object() else {
            continue;
        };
        for (verb, _operation) in operations {
            if !matches!(
                verb.as_str(),
                "get" | "post" | "put" | "patch" | "delete" | "head"
            ) {
                continue;
            }
            let concrete = path
                .replace("{code}", "TEST")
                .replace("{id}", "1")
                .replace("{tail}", "1")
                .replace("{entity}", "Material")
                .replace("{blockId}", "1")
                .replace("{periodId}", "1")
                .replace("{trainingId}", "1")
                .replace("{drawingNo}", "D1")
                .replace("{kind}", "fit-up")
                .replace("{jointNo}", "1")
                .replace("{reportKey}", "r")
                .replace("{uploadId}", "u1")
                .replace("{sha256}", "a")
                .replace("{alertKey}", "k");
            // The amendment apply route is a whole-segment tail (id:apply);
            // the generic {tail} probe needs the verb to reach the handler.
            let concrete = if path.contains("/qc/amendments/{tail}") {
                concrete.replace("/amendments/1", "/amendments/1:apply")
            } else {
                concrete
            };
            let method = match verb.as_str() {
                "get" => Method::GET,
                "post" => Method::POST,
                "put" => Method::PUT,
                "patch" => Method::PATCH,
                "delete" => Method::DELETE,
                _ => Method::HEAD,
            };
            let status = request(&app, None, method, &concrete, Value::Null, None)
                .await
                .0;
            assert_ne!(
                status,
                StatusCode::NOT_FOUND,
                "the catalogue names {verb} {path}, and the router answers it at {concrete}"
            );
            checked += 1;
        }
    }
    assert!(
        checked >= 100,
        "the catalogue names only {checked} operations"
    );
}
#[tokio::test]
async fn workforce_route_inventory_reads_are_always_mounted_and_writes_are_flagged() {
    let read_only = lazy_app(false);
    let writes = lazy_app(true);
    let reads = [
        (Method::GET, "/api/v1/tasks"),
        (Method::GET, "/api/v1/tasks/1"),
        (Method::GET, "/api/v1/notifications"),
        (Method::GET, "/api/v1/notifications/1"),
        (Method::GET, "/api/v1/attachments"),
        (Method::GET, "/api/v1/attachments/1"),
    ];
    for (method, path) in reads {
        let status = request(&read_only, None, method.clone(), path, Value::Null, None)
            .await
            .0;
        assert_eq!(
            status,
            StatusCode::UNAUTHORIZED,
            "read route: {method} {path}"
        );
    }

    let write_routes = [
        (Method::POST, "/api/v1/tasks", json!({"title":"A"})),
        (
            Method::PATCH,
            "/api/v1/tasks/1",
            json!({"version":1,"title":"B"}),
        ),
        (
            Method::POST,
            "/api/v1/tasks/1:done",
            json!({"version":1,"done":true}),
        ),
        (
            Method::POST,
            "/api/v1/tasks/1:folder",
            json!({"version":1,"folderRel":"docs/a"}),
        ),
        (Method::DELETE, "/api/v1/tasks/1", json!({"version":1})),
        (
            Method::POST,
            "/api/v1/notifications/1:acknowledge",
            json!({}),
        ),
        (
            Method::POST,
            "/api/v1/notifications/1:reschedule",
            json!({}),
        ),
        (
            Method::POST,
            "/api/v1/attachments",
            json!({"welderId":1,"blobSha256":"0123456789abcdef"}),
        ),
        (
            Method::PATCH,
            "/api/v1/attachments/1",
            json!({"version":1,"kind":"Photo"}),
        ),
        (
            Method::DELETE,
            "/api/v1/attachments/1",
            json!({"version":1}),
        ),
    ];
    for (method, path, body) in write_routes {
        let disabled = request(&read_only, None, method.clone(), path, body.clone(), None).await;
        assert_eq!(
            disabled.0,
            StatusCode::METHOD_NOT_ALLOWED,
            "write flag must hide: {method} {path}: {disabled:?}"
        );
        let enabled = request(&writes, None, method.clone(), path, body, None).await;
        assert_eq!(
            enabled.0,
            StatusCode::UNAUTHORIZED,
            "enabled write must reach auth: {method} {path}: {enabled:?}"
        );
    }
}

#[test]
fn paged_result_and_workforce_dtos_wire_all_dotnet_fields() {
    let page: wms_contract::PagedResult<Value> = serde_json::from_value(json!({
        "items": [],
        "total": 0,
        "page": 1,
        "pageSize": 200,
        "pageCount": 0,
        "hasMore": false,
        "isEmpty": true
    }))
    .expect("seven-field .NET page");
    let wire = serde_json::to_value(page).unwrap();
    assert_eq!(
        wire.as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect::<BTreeSet<_>>(),
        [
            "hasMore",
            "isEmpty",
            "items",
            "page",
            "pageCount",
            "pageSize",
            "total"
        ]
        .into_iter()
        .collect()
    );

    let task: wms_contract::workforce::TaskDto = serde_json::from_value(json!({
        "id": 1,
        "title": "Task",
        "notes": null,
        "dueDate": null,
        "status": "Open",
        "doneAt": null,
        "entityRef": null,
        "priority": "Normal",
        "folderRel": null,
        "folderCreatedAt": null,
        "dueBucket": "NoDate",
        "createdAt": "2026-11-29T00:00:00.120000Z",
        "createdBy": null,
        "updatedAt": "2026-11-29T00:00:00.120000Z",
        "updatedBy": null,
        "version": 1
    }))
    .unwrap();
    let wire = serde_json::to_value(task).unwrap();
    assert_eq!(wire["createdAt"], "2026-11-29T00:00:00.12Z");
    assert_eq!(wire["doneAt"], Value::Null);
    assert_eq!(wire["dueBucket"], "NoDate");

    let notification: wms_contract::workforce::NotificationDto = serde_json::from_value(json!({
        "id": 2,
        "welderId": null,
        "certId": 3,
        "taskId": null,
        "dueDate": null,
        "notificationType": "EXPIRY_ALERT",
        "title": "Expiring",
        "message": "Renew.",
        "sentAt": "2026-11-29T00:00:00Z",
        "dismissedAt": null,
        "rescheduledAt": null,
        "sentBy": null,
        "createdAt": "2026-11-29T00:00:00Z",
        "createdBy": null,
        "updatedAt": "2026-11-29T00:00:00Z",
        "updatedBy": null
    }))
    .unwrap();
    assert_eq!(notification.cert_id, Some(3));
    assert_eq!(notification.due_date, None);
}

#[test]
fn task_due_boundaries_are_calendar_days_not_instants() {
    let today = chrono::NaiveDate::from_ymd_opt(2026, 11, 29).unwrap();
    assert_eq!(TaskDueRules::bucket(None, today), TaskDueBucket::NoDate);
    assert_eq!(
        TaskDueRules::bucket(Some(today.pred_opt().unwrap()), today),
        TaskDueBucket::Overdue
    );
    assert_eq!(
        TaskDueRules::bucket(Some(today), today),
        TaskDueBucket::Today
    );
    assert_eq!(
        TaskDueRules::bucket(Some(today + chrono::Duration::days(7)), today),
        TaskDueBucket::Next7Days
    );
    assert_eq!(
        TaskDueRules::bucket(Some(today + chrono::Duration::days(8)), today),
        TaskDueBucket::NoDate
    );
    assert_eq!(
        TaskDueRules::bucket_text(Some("not-a-date"), "2026-11-29"),
        TaskDueBucket::Unreadable
    );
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
            "wms_workforce_test_{}_{}",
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
async fn company_workforce_crud_matches_dotnet_contract() {
    let Some((url, database, pool)) = scratch().await else {
        eprintln!("skip: WMS_TEST_CONNECTION is not set");
        return;
    };
    let migrations = scratch_migrations();
    let result = std::panic::AssertUnwindSafe(async {
        wms_server::migrations::apply(&pool, &migrations)
            .await
            .expect("apply real migrations");
        verify_workforce_contract(&pool, &url)
            .await
            .expect("workforce contract");
        Ok::<(), ()>(())
    })
    .catch_unwind()
    .await;
    drop(pool);
    database.cleanup().await;
    let _ = result.expect("workforce contract");
}

struct Fixture {
    own_org: i64,
    admin_token: String,
    operator_token: String,
    other_token: String,
    welder_id: i64,
    other_welder_id: i64,
    certificate_id: i64,
}

async fn insert_user(
    pool: &PgPool,
    org_id: i64,
    username: &str,
    role: &str,
    password: &str,
) -> i64 {
    db::query_scalar::<_, i64>(
        "INSERT INTO app_user(org_id, username, display_name, role, password_hash)
         VALUES ($1, $2, $2, $3, $4) RETURNING id",
    )
    .bind(org_id)
    .bind(username)
    .bind(role)
    .bind(wms_server::security::hash_password(password, 1_000))
    .fetch_one(pool)
    .await
    .expect("insert test user")
}

async fn sign_in(pool: &PgPool, username: &str, password: &str) -> String {
    Sessions::new(pool)
        .sign_in(username, password, None)
        .await
        .expect("sign in")
        .access_token
}

async fn insert_welder(pool: &PgPool, org_id: i64, name: &str) -> i64 {
    db::query_scalar::<_, i64>(
        "INSERT INTO welder(org_id, name, status) VALUES ($1, $2, 'Active') RETURNING id",
    )
    .bind(org_id)
    .bind(name)
    .fetch_one(pool)
    .await
    .expect("insert welder")
}

async fn insert_certificate(pool: &PgPool, org_id: i64, welder_id: i64, code: &str) -> i64 {
    let today = chrono::Local::now().date_naive();
    db::query_scalar::<_, i64>(
        "INSERT INTO certificate
            (org_id, welder_id, discipline, process, position, code, date_of_test, valid_until, origin)
         VALUES ($1, $2, 'WPS', 'SMAW', '1G', $3, $4, $5, 'External') RETURNING id",
    )
    .bind(org_id)
    .bind(welder_id)
    .bind(code)
    .bind(today - chrono::Duration::days(30))
    .bind(today + chrono::Duration::days(30))
    .fetch_one(pool)
    .await
    .expect("insert certificate")
}

async fn fixture(pool: &PgPool) -> Fixture {
    let suffix = uuid::Uuid::new_v4().simple().to_string();
    let own_org = db::query_scalar::<_, i64>(
        "INSERT INTO org(code, name) VALUES ($1, 'Workforce A') RETURNING id",
    )
    .bind(format!("WF-A-{suffix}"))
    .fetch_one(pool)
    .await
    .expect("insert own org");
    let other_org = db::query_scalar::<_, i64>(
        "INSERT INTO org(code, name) VALUES ($1, 'Workforce B') RETURNING id",
    )
    .bind(format!("WF-B-{suffix}"))
    .fetch_one(pool)
    .await
    .expect("insert other org");
    let admin_name = format!("wf-admin-{suffix}");
    let operator_name = format!("wf-operator-{suffix}");
    let other_name = format!("wf-other-{suffix}");
    let admin_password = uuid::Uuid::new_v4().to_string();
    let operator_password = uuid::Uuid::new_v4().to_string();
    let other_password = uuid::Uuid::new_v4().to_string();
    insert_user(pool, own_org, &admin_name, "Admin", &admin_password).await;
    insert_user(
        pool,
        own_org,
        &operator_name,
        "Operator",
        &operator_password,
    )
    .await;
    insert_user(pool, other_org, &other_name, "Admin", &other_password).await;
    let admin_token = sign_in(pool, &admin_name, &admin_password).await;
    let operator_token = sign_in(pool, &operator_name, &operator_password).await;
    let other_token = sign_in(pool, &other_name, &other_password).await;
    let welder_id = insert_welder(pool, own_org, &format!("Own welder {suffix}")).await;
    let certificate_id =
        insert_certificate(pool, own_org, welder_id, &format!("WF-CERT-{suffix}")).await;
    let other_welder_id = insert_welder(pool, other_org, &format!("Other welder {suffix}")).await;
    Fixture {
        own_org,
        admin_token,
        operator_token,
        other_token,
        welder_id,
        other_welder_id,
        certificate_id,
    }
}

async fn verify_workforce_contract(pool: &PgPool, database_url: &str) -> Result<(), String> {
    let f = fixture(pool).await;
    let app = routes::router(wms_server::AppState::new(
        pool.clone(),
        config(database_url, true),
    ));

    // Signed-in reads are company-level and require no project membership.
    let operator_tasks = send(
        &app,
        &f.operator_token,
        Method::GET,
        "/api/v1/tasks",
        Value::Null,
    )
    .await;
    assert_eq!(operator_tasks.0, StatusCode::OK, "{operator_tasks:?}");
    assert_eq!(operator_tasks.1["total"], 0);
    assert_eq!(
        operator_tasks.1.as_object().unwrap().len(),
        7,
        "the list envelope has all seven .NET fields"
    );

    let invalid = send(
        &app,
        &f.admin_token,
        Method::POST,
        "/api/v1/tasks",
        json!({"title":"  ","priority":"urgent"}),
    )
    .await;
    assert_eq!(invalid.0, StatusCode::BAD_REQUEST, "{invalid:?}");
    assert_eq!(invalid.1["error"]["code"], "validation_failed");
    assert_eq!(
        invalid.1["error"]["fieldErrors"]["title"],
        "Title is required."
    );
    assert_eq!(
        invalid.1["error"]["fieldErrors"]["priority"],
        "Priority must be High, Normal or Low."
    );
    assert!(invalid.1.get("outcome").is_none());

    let invalid_range = send(
        &app,
        &f.operator_token,
        Method::GET,
        "/api/v1/tasks?from=2026-11-30&to=2026-11-01",
        Value::Null,
    )
    .await;
    assert_eq!(invalid_range.0, StatusCode::BAD_REQUEST);
    assert!(invalid_range.1["error"]["fieldErrors"]["from"].is_string());

    let operator_write = send(
        &app,
        &f.operator_token,
        Method::POST,
        "/api/v1/tasks",
        json!({"title":"Operator task"}),
    )
    .await;
    assert_eq!(operator_write.0, StatusCode::FORBIDDEN);
    assert_eq!(operator_write.1["error"]["code"], "forbidden");

    let create_key = uuid::Uuid::new_v4().to_string();
    let create_body = json!({
        "title":" Review certificate ",
        "notes":" check scan ",
        "dueDate":"2020-01-01",
        "priority":" High ",
        "entityRef":" certificate:1 "
    });
    let created = request(
        &app,
        Some(&f.admin_token),
        Method::POST,
        "/api/v1/tasks",
        create_body.clone(),
        Some(&create_key),
    )
    .await;
    assert_eq!(created.0, StatusCode::CREATED, "{created:?}");
    assert_eq!(created.1["outcome"], "Committed");
    assert_eq!(created.1["data"]["title"], "Review certificate");
    assert_eq!(created.1["data"]["notes"], "check scan");
    assert_eq!(created.1["data"]["entityRef"], "certificate:1");
    assert_eq!(created.1["data"]["dueDate"], "2020-01-01");
    assert_eq!(created.1["data"]["dueBucket"], "Overdue");
    assert_eq!(created.1["data"]["version"], 1);
    let task_id = created.1["data"]["id"].as_i64().expect("task id");
    assert_eq!(audit_count(pool, "task").await, 1);

    let replayed = request(
        &app,
        Some(&f.admin_token),
        Method::POST,
        "/api/v1/tasks",
        create_body,
        Some(&create_key),
    )
    .await;
    assert!(replayed.2, "exact key/body must replay");
    assert_eq!(replayed.1, created.1);
    assert_eq!(audit_count(pool, "task").await, 1);

    // List filtering and order: unfinished first, then due date NULLS LAST, id.
    let no_date = send(
        &app,
        &f.admin_token,
        Method::POST,
        "/api/v1/tasks",
        json!({"title":"No date","priority":"Low"}),
    )
    .await;
    assert_eq!(no_date.0, StatusCode::CREATED);
    let no_date_id = no_date.1["data"]["id"].as_i64().unwrap();
    let done = send(
        &app,
        &f.admin_token,
        Method::POST,
        &format!("/api/v1/tasks/{task_id}:done"),
        json!({"version":1,"done":true}),
    )
    .await;
    assert_eq!(done.0, StatusCode::OK, "{done:?}");
    assert_eq!(done.1["data"]["status"], "Done");
    assert!(done.1["data"]["doneAt"].is_string());
    assert_eq!(done.1["data"]["version"], 2);
    let folder = send(
        &app,
        &f.admin_token,
        Method::POST,
        &format!("/api/v1/tasks/{task_id}:folder"),
        json!({"version":2,"folderRel":" docs/review "}),
    )
    .await;
    assert_eq!(folder.0, StatusCode::OK, "{folder:?}");
    assert_eq!(folder.1["data"]["folderRel"], "docs/review");
    assert!(folder.1["data"]["folderCreatedAt"].is_string());
    assert_eq!(folder.1["data"]["version"], 3);

    let listed = send(
        &app,
        &f.operator_token,
        Method::GET,
        "/api/v1/tasks?status=done&priority=high&from=2019-01-01&to=2021-01-01&page=1&pageSize=1",
        Value::Null,
    )
    .await;
    assert_eq!(listed.0, StatusCode::OK, "{listed:?}");
    assert_eq!(listed.1["total"], 1);
    assert_eq!(listed.1["items"][0]["id"], task_id);
    let all = send(
        &app,
        &f.operator_token,
        Method::GET,
        "/api/v1/tasks",
        Value::Null,
    )
    .await;
    let ids: Vec<i64> = all.1["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["id"].as_i64().unwrap())
        .collect();
    assert_eq!(ids, vec![no_date_id, task_id], "Done sorts after Open");

    let nonnumeric_task = send(
        &app,
        &f.operator_token,
        Method::GET,
        "/api/v1/tasks/not-a-number",
        Value::Null,
    )
    .await;
    assert_eq!(nonnumeric_task.0, StatusCode::NOT_FOUND);

    let updated = send(
        &app,
        &f.admin_token,
        Method::PATCH,
        &format!("/api/v1/tasks/{task_id}"),
        json!({"version":3,"title":" Reviewed ","notes":null,"entityRef":""}),
    )
    .await;
    assert_eq!(updated.0, StatusCode::OK, "{updated:?}");
    assert_eq!(updated.1["data"]["title"], "Reviewed");
    // .NET uses request.Notes ?? current.Notes: null means "not supplied".
    assert_eq!(updated.1["data"]["notes"], "check scan");
    assert_eq!(updated.1["data"]["entityRef"], Value::Null);
    assert_eq!(updated.1["data"]["version"], 4);

    let stale = send(
        &app,
        &f.admin_token,
        Method::PATCH,
        &format!("/api/v1/tasks/{task_id}"),
        json!({"version":3,"title":"Stale"}),
    )
    .await;
    assert_eq!(stale.0, StatusCode::CONFLICT);
    assert_eq!(stale.1["error"]["conflict"]["currentVersion"], 4);
    assert_eq!(stale.1["error"]["conflict"]["current"]["title"], "Reviewed");
    assert_eq!(
        stale.1["error"]["conflict"]["current"]["dueBucket"],
        "Overdue"
    );
    assert!(stale.1["error"]["conflict"]["changedBy"]["displayName"].is_string());
    assert_eq!(
        audit_count(pool, "task").await,
        5,
        "create/update/done/folder/update, not stale"
    );

    let no_limit = send(
        &app,
        &f.operator_token,
        Method::GET,
        "/api/v1/tasks?page=0&pageSize=0",
        Value::Null,
    )
    .await;
    assert_eq!(no_limit.0, StatusCode::OK, "{no_limit:?}");
    assert_eq!(no_limit.1["page"], 1);
    assert_eq!(no_limit.1["pageSize"], 0);
    assert_eq!(no_limit.1["pageCount"], 1);
    assert_eq!(no_limit.1["hasMore"], false);
    let negative_size = send(
        &app,
        &f.operator_token,
        Method::GET,
        "/api/v1/tasks?pageSize=-1",
        Value::Null,
    )
    .await;
    assert_eq!(negative_size.0, StatusCode::OK, "{negative_size:?}");
    assert_eq!(negative_size.1["pageSize"], 200);

    // Org fence applies to reads AND every id-addressed task write.
    for (method, path, body) in [
        (Method::GET, format!("/api/v1/tasks/{task_id}"), Value::Null),
        (
            Method::PATCH,
            format!("/api/v1/tasks/{task_id}"),
            json!({"version":4,"title":"Cross-org"}),
        ),
        (
            Method::DELETE,
            format!("/api/v1/tasks/{task_id}"),
            json!({"version":4}),
        ),
    ] {
        let response = send(&app, &f.other_token, method, &path, body).await;
        assert_eq!(response.0, StatusCode::NOT_FOUND, "{path}: {response:?}");
    }

    let reopened = send(
        &app,
        &f.admin_token,
        Method::POST,
        &format!("/api/v1/tasks/{task_id}:done"),
        json!({"version":4,"done":false}),
    )
    .await;
    assert_eq!(reopened.0, StatusCode::OK);
    assert_eq!(reopened.1["data"]["doneAt"], Value::Null);
    let deleted = send(
        &app,
        &f.admin_token,
        Method::DELETE,
        &format!("/api/v1/tasks/{task_id}"),
        json!({"version":5}),
    )
    .await;
    assert_eq!(deleted.0, StatusCode::NO_CONTENT, "{deleted:?}");
    assert!(deleted.1.as_object().unwrap().is_empty());
    assert_eq!(
        send(
            &app,
            &f.admin_token,
            Method::GET,
            &format!("/api/v1/tasks/{task_id}"),
            Value::Null
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
    let (live, removed): (i64, i64) = db::query_as::<_, (i64, i64)>(
        "SELECT count(*) FILTER (WHERE deleted_at IS NULL),
                count(*) FILTER (WHERE deleted_at IS NOT NULL) FROM task WHERE org_id = $1",
    )
    .bind(f.own_org)
    .fetch_one(pool)
    .await
    .expect("task soft-delete state");
    assert_eq!((live, removed), (1, 1));
    assert_eq!(audit_count(pool, "task").await, 7);

    // Notifications are history, not a client-writable register. Seed one fact
    // as the server alert job would, then exercise the two stamp routes.
    let actor_id: i64 =
        db::query_scalar("SELECT id FROM app_user WHERE org_id = $1 AND role = 'Admin'")
            .bind(f.own_org)
            .fetch_one(pool)
            .await
            .expect("admin id");
    let notification_id: i64 = db::query_scalar(
        "INSERT INTO notification_history
            (org_id, cert_id, due_date, notification_type, title, message, sent_at, sent_by,
             created_by, updated_by)
         VALUES ($1, $2, $3, 'EXPIRY_ALERT', 'Certificate expiring', 'Renew this certificate.',
                 now(), $4, $4, $4) RETURNING id",
    )
    .bind(f.own_org)
    .bind(f.certificate_id)
    .bind(chrono::Local::now().date_naive())
    .bind(actor_id)
    .fetch_one(pool)
    .await
    .expect("seed notification");

    let at = "2026-11-29T10:20:30.120000Z";
    let dismissed = send(
        &app,
        &f.operator_token,
        Method::POST,
        &format!("/api/v1/notifications/{notification_id}:acknowledge"),
        json!({"at":at}),
    )
    .await;
    assert_eq!(dismissed.0, StatusCode::OK, "{dismissed:?}");
    assert_eq!(
        dismissed.1["data"]["dismissedAt"],
        "2026-11-29T10:20:30.12Z"
    );
    let repeated = send(
        &app,
        &f.operator_token,
        Method::POST,
        &format!("/api/v1/notifications/{notification_id}:acknowledge"),
        json!({"at":"2027-01-01T00:00:00Z"}),
    )
    .await;
    assert_eq!(repeated.0, StatusCode::OK);
    assert_eq!(repeated.1["data"]["dismissedAt"], "2026-11-29T10:20:30.12Z");
    let rescheduled = send(
        &app,
        &f.admin_token,
        Method::POST,
        &format!("/api/v1/notifications/{notification_id}:reschedule"),
        json!({}),
    )
    .await;
    assert_eq!(rescheduled.0, StatusCode::OK, "{rescheduled:?}");
    assert!(rescheduled.1["data"]["rescheduledAt"].is_string());
    assert_eq!(audit_count(pool, "notification_history").await, 0);
    assert_eq!(
        send(
            &app,
            &f.other_token,
            Method::GET,
            &format!("/api/v1/notifications/{notification_id}"),
            Value::Null
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send(
            &app,
            &f.other_token,
            Method::POST,
            &format!("/api/v1/notifications/{notification_id}:acknowledge"),
            json!({})
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
    let notifications = send(
        &app,
        &f.operator_token,
        Method::GET,
        &format!(
            "/api/v1/notifications?certId={}&type=EXPIRY_ALERT",
            f.certificate_id
        ),
        Value::Null,
    )
    .await;
    assert_eq!(notifications.0, StatusCode::OK);
    assert_eq!(notifications.1["total"], 1);
    assert_eq!(notifications.1["items"][0]["title"], "Certificate expiring");

    // Attachments: signed-in only, metadata only, same-org parents, safe path,
    // 64-hex hash, update's blobHash quirk, stale conflict and soft delete.
    let missing_parent = send(
        &app,
        &f.operator_token,
        Method::POST,
        "/api/v1/attachments",
        json!({"blobSha256":"0123456789abcdef"}),
    )
    .await;
    assert_eq!(missing_parent.0, StatusCode::BAD_REQUEST);
    assert!(missing_parent.1["error"]["fieldErrors"]["welderId"].is_string());
    let cross_parent = send(
        &app,
        &f.operator_token,
        Method::POST,
        "/api/v1/attachments",
        json!({"welderId":f.other_welder_id,"blobSha256":"0123456789abcdef"}),
    )
    .await;
    assert_eq!(cross_parent.0, StatusCode::NOT_FOUND, "{cross_parent:?}");
    let bad_hash = send(
        &app,
        &f.operator_token,
        Method::POST,
        "/api/v1/attachments",
        json!({"certificateId":f.certificate_id,"blobSha256":"xyz"}),
    )
    .await;
    assert_eq!(bad_hash.0, StatusCode::BAD_REQUEST);
    assert!(bad_hash.1["error"]["fieldErrors"]["blobSha256"].is_string());
    let hash = "0123456789abcdef".repeat(4);
    let attachment = send(
        &app,
        &f.operator_token,
        Method::POST,
        "/api/v1/attachments",
        json!({
            "welderId":f.welder_id,
            "certificateId":f.certificate_id,
            "kind":" Photo ",
            "relPath":"../../scan.pdf",
            "blobSha256":hash
        }),
    )
    .await;
    assert_eq!(attachment.0, StatusCode::CREATED, "{attachment:?}");
    let attachment_id = attachment.1["data"]["id"].as_i64().unwrap();
    assert_eq!(attachment.1["data"]["kind"], "Photo");
    assert_eq!(attachment.1["data"]["blobSha256"], hash);
    assert_eq!(attachment.1["data"]["sizeBytes"], Value::Null);
    assert_eq!(attachment.1["data"]["contentType"], Value::Null);
    let path = attachment.1["data"]["relPath"].as_str().unwrap();
    assert!(!path.contains('/'));
    assert!(!path.contains('\\'));
    // Dots are replaced by dashes inside the basename; "..-.." is not a path
    // segment because the value contains no directory separator. The hash suffix
    // is an implementation detail, so pin the safe shape rather than one digest.
    assert!(path.starts_with("..-..-scan-"));

    let update_quirk = send(
        &app,
        &f.operator_token,
        Method::PATCH,
        &format!("/api/v1/attachments/{attachment_id}"),
        json!({"version":1,"blobSha256":"bad"}),
    )
    .await;
    assert_eq!(update_quirk.0, StatusCode::BAD_REQUEST);
    assert!(update_quirk.1["error"]["fieldErrors"]["blobHash"].is_string());
    assert!(update_quirk.1["error"]["fieldErrors"]["blobSha256"].is_null());
    let attachment_updated = send(
        &app,
        &f.operator_token,
        Method::PATCH,
        &format!("/api/v1/attachments/{attachment_id}"),
        json!({"version":1,"kind":"Certificate","relPath":" safe/file.pdf "}),
    )
    .await;
    assert_eq!(
        attachment_updated.0,
        StatusCode::OK,
        "{attachment_updated:?}"
    );
    assert_eq!(attachment_updated.1["data"]["version"], 2);
    assert_eq!(attachment_updated.1["data"]["kind"], "Certificate");
    assert!(
        !attachment_updated.1["data"]["relPath"]
            .as_str()
            .unwrap()
            .contains('/')
    );
    let attachment_stale = send(
        &app,
        &f.operator_token,
        Method::PATCH,
        &format!("/api/v1/attachments/{attachment_id}"),
        json!({"version":1,"kind":"Stale"}),
    )
    .await;
    assert_eq!(attachment_stale.0, StatusCode::CONFLICT);
    assert_eq!(attachment_stale.1["error"]["conflict"]["currentVersion"], 2);
    assert_eq!(
        attachment_stale.1["error"]["conflict"]["current"]["kind"],
        "Certificate"
    );
    assert_eq!(
        send(
            &app,
            &f.other_token,
            Method::GET,
            &format!("/api/v1/attachments/{attachment_id}"),
            Value::Null
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
    let update_cross_parent = send(
        &app,
        &f.operator_token,
        Method::PATCH,
        &format!("/api/v1/attachments/{attachment_id}"),
        json!({"version":2,"welderId":f.other_welder_id}),
    )
    .await;
    assert_eq!(update_cross_parent.0, StatusCode::NOT_FOUND);
    let attachment_deleted = send(
        &app,
        &f.operator_token,
        Method::DELETE,
        &format!("/api/v1/attachments/{attachment_id}"),
        json!({"version":2}),
    )
    .await;
    assert_eq!(
        attachment_deleted.0,
        StatusCode::NO_CONTENT,
        "{attachment_deleted:?}"
    );
    let (live, removed): (i64, i64) = db::query_as::<_, (i64, i64)>(
        "SELECT count(*) FILTER (WHERE deleted_at IS NULL),
                count(*) FILTER (WHERE deleted_at IS NOT NULL) FROM attachment WHERE org_id = $1",
    )
    .bind(f.own_org)
    .fetch_one(pool)
    .await
    .expect("attachment soft-delete state");
    assert_eq!((live, removed), (0, 1));
    assert_eq!(audit_count(pool, "attachment").await, 0);
    assert_eq!(
        db::query_scalar::<_, i64>("SELECT count(*) FROM attachment WHERE blob_sha256 = $1")
            .bind(&hash)
            .fetch_one(pool)
            .await
            .expect("metadata remains"),
        1,
        "deleting the link never deletes blob metadata"
    );

    Ok(())
}

async fn audit_count(pool: &PgPool, entity: &str) -> i64 {
    db::query_scalar::<_, i64>("SELECT count(*) FROM audit_log WHERE entity = $1")
        .bind(entity)
        .fetch_one(pool)
        .await
        .expect("count audit")
}
