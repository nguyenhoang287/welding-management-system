//! Database-gated contract test for the Request NDT slice.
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
            admin: db::connect(base_url).await.expect("connect"),
            name: String::new(),
        }
    }

    async fn prepare(&mut self, base_url: &str) -> String {
        self.name = format!("wms_ndt_test_{}", uuid::Uuid::new_v4().simple());
        db::query(&format!("CREATE DATABASE {}", self.name))
            .execute(&self.admin)
            .await
            .expect("create scratch database");
        let (prefix, _) = base_url.rsplit_once('/').expect("database path");
        format!("{prefix}/{}", self.name)
    }

    async fn cleanup(&self) {
        if !self.name.is_empty() {
            let _ = db::query(&format!(
                "DROP DATABASE IF EXISTS {} WITH (FORCE)",
                self.name
            ))
            .execute(&self.admin)
            .await;
        }
    }
}

fn base_url(connection: &str) -> String {
    if connection.contains("://") {
        let mut url = connection.parse::<url::Url>().expect("parse URL");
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
            "port" => port = value.trim().parse().expect("port"),
            "username" | "user id" | "user" | "uid" => username = value.trim().to_string(),
            "password" | "pwd" => password = value.trim().to_string(),
            _ => {}
        }
    }
    let userinfo = if password.is_empty() {
        username
    } else {
        format!("{username}:{password}")
    };
    format!("postgres://{userinfo}@{host}:{port}/postgres")
}

fn migrations() -> Vec<wms_server::migrations::Migration> {
    let crate_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let workspace = crate_dir.parent().unwrap().parent().unwrap();
    wms_server::migrations::load_from_dir(&workspace.join("db/migrations"))
        .expect("load migrations")
}

async fn send(
    app: &axum::Router,
    token: &str,
    path: &str,
    body: Value,
) -> (StatusCode, Value, Vec<u8>) {
    let request = HttpRequest::builder()
        .method("POST")
        .uri(path)
        .header("content-type", "application/json")
        .header("idempotency-key", uuid::Uuid::new_v4().to_string())
        .header("authorization", format!("Bearer {token}"))
        .body(Body::from(serde_json::to_vec(&body).unwrap()))
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 2 * 1024 * 1024)
        .await
        .unwrap()
        .to_vec();
    let json = if bytes.is_empty() {
        json!({})
    } else {
        serde_json::from_slice(&bytes).unwrap_or(json!({}))
    };
    (status, json, bytes)
}

#[tokio::test(flavor = "multi_thread")]
async fn ndt_request_exports_and_applies() {
    let Some(connection) = std::env::var("WMS_TEST_CONNECTION")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
    else {
        eprintln!("skip: WMS_TEST_CONNECTION is not set");
        return;
    };
    let maintenance = base_url(&connection);
    let mut database = ScratchDatabase::create(&maintenance).await;
    let url = database.prepare(&maintenance).await;
    let pool = db::connect(&url).await.expect("connect scratch");
    let result = std::panic::AssertUnwindSafe(async {
        wms_server::migrations::apply(&pool, &migrations())
            .await
            .expect("apply migrations");
        verify(&pool, &url).await
    })
    .catch_unwind()
    .await;
    drop(pool);
    database.cleanup().await;
    let _ = result.expect("ndt request contract");
}

