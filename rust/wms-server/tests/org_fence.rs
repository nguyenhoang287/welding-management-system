//! Database-gated organisation-boundary tests for the Rust read surface.
//!
//! <para>These tests create an isolated PostgreSQL database, apply the repository's
//! real migrations, exercise the HTTP router and drop the database on both success
//! and failure. Set `WMS_TEST_CONNECTION` to the same .NET-style connection string
//! used by `WMS.Server.Tests`; the role needs CREATEDB. No test touches the shared
//! `wms` database beyond reading its connection settings.</para>

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode};
use futures_util::FutureExt;
use serde_json::{Value, json};
use std::time::{SystemTime, UNIX_EPOCH};
use tower::util::ServiceExt;
use wms_server::auth::Sessions;
use wms_server::config::Config;
use wms_server::db::{self, PgPool};
use wms_server::routes;
use wms_server::security;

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

const TEST_PASSWORD: &str = "Org-fence-test-password-1!A";

struct Fixture {
    suffix: String,
    own_org: i64,
    other_org: i64,
    operator_id: i64,
    own_project: String,
    other_project: String,
    owner_token: String,
    operator_token: String,
    other_token: String,
    other_audit_id: i64,
}

impl Fixture {
    async fn create(pool: &PgPool) -> Self {
        let suffix = uuid::Uuid::new_v4().simple().to_string();
        let own_org: i64 =
            db::query_scalar("INSERT INTO org(code, name) VALUES ($1, $2) RETURNING id")
                .bind(format!("OF-A-{suffix}"))
                .bind("Org fence A")
                .fetch_one(pool)
                .await
                .expect("insert own org");
        let other_org: i64 =
            db::query_scalar("INSERT INTO org(code, name) VALUES ($1, $2) RETURNING id")
                .bind(format!("OF-B-{suffix}"))
                .bind("Org fence B")
                .fetch_one(pool)
                .await
                .expect("insert other org");
        insert_user(pool, own_org, &format!("owner-{suffix}"), "Admin").await;
        let other_admin_id =
            insert_user(pool, other_org, &format!("other-{suffix}"), "Admin").await;
        let operator_id =
            insert_user(pool, own_org, &format!("operator-{suffix}"), "Operator").await;
        let own_project = insert_project(pool, own_org, &format!("A-{suffix}")).await;
        let other_project = insert_project(pool, other_org, &format!("B-{suffix}")).await;
        let owner_token = sign_in(pool, &format!("owner-{suffix}")).await;
        let operator_token = sign_in(pool, &format!("operator-{suffix}")).await;
        let other_token = sign_in(pool, &format!("other-{suffix}")).await;

        let welder_id: i64 = db::query_scalar(
            "INSERT INTO welder(org_id, name, status) VALUES ($1, $2, 'Active') RETURNING id",
        )
        .bind(other_org)
        .bind(format!("Other welder {suffix}"))
        .fetch_one(pool)
        .await
        .expect("insert other org welder");
        let today = chrono::Local::now().date_naive();
        db::query(
            "INSERT INTO certificate
                (org_id, welder_id, discipline, process, position, code,
                 date_of_test, valid_until, origin)
             VALUES ($1, $2, 'WPS', 'SMAW', '1G', $3, $4, $5, 'External')",
        )
        .bind(other_org)
        .bind(welder_id)
        .bind(format!("CERT-{suffix}"))
        .bind(today - chrono::Duration::days(30))
        .bind(today - chrono::Duration::days(1))
        .execute(pool)
        .await
        .expect("insert other org certificate");
        db::query(
            "INSERT INTO task(org_id, title, status, due_date)
             VALUES ($1, $2, 'Open', $3)",
        )
        .bind(other_org)
        .bind(format!("Other task {suffix}"))
        .bind(today - chrono::Duration::days(1))
        .execute(pool)
        .await
        .expect("insert other org task");
        let other_audit_id: i64 = db::query_scalar(
            "INSERT INTO audit_log
                (org_id, entity, action, diff_json, actor_id)
             VALUES ($1, 'OrgFenceFixture', 'Created', '{}'::jsonb, $2)
             RETURNING id",
        )
        .bind(other_org)
        .bind(other_admin_id)
        .fetch_one(pool)
        .await
        .expect("insert other org audit");

        Self {
            suffix,
            own_org,
            other_org,
            operator_id,
            own_project,
            other_project,
            owner_token,
            operator_token,
            other_token,
            other_audit_id,
        }
    }
}

async fn insert_user(pool: &PgPool, org_id: i64, username: &str, role: &str) -> i64 {
    db::query_scalar(
        "INSERT INTO app_user(org_id, username, display_name, password_hash, role)
         VALUES ($1, $2, $2, $3, $4) RETURNING id",
    )
    .bind(org_id)
    .bind(username)
    .bind(security::hash_password(TEST_PASSWORD, 1_000))
    .bind(role)
    .fetch_one(pool)
    .await
    .expect("insert user")
}

async fn insert_project(pool: &PgPool, org_id: i64, code: &str) -> String {
    db::query_scalar(
        "INSERT INTO project(org_id, code, name, client)
         VALUES ($1, $2, $2, 'Fixture client') RETURNING code",
    )
    .bind(org_id)
    .bind(code)
    .fetch_one(pool)
    .await
    .expect("insert project")
}

async fn sign_in(pool: &PgPool, username: &str) -> String {
    Sessions::new(pool)
        .sign_in(username, TEST_PASSWORD, None)
        .await
        .expect("sign in")
        .access_token
}

fn app(pool: PgPool, database_url: &str) -> Router {
    routes::router(wms_server::AppState::new(
        pool,
        Config {
            database_url: database_url.into(),
            bind: "127.0.0.1:0".into(),
            migrations_dir: "db/migrations".into(),
            enable_writes: false,
            enable_export_logging: false,
        },
    ))
}

async fn send(app: &Router, token: &str, path: &str) -> axum::response::Response {
    app.clone()
        .oneshot(
            Request::builder()
                .uri(path)
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("response")
}

async fn json_response(app: &Router, token: &str, path: &str) -> Value {
    let response = send(app, token, path).await;
    assert_eq!(response.status(), StatusCode::OK, "request failed: {path}");
    serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap()
}

fn codes(value: &Value) -> std::collections::BTreeSet<String> {
    value["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["code"].as_str().unwrap().to_string())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn organisation_reads_never_return_another_tenants_rows() {
    let Some((url, database, pool)) = scratch().await else {
        eprintln!("skip: WMS_TEST_CONNECTION is not set");
        return;
    };
    let migrations = scratch_migrations();
    let result = std::panic::AssertUnwindSafe(async {
        wms_server::migrations::apply(&pool, &migrations)
            .await
            .expect("apply real migrations");
        verify_org_fence(&pool, &url)
            .await
            .expect("organisation fence");
        Ok::<(), ()>(())
    })
    .catch_unwind()
    .await;
    drop(pool);
    database.cleanup().await;
    let _ = result.expect("organisation fence");
}

async fn verify_org_fence(pool: &PgPool, database_url: &str) -> Result<(), String> {
    let fixture = Fixture::create(pool).await;
    let app = app(pool.clone(), database_url);

    // Two same-org projects prove an Operator's empty list means "no grants", not
    // "the organisation fence accidentally filtered out every project".
    let granted_role: i64 = db::query_scalar(
        "INSERT INTO app_role(key, name) VALUES ($1, 'Org fence viewer') RETURNING id",
    )
    .bind(format!(
        "org-fence-viewer-{}",
        uuid::Uuid::new_v4().simple()
    ))
    .fetch_one(pool)
    .await
    .expect("insert viewer role");
    db::query("INSERT INTO app_role_permission(role_id, permission_key) VALUES ($1, $2)")
        .bind(granted_role)
        .bind("production.view")
        .execute(pool)
        .await
        .expect("grant production view");
    db::query("INSERT INTO app_role_permission(role_id, permission_key) VALUES ($1, $2)")
        .bind(granted_role)
        .bind("project.view")
        .execute(pool)
        .await
        .expect("grant project view");
    db::query(
        "INSERT INTO project_member(org_id, user_id, project_id, role_id)
         SELECT $1, $2, id, $3 FROM project WHERE code = $4",
    )
    .bind(fixture.own_org)
    .bind(fixture.operator_id)
    .bind(granted_role)
    .bind(&fixture.own_project)
    .execute(pool)
    .await
    .expect("grant own project to Operator");

    let projects = json_response(&app, &fixture.owner_token, "/api/v1/projects").await;
    let own_project_codes = codes(&projects);
    assert!(own_project_codes.contains(&fixture.own_project));
    assert!(!own_project_codes.contains(&fixture.other_project));
    assert_eq!(
        send(
            &app,
            &fixture.owner_token,
            &format!("/api/v1/projects/{}", fixture.other_project),
        )
        .await
        .status(),
        StatusCode::NOT_FOUND
    );
    let operator_projects = json_response(&app, &fixture.operator_token, "/api/v1/projects").await;
    assert_eq!(
        codes(&operator_projects),
        std::collections::BTreeSet::from([fixture.own_project.clone()])
    );
    assert_eq!(
        send(
            &app,
            &fixture.operator_token,
            &format!("/api/v1/projects/{}", fixture.other_project),
        )
        .await
        .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        json_response(
            &app,
            &fixture.operator_token,
            &format!("/api/v1/projects/{}", fixture.own_project),
        )
        .await["code"],
        fixture.own_project
    );

    for path in [
        format!("/api/v1/projects/{}/dashboard", fixture.other_project),
        format!(
            "/api/v1/projects/{}/joint-production",
            fixture.other_project
        ),
        format!("/api/v1/projects/{}/materials", fixture.other_project),
        format!("/api/v1/projects/{}/drawings", fixture.other_project),
    ] {
        assert_eq!(
            send(&app, &fixture.owner_token, &path).await.status(),
            StatusCode::NOT_FOUND,
            "cross-org Admin read must be 404: {path}"
        );
        assert_eq!(
            send(&app, &fixture.operator_token, &path).await.status(),
            StatusCode::NOT_FOUND,
            "cross-org reads must be 404 for either role: {path}"
        );
    }

    let changes_path = format!("/api/v1/projects/{}/changes", fixture.other_project);
    assert_eq!(
        send(&app, &fixture.owner_token, &changes_path)
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send(&app, &fixture.operator_token, &changes_path)
            .await
            .status(),
        StatusCode::NOT_FOUND
    );

    let welders = json_response(&app, &fixture.operator_token, "/api/v1/welders").await;
    assert_eq!(welders["total"], 0);
    assert_eq!(welders["items"], json!([]));
    let certificates = json_response(&app, &fixture.operator_token, "/api/v1/certificates").await;
    assert_eq!(certificates["total"], 0);
    assert_eq!(certificates["items"], json!([]));

    let missing_viewer = insert_user(
        pool,
        fixture.own_org,
        &format!("viewer-{}", fixture.suffix),
        "Operator",
    )
    .await;
    let viewer_role: i64 = db::query_scalar(
        "INSERT INTO app_role(key, name) VALUES ($1, 'Member without project view')
         RETURNING id",
    )
    .bind(format!("no-project-view-{}", fixture.suffix))
    .fetch_one(pool)
    .await
    .expect("insert restricted role");
    db::query(
        "INSERT INTO project_member(org_id, user_id, project_id, role_id)
         SELECT $1, $2, id, $3 FROM project WHERE code = $4",
    )
    .bind(fixture.own_org)
    .bind(missing_viewer)
    .bind(viewer_role)
    .bind(&fixture.own_project)
    .execute(pool)
    .await
    .expect("add member without project.view");
    let viewer_token = sign_in(pool, &format!("viewer-{}", fixture.suffix)).await;
    assert_eq!(
        send(
            &app,
            &viewer_token,
            &format!("/api/v1/projects/{}", fixture.own_project),
        )
        .await
        .status(),
        StatusCode::FORBIDDEN,
        "membership alone must not replace project.view"
    );

    // Sign-in facts now live in the same trail; the fence must show the
    // owner only its OWN auth rows, never the other organisation business row.
    let audit = json_response(&app, &fixture.owner_token, "/api/v1/audit").await;
    let items = audit["items"].as_array().expect("audit items");
    assert!(items.iter().all(|item| {
        item["entity"] == "app_user"
            && item["action"]
                .as_str()
                .is_some_and(|action| action.starts_with("sign-in"))
    }));
    assert!(
        items
            .iter()
            .all(|item| item["id"].as_i64() != Some(fixture.other_audit_id))
    );
    assert_eq!(
        send(
            &app,
            &fixture.owner_token,
            &format!("/api/v1/audit/{}", fixture.other_audit_id),
        )
        .await
        .status(),
        StatusCode::NOT_FOUND
    );

    let own_dashboard = json_response(
        &app,
        &fixture.owner_token,
        &format!("/api/v1/projects/{}/dashboard", fixture.own_project),
    )
    .await;
    assert_eq!(own_dashboard["alerts"]["tasksOpen"], 0);
    assert_eq!(own_dashboard["alerts"]["tasksOverdue"], 0);
    assert_eq!(own_dashboard["alerts"]["certificatesExpired"], 0);
    assert_eq!(own_dashboard["alerts"]["certificatesExpiringSoon"], 0);
    let other_dashboard = json_response(
        &app,
        &fixture.other_token,
        &format!("/api/v1/projects/{}/dashboard", fixture.other_project),
    )
    .await;
    assert_eq!(other_dashboard["alerts"]["tasksOpen"], 1);
    assert_eq!(other_dashboard["alerts"]["tasksOverdue"], 1);
    assert_eq!(other_dashboard["alerts"]["certificatesExpired"], 1);
    assert_eq!(other_dashboard["alerts"]["certificatesExpiringSoon"], 0);

    assert_eq!(
        Sessions::new(pool)
            .project_codes(fixture.operator_id, fixture.own_org)
            .await
            .unwrap(),
        vec![fixture.own_project.clone()]
    );

    // The bearer-token paths above exercise authentication and middleware. The
    // company-wide endpoints also query `user.org_id` directly, so assert that
    // contract at the SQL boundary with a deliberately stale organisation value.
    let sessions = Sessions::new(pool);
    let cross_org_codes = sessions
        .project_codes(fixture.operator_id, fixture.other_org)
        .await
        .unwrap();
    assert!(cross_org_codes.is_empty());
    assert!(
        wms_server::permission_gate::load(
            pool,
            fixture.operator_id,
            fixture.other_org,
            &fixture.other_project,
        )
        .await
        .unwrap()
        .is_empty()
    );

    Ok(())
}