async fn verify(pool: &PgPool, url: &str) -> Result<(), ()> {
    let org_id: i64 =
        db::query_scalar("INSERT INTO org(code, name) VALUES ('NDT','NDT') RETURNING id")
            .fetch_one(pool)
            .await
            .expect("org");
    let user_id: i64 = db::query_scalar(
        "INSERT INTO app_user(org_id, username, display_name, role, password_hash)
         VALUES ($1,'admin','Admin','Admin',$2) RETURNING id",
    )
    .bind(org_id)
    .bind(wms_server::security::hash_password(TEST_PASSWORD, 600_000))
    .fetch_one(pool)
    .await
    .expect("user");
    for key in [
        "production.view",
        "production.judge",
        "quality.view",
        "quality.edit",
    ] {
        db::query("INSERT INTO app_role_permission(role_id, permission_key) VALUES (1,$1) ON CONFLICT DO NOTHING")
            .bind(key).execute(pool).await.expect("grant");
    }
    let project_id: i64 = db::query_scalar(
        "INSERT INTO project(org_id, code, name) VALUES ($1,'WM','Weld map') RETURNING id",
    )
    .bind(org_id)
    .fetch_one(pool)
    .await
    .expect("project");
    db::query(
        "INSERT INTO project_member(org_id, user_id, project_id, role_id) VALUES ($1,$2,$3,1)",
    )
    .bind(org_id)
    .bind(user_id)
    .bind(project_id)
    .execute(pool)
    .await
    .expect("member");
    let batch_id: i64 = db::query_scalar(
        "INSERT INTO qac_import_batch(project_id, dataset_kind, source_name, source_sha256, source_sheet, project_code, row_count, mapping_revision)
         VALUES ($1,'WeldMap','w.xlsx',$2,'Sheet1','WM',1,'r1') RETURNING id",
    ).bind(project_id).bind("0".repeat(64)).fetch_one(pool).await.expect("batch");
    db::query(
        "INSERT INTO weld_map_row(project_id, weld_map_drawing_no, joint_no, piece_mark_no, batch_id, rt_percent, paut_percent)
         VALUES ($1,'WM-1','J-1','P-1',$2,'10','100')",
    ).bind(project_id).bind(batch_id).execute(pool).await.expect("weld map");
    for (stage, status) in [
        ("Cutting", "Passed"),
        ("Dimension", "Passed"),
        ("FitUp", "Passed"),
        ("Welding", "Submitted"),
        ("Visual", "Passed"),
    ] {
        db::query(
            "INSERT INTO joint_stage_event(project_id, weld_map_drawing_no, joint_no, stage, status, event_date, created_by)
             VALUES ($1,'WM-1','J-1',$2,$3,CURRENT_DATE,$4)",
        ).bind(project_id).bind(stage).bind(status).bind(user_id)
            .execute(pool).await.expect("stage event");
    }
    let token = wms_server::auth::Sessions::new(pool)
        .sign_in("admin", TEST_PASSWORD, None)
        .await
        .expect("sign in")
        .access_token;
    let app = routes::router(wms_server::AppState::new(
        pool.clone(),
        Config {
            database_url: url.into(),
            bind: "127.0.0.1:0".into(),
            migrations_dir: "db/migrations".into(),
            enable_writes: true,
            enable_export_logging: false,
        },
    ));

    let (status, created, _) = send(
        &app,
        &token,
        "/api/v1/projects/WM/ndt-requests",
        json!({
            "joints": [{"weldMapDrawingNo": "WM-1", "jointNo": "J-1"}]
        }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created:?}");
    let request_id = created["request"]["id"].as_i64().expect("request id");
    let lines = created["request"]["lines"].as_array().expect("lines");
    assert_eq!(lines.len(), 2, "RT and PAUT are required: {created:?}");
    assert!(lines.iter().any(|line| line["method"] == "PAUT"));
    assert!(lines.iter().any(|line| line["method"] == "RT"));

    let get = HttpRequest::builder()
        .uri(format!(
            "/api/v1/projects/WM/ndt-requests/{request_id}/export"
        ))
        .header("authorization", format!("Bearer {token}"))
        .body(Body::empty())
        .unwrap();
    let response = app.clone().oneshot(get).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = to_bytes(response.into_body(), 2 * 1024 * 1024)
        .await
        .unwrap();
    assert!(bytes.starts_with(b"PK"), "the export is an xlsx zip");

    let (status, pending, _) = send(
        &app,
        &token,
        &format!("/api/v1/projects/WM/ndt-requests/{request_id}/apply"),
        json!({}),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{pending:?}");

    // The vendor's report: one Accept result per inspection.
    let inspections: Vec<i64> =
        db::query_scalar("SELECT id FROM qc_inspection WHERE ndt_request_id = $1 ORDER BY id")
            .bind(request_id)
            .fetch_all(pool)
            .await
            .expect("inspections");
    for id in inspections {
        let result_id: i64 = db::query_scalar(
            "INSERT INTO qc_inspection_result(inspection_id, project_id, weld_map_drawing_no, joint_no,
                inspection_date, report_no, acceptance_standard, acceptance_clause, result, created_by)
             VALUES ($1,$2,'WM-1','J-1',CURRENT_DATE,$3,'AWS D1.1','6.9','Accept',$4) RETURNING id",
        ).bind(id).bind(project_id).bind(format!("RT-{id}")).bind(user_id)
            .fetch_one(pool).await.expect("result");
        db::query("UPDATE qc_inspection SET result_inspection_id = $1 WHERE id = $2")
            .bind(result_id)
            .bind(id)
            .execute(pool)
            .await
            .expect("link");
    }
    let (status, applied, _) = send(
        &app,
        &token,
        &format!("/api/v1/projects/WM/ndt-requests/{request_id}/apply"),
        json!({}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{applied:?}");
    assert_eq!(applied["passed"], 1);
    let ndt: String = db::query_scalar(
        "SELECT status FROM joint_stage_event
         WHERE project_id=$1 AND weld_map_drawing_no='WM-1' AND joint_no='J-1' AND stage='NDT'
         ORDER BY id DESC LIMIT 1",
    )
    .bind(project_id)
    .fetch_one(pool)
    .await
    .expect("ndt verdict");
    assert_eq!(ndt, "Passed");
    Ok(())
}
