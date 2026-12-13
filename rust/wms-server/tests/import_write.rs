//! Database-gated write tests for the import routes and the field-sets PUT.
//!
//! Each case creates an isolated PostgreSQL database, applies the real
//! migrations, signs in through the real middleware and sends the exact same
//! multipart envelope the desktop client sends. Set `WMS_TEST_CONNECTION` to a
//! .NET-style connection string whose role may create databases.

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
        // Parallel tests in one binary share the pid, so the clock alone can
        // collide on a fast machine; the UUID makes the name unique.
        self.name = format!(
            "wms_import_test_{}_{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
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
        let _ = db::query(&format!(
            "DROP DATABASE IF EXISTS {} WITH (FORCE)",
            self.name
        ))
        .execute(&self.admin)
        .await;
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
        .expect("parent")
        .parent()
        .expect("workspace");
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
        match key.trim().to_ascii_lowercase().as_str() {
            "host" | "server" => host = value.trim().to_string(),
            "port" => port = value.trim().parse().expect("port"),
            "username" | "user id" | "user" | "uid" => username = value.trim().to_string(),
            "password" | "pwd" => password = value.trim().to_string(),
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

async fn insert_admin(pool: &PgPool, org_id: i64) -> i64 {
    let hash = wms_server::security::hash_password(TEST_PASSWORD, 600_000);
    db::query_scalar::<_, i64>(
        "INSERT INTO app_user(org_id, username, display_name, role, password_hash)
         VALUES ($1, 'admin', 'Admin', 'Admin', $2) RETURNING id",
    )
    .bind(org_id)
    .bind(hash)
    .fetch_one(pool)
    .await
    .expect("insert admin")
}

fn multipart(bytes: &[u8]) -> (String, Vec<u8>) {
    let boundary = "----wmsImportBoundary";
    let mut body = Vec::new();
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"book.xlsx\"\r\n",
        )
        .as_bytes(),
    );
    body.extend_from_slice(
        b"Content-Type: application/vnd.openxmlformats-officedocument.spreadsheetml.sheet\r\n\r\n",
    );
    body.extend_from_slice(bytes);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    (format!("multipart/form-data; boundary={boundary}"), body)
}

async fn request(
    app: &axum::Router,
    token: &str,
    method: &str,
    path: &str,
    content_type: &str,
    body: Vec<u8>,
) -> (StatusCode, Vec<u8>) {
    let request = HttpRequest::builder()
        .method(method)
        .uri(path)
        .header("authorization", format!("Bearer {token}"))
        .header("content-type", content_type)
        .header("Idempotency-Key", uuid::Uuid::new_v4().to_string())
        .body(Body::from(body))
        .expect("request");
    let response = app.clone().oneshot(request).await.expect("response");
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 16 * 1024 * 1024)
        .await
        .expect("body");
    (status, bytes.to_vec())
}

async fn get_json(app: &axum::Router, token: &str, path: &str) -> (StatusCode, Value) {
    let (status, bytes) = request(app, token, "GET", path, "application/json", Vec::new()).await;
    let value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, value)
}

#[tokio::test(flavor = "multi_thread")]
async fn import_routes_and_field_sets_put_are_database_gated() {
    let Some((url, database, pool)) = scratch().await else {
        eprintln!("skip: WMS_TEST_CONNECTION is not set");
        return;
    };
    let migrations = scratch_migrations();
    let result = std::panic::AssertUnwindSafe(async {
        wms_server::migrations::apply(&pool, &migrations)
            .await
            .expect("apply real migrations");
        verify(&pool, &url).await
    })
    .catch_unwind()
    .await;
    drop(pool);
    database.cleanup().await;
    let _ = result.expect("import + field-set write contract");
}

async fn verify(pool: &PgPool, database_url: &str) -> Result<(), String> {
    let org_id: i64 = db::query_scalar::<_, i64>(
        "INSERT INTO org(code, name) VALUES ('IMP', 'Import test') RETURNING id",
    )
    .fetch_one(pool)
    .await
    .expect("insert organisation");
    let admin_id = insert_admin(pool, org_id).await;
    let project_id: i64 = db::query_scalar::<_, i64>(
        "INSERT INTO project(org_id, code, name, field_sets)
         VALUES ($1, 'IMP', 'Imports', '{}'::jsonb) RETURNING id",
    )
    .bind(org_id)
    .fetch_one(pool)
    .await
    .expect("insert project");
    // The stage-import template names D-101/J-01. A joint is defined by the
    // weld map, never by the event ledger, so seed the register row first.
    let batch_id: i64 = db::query_scalar(
        "INSERT INTO qac_import_batch (project_id, dataset_kind, source_name, source_sha256,
         source_sheet, project_code, row_count, mapping_revision, created_by, updated_by)
         VALUES ($1, 'WeldMap', 'seed', 'seed', 'Sheet1', 'IMP', 1, 'map-test', $2, $2)
         RETURNING id",
    )
    .bind(project_id)
    .bind(admin_id)
    .fetch_one(pool)
    .await
    .expect("seed weld map batch");
    db::query(
        "INSERT INTO weld_map_row (project_id, weld_map_drawing_no, joint_no, piece_mark_no,
         batch_id, created_at, updated_at) VALUES ($1, 'D-101', 'J-01', 'P-101', $2, now(), now())",
    )
    .bind(project_id)
    .bind(batch_id)
    .execute(pool)
    .await
    .expect("seed weld map joint");
    // The certificate template names Nguyen Van A; a qualification is always
    // credited to a person in the same organisation.
    db::query(
        "INSERT INTO welder (org_id, name, status, created_at, updated_at, version)
         VALUES ($1, 'Nguyen Van A', 'Active', now(), now(), 1)",
    )
    .bind(org_id)
    .execute(pool)
    .await
    .expect("seed welder for certificate import");
    // The stage template's example row is a Welding verdict; the append-only
    // ledger refuses it unless the earlier stages already passed.
    for stage in ["Cutting", "Dimension", "FitUp"] {
        db::query(
            "INSERT INTO joint_stage_event (project_id, weld_map_drawing_no, joint_no, stage,
             status, event_date, created_at, created_by)
             VALUES ($1, 'D-101', 'J-01', $2, 'Passed', '2026-01-01', now(), $3)",
        )
        .bind(project_id)
        .bind(stage)
        .bind(admin_id)
        .execute(pool)
        .await
        .expect("seed earlier stage");
    }
    let tokens = wms_server::auth::Sessions::new(pool)
        .sign_in("admin", TEST_PASSWORD, None)
        .await
        .expect("admin signs in");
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
    let token = &tokens.access_token;

    // Field sets: a stale version is a 409, a valid edit bumps the project
    // version and is visible on the next read.
    let put = |version: i32| {
        json!({
            "version": version,
            "hiddenColumns": [],
            "customFields": [
                { "key": "batch", "label": "Batch", "type": "Text", "order": 1 },
            ],
        })
    };
    for (version, expected) in [(1, StatusCode::OK), (1, StatusCode::CONFLICT)] {
        let body = serde_json::to_vec(&put(version)).expect("serialize");
        let (status, bytes) = request(
            &app,
            token,
            "PUT",
            "/api/v1/projects/IMP/field-sets/Material",
            "application/json",
            body,
        )
        .await;
        assert_eq!(status, expected, "field-set PUT version {version}");
        let value: Value = serde_json::from_slice(&bytes).expect("JSON");
        if expected == StatusCode::OK {
            assert_eq!(value["version"], json!(2));
            assert_eq!(value["customFields"][0]["key"], "batch");
        } else {
            assert_eq!(value["error"]["code"], "conflict");
        }
    }
    let (status, current) = get_json(&app, token, "/api/v1/projects/IMP/field-sets/Material").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(current["customFields"][0]["key"], "batch");

    // Every import starts from the server's OWN template: the same bytes the
    // desktop downloads, fed back through the multipart write path.
    let cases: [(&str, &str, &str); 5] = [
        (
            "/api/v1/projects/IMP/materials:export?template=true",
            "/api/v1/projects/IMP/materials:import",
            "material_item",
        ),
        (
            "/api/v1/projects/IMP/drawings:export?template=true",
            "/api/v1/projects/IMP/drawings:import",
            "drawing",
        ),
        (
            "/api/v1/projects/IMP/joint-stages:export?template=true",
            "/api/v1/projects/IMP/joint-stages:import",
            "joint_stage_event",
        ),
        (
            "/api/v1/certificates:export?template=true",
            "/api/v1/certificates:import",
            "certificate",
        ),
        (
            "/api/v1/projects/IMP/qc/inspections:export?template=true",
            "/api/v1/projects/IMP/qc/inspections:import",
            "qc_inspection",
        ),
    ];
    for (export_path, import_path, table) in cases {
        let (status, template) = request(
            &app,
            token,
            "GET",
            export_path,
            "application/json",
            Vec::new(),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "template {export_path}");
        let (content_type, body) = multipart(&template);
        let (status, bytes) = request(&app, token, "POST", import_path, &content_type, body).await;
        let answer: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        if import_path.contains("/qc/") {
            // The untouched QC template names WM-EXAMPLE/J-1, deliberately not
            // in this project's weld map. The contract says the whole file is
            // refused with a row error and nothing is written.
            assert_eq!(
                status,
                StatusCode::UNPROCESSABLE_ENTITY,
                "{import_path}: {answer}"
            );
            let row_errors = answer["error"]["rowErrors"]
                .as_object()
                .expect("import_failed rowErrors object");
            assert!(
                row_errors.values().any(|message| message
                    .as_str()
                    .is_some_and(|text| text.contains("weld map"))),
                "{import_path}: {answer}"
            );
            continue;
        }
        assert_eq!(status, StatusCode::OK, "{import_path}: {answer}");
        let rows = answer["rowCount"].as_i64().unwrap_or(0);
        assert!(rows > 0, "{import_path}: {answer}");
        let stored: i64 = db::query_scalar(&format!("SELECT count(*) FROM {table}"))
            .fetch_one(pool)
            .await
            .expect("count imported rows");
        assert!(stored > 0, "{import_path} wrote no {table} row");
    }
    // Weld Map has no export template: build the canonical header and one
    // complete row with the same Grid shape the parser sees from a workbook.
    let required = [
        ("ProjectCode", "IMP"),
        ("FacilityCode", "FAC"),
        ("AFCDrawingNo", "AFC-1"),
        ("AFCSheet", "1"),
        ("AFCRev", "A"),
        ("WeldMapDrawingNo", "WM-1"),
        ("WMSheet", "1"),
        ("WMRev", "A"),
        ("PieceMarkNo", "P-1"),
        ("PieceDescription", "Plate"),
        ("PieceMat", "S355"),
        ("PieceMarkNo02", "P-2"),
        ("PieceDescriptionNo02", "Plate 2"),
        ("Piece2Mat", "S355"),
        ("Piece2Cat", "C"),
        ("JointNo", "J-9"),
        ("WeldType", "BW"),
        ("UTLAMPercent", "100"),
        ("UTPercent", "100"),
        ("MTPercent", "0"),
        ("RTPercent", "0"),
        ("PTPercent", "0"),
        ("PAUTPercent", "0"),
        ("WPSNo", "WPS-1"),
    ];
    let values: std::collections::BTreeMap<&str, &str> = required.into_iter().collect();
    let header: Vec<Option<String>> = wms_core::project_control::COLUMNS
        .iter()
        .map(|name| Some((*name).to_string()))
        .collect();
    let row: Vec<Option<String>> = wms_core::project_control::COLUMNS
        .iter()
        .map(|name| values.get(name).map(|value| (*value).to_string()))
        .collect();
    let grid = wms_core::imports::Grid {
        sheet_name: "Weld Map".to_string(),
        rows: vec![
            wms_core::imports::GridRow {
                source_row: 1,
                cells: header,
            },
            wms_core::imports::GridRow {
                source_row: 2,
                cells: row,
            },
        ],
    };
    let workbook = wms_file::write_grid(&grid.sheet_name, &grid).expect("weld map workbook");
    let (content_type, body) = multipart(&workbook);
    let (status, bytes) = request(
        &app,
        token,
        "POST",
        "/api/v1/projects/IMP/weld-map-rows:import",
        &content_type,
        body,
    )
    .await;
    let answer: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    assert_eq!(status, StatusCode::OK, "weld map import: {answer}");
    let batches: i64 = db::query_scalar(
        "SELECT count(*) FROM qac_import_batch WHERE dataset_kind = 'WeldMap' AND project_id = $1",
    )
    .bind(project_id)
    .fetch_one(pool)
    .await
    .expect("count weld map batches");
    assert_eq!(batches, 2, "the seed batch plus the imported one");

    // A QC row for a joint that IS in the weld map must import, and the success
    // body must be the register ImportReport shape the desktop decodes. The
    // untouched template above proves the refusal; this proves the accept.
    let qc_header: Vec<Option<String>> = [
        "WeldMapDrawingNo",
        "JointNo",
        "Method",
        "RequestDate",
        "Inspector",
    ]
    .iter()
    .map(|name| Some((*name).to_string()))
    .collect();
    let qc_row: Vec<Option<String>> = ["WM-1", "J-9", "VT", "2026-12-01", "Import test"]
        .iter()
        .map(|value| Some((*value).to_string()))
        .collect();
    let qc_grid = wms_core::imports::Grid {
        sheet_name: "Inspections".to_string(),
        rows: vec![
            wms_core::imports::GridRow {
                source_row: 1,
                cells: qc_header,
            },
            wms_core::imports::GridRow {
                source_row: 2,
                cells: qc_row,
            },
        ],
    };
    let workbook = wms_file::write_grid("Inspections", &qc_grid).expect("QC workbook");
    let (content_type, body) = multipart(&workbook);
    let (status, bytes) = request(
        &app,
        token,
        "POST",
        "/api/v1/projects/IMP/qc/inspections:import",
        &content_type,
        body,
    )
    .await;
    let answer: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    assert_eq!(status, StatusCode::OK, "QC import: {answer}");
    assert_eq!(answer["rowCount"], 1, "QC import report: {answer}");
    assert!(
        answer.get("created").is_some() && answer.get("updated").is_some(),
        "the QC import must use the register ImportReport shape: {answer}"
    );
    let imported: i64 = db::query_scalar(
        "SELECT count(*) FROM qc_inspection
         WHERE project_id = $1 AND weld_map_drawing_no = 'WM-1' AND joint_no = 'J-9'",
    )
    .bind(project_id)
    .fetch_one(pool)
    .await
    .expect("count imported QC rows");
    assert_eq!(imported, 1, "the real-joint QC row must be stored");

    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn register_import_chunks_keep_present_columns_and_counts() {
    let Some((url, database, pool)) = scratch().await else {
        eprintln!("skip: WMS_TEST_CONNECTION is not set");
        return;
    };
    let migrations = scratch_migrations();
    let result = std::panic::AssertUnwindSafe(async {
        wms_server::migrations::apply(&pool, &migrations)
            .await
            .expect("apply real migrations");
        chunk_contract(&pool, &url).await
    })
    .catch_unwind()
    .await;
    drop(pool);
    database.cleanup().await;
    let _ = result.expect("chunked register import contract");
}

fn workbook(headers: &[&str], rows: &[&[&str]]) -> Vec<u8> {
    let mut grid_rows = vec![wms_core::imports::GridRow {
        source_row: 1,
        cells: headers.iter().map(|h| Some((*h).to_string())).collect(),
    }];
    for (index, row) in rows.iter().enumerate() {
        grid_rows.push(wms_core::imports::GridRow {
            source_row: index + 2,
            cells: row.iter().map(|v| Some((*v).to_string())).collect(),
        });
    }
    wms_file::write_grid(
        "Sheet1",
        &wms_core::imports::Grid {
            sheet_name: "Sheet1".into(),
            rows: grid_rows,
        },
    )
    .expect("workbook")
}

async fn chunk_contract(pool: &PgPool, database_url: &str) -> Result<(), String> {
    let org_id: i64 = db::query_scalar::<_, i64>(
        "INSERT INTO org(code, name) VALUES ('CHK', 'Chunk test') RETURNING id",
    )
    .fetch_one(pool)
    .await
    .expect("org");
    let admin_id = insert_admin(pool, org_id).await;
    let project_id: i64 = db::query_scalar::<_, i64>(
        "INSERT INTO project(org_id, code, name, field_sets)
         VALUES ($1, 'CHK', 'Chunks', '{}'::jsonb) RETURNING id",
    )
    .bind(org_id)
    .fetch_one(pool)
    .await
    .expect("project");
    db::query(
        "INSERT INTO welder (org_id, name, status, created_at, updated_at, version)
         VALUES ($1, 'Nguyen Van A', 'Active', now(), now(), 1)",
    )
    .bind(org_id)
    .execute(pool)
    .await
    .expect("welder");
    let _ = admin_id;
    let tokens = wms_server::auth::Sessions::new(pool)
        .sign_in("admin", TEST_PASSWORD, None)
        .await
        .expect("sign in");
    let app = routes::router(wms_server::AppState::new(
        pool.clone(),
        Config {
            database_url: database_url.into(),
            bind: "127.0.0.1:0".into(),
            migrations_dir: "db/migrations".into(),
            enable_writes: true,
        },
    ));
    let token = &tokens.access_token;

    // Materials: create two heats, then update one with only heat+qty present.
    let materials = workbook(
        &["Heat no", "MTC no", "Description", "Qty", "Unit"],
        &[
            &["H-1", "MTC-1", "Plate 10mm", "5", "pcs"],
            &["H-2", "MTC-2", "Plate 12mm", "6", "pcs"],
        ],
    );
    let (content_type, body) = multipart(&materials);
    let (status, bytes) = request(
        &app,
        token,
        "POST",
        "/api/v1/projects/CHK/materials:import",
        &content_type,
        body,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    let answer: Value = serde_json::from_slice(&bytes).expect("json");
    assert_eq!(answer["created"], json!(2), "{answer}");
    assert_eq!(answer["updated"], json!(0), "{answer}");

    let partial = workbook(&["Heat no", "Qty", "Unit"], &[&["H-1", "9", "pcs"]]);
    let (content_type, body) = multipart(&partial);
    let (status, bytes) = request(
        &app,
        token,
        "POST",
        "/api/v1/projects/CHK/materials:import",
        &content_type,
        body,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    let answer: Value = serde_json::from_slice(&bytes).expect("json");
    assert_eq!(answer["created"], json!(0), "{answer}");
    assert_eq!(answer["updated"], json!(1), "{answer}");
    let (qty, description, version): (String, String, i32) = db::query_as(
        "SELECT qty::text, description, version FROM material_item
         WHERE project_id = $1 AND heat_no = 'H-1'",
    )
    .bind(project_id)
    .fetch_one(pool)
    .await
    .expect("material row");
    assert_eq!(qty, "9", "the file carried qty");
    assert_eq!(
        description, "Plate 10mm",
        "the absent description must survive"
    );
    assert_eq!(version, 2, "one update");

    // Drawings: create, then update the title only.
    let drawings = workbook(
        &["Number", "Revision", "Title", "Discipline"],
        &[&["D-1", "A", "Original title", "Piping"]],
    );
    let (content_type, body) = multipart(&drawings);
    let (status, bytes) = request(
        &app,
        token,
        "POST",
        "/api/v1/projects/CHK/drawings:import",
        &content_type,
        body,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    let partial = workbook(
        &["Number", "Revision", "Title"],
        &[&["D-1", "A", "New title"]],
    );
    let (content_type, body) = multipart(&partial);
    let (status, bytes) = request(
        &app,
        token,
        "POST",
        "/api/v1/projects/CHK/drawings:import",
        &content_type,
        body,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    let answer: Value = serde_json::from_slice(&bytes).expect("json");
    assert_eq!(answer["updated"], json!(1), "{answer}");
    let (title, discipline): (String, String) = db::query_as(
        "SELECT title, discipline FROM drawing
         WHERE project_id = $1 AND number = 'D-1' AND revision = 'A'",
    )
    .bind(project_id)
    .fetch_one(pool)
    .await
    .expect("drawing row");
    assert_eq!(title, "New title");
    assert_eq!(discipline, "Piping", "the absent discipline must survive");

    // Certificates: two new rows in one chunked insert.
    let certificates = workbook(
        &[
            "Welder",
            "Code",
            "Discipline",
            "Process",
            "Position",
            "Date of test",
            "Valid until",
        ],
        &[
            &[
                "Nguyen Van A",
                "C-1",
                "Structural",
                "SMAW",
                "3G",
                "2026-01-01",
                "2026-06-30",
            ],
            &[
                "Nguyen Van A",
                "C-2",
                "Structural",
                "SMAW",
                "4G",
                "2026-01-01",
                "2026-06-30",
            ],
        ],
    );
    let (content_type, body) = multipart(&certificates);
    let (status, bytes) = request(
        &app,
        token,
        "POST",
        "/api/v1/certificates:import",
        &content_type,
        body,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    let answer: Value = serde_json::from_slice(&bytes).expect("json");
    assert_eq!(answer["created"], json!(2), "{answer}");
    let stored: i64 = db::query_scalar("SELECT count(*) FROM certificate WHERE org_id = $1")
        .bind(org_id)
        .fetch_one(pool)
        .await
        .expect("certificate count");
    assert_eq!(stored, 2);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn data_control_export_edit_import_round_trip() {
    let Some((url, database, pool)) = scratch().await else {
        eprintln!("skip: WMS_TEST_CONNECTION is not set");
        return;
    };
    let migrations = scratch_migrations();
    let result = std::panic::AssertUnwindSafe(async {
        wms_server::migrations::apply(&pool, &migrations)
            .await
            .expect("apply real migrations");
        data_control_round_trip(&pool, &url).await
    })
    .catch_unwind()
    .await;
    drop(pool);
    database.cleanup().await;
    let _ = result.expect("data control round trip");
}

async fn data_control_round_trip(pool: &PgPool, database_url: &str) -> Result<(), String> {
    let org_id: i64 = db::query_scalar::<_, i64>(
        "INSERT INTO org(code, name) VALUES ('DC', 'Data control') RETURNING id",
    )
    .fetch_one(pool)
    .await
    .expect("org");
    let admin_id = insert_admin(pool, org_id).await;
    let project_id: i64 = db::query_scalar::<_, i64>(
        "INSERT INTO project(org_id, code, name, field_sets)
         VALUES ($1, 'DC', 'Data control', '{}'::jsonb) RETURNING id",
    )
    .bind(org_id)
    .fetch_one(pool)
    .await
    .expect("project");
    let batch_id: i64 = db::query_scalar(
        "INSERT INTO qac_import_batch (project_id, dataset_kind, source_name, source_sha256,
         source_sheet, project_code, row_count, mapping_revision, created_by, updated_by)
         VALUES ($1, 'WeldMap', 'seed', 'seed', 'Sheet1', 'DC', 1, 'map-test', $2, $2)
         RETURNING id",
    )
    .bind(project_id)
    .bind(admin_id)
    .fetch_one(pool)
    .await
    .expect("batch");
    db::query(
        "INSERT INTO weld_map_row (project_id, weld_map_drawing_no, joint_no, piece_mark_no,
         facility_code, batch_id, created_at, updated_at, version)
         VALUES ($1, 'D-1', 'J-1', 'P-1', 'YARD', $2, now(), now(), 1)",
    )
    .bind(project_id)
    .bind(batch_id)
    .execute(pool)
    .await
    .expect("weld map row");

    let tokens = wms_server::auth::Sessions::new(pool)
        .sign_in("admin", TEST_PASSWORD, None)
        .await
        .expect("sign in");
    let app = routes::router(wms_server::AppState::new(
        pool.clone(),
        Config {
            database_url: database_url.into(),
            bind: "127.0.0.1:0".into(),
            migrations_dir: "db/migrations".into(),
            enable_writes: true,
        },
    ));
    let token = &tokens.access_token;

    // 1. Export the 104-column workbook.
    let (status, bytes) = request(
        &app,
        token,
        "GET",
        "/api/v1/projects/DC/data-control:export",
        "application/json",
        Vec::new(),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    let mut grid = wms_file::read_sheet(&bytes, None).expect("exported workbook");
    let header = &grid.rows[0].cells;
    let facility_column = header
        .iter()
        .position(|cell| cell.as_deref() == Some("Facility"))
        .expect("Facility column");
    let position_column = header
        .iter()
        .position(|cell| cell.as_deref() == Some("Weld Position"))
        .expect("Weld Position column");
    assert_eq!(grid.rows.len(), 2, "one header + one joint");
    assert_eq!(grid.rows[1].cells[facility_column].as_deref(), Some("YARD"));
    grid.rows[1].cells[facility_column] = Some("YARD-EDIT".into());
    grid.rows[1].cells[position_column] = Some("5G".into());
    let edited = wms_file::write_grid(&grid.sheet_name, &grid).expect("edited workbook");

    // 2. Import the edited bytes; metadata only, one row.
    let (content_type, body) = multipart(&edited);
    let (status, bytes) = request(
        &app,
        token,
        "POST",
        "/api/v1/projects/DC/data-control:import",
        &content_type,
        body,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    let answer: Value = serde_json::from_slice(&bytes).expect("import answer");
    assert_eq!(answer["rowCount"], json!(1), "{answer}");

    // 3. Read the grid back: the edited cells survived the round trip.
    let (status, body) = get_json(
        &app,
        token,
        "/api/v1/projects/DC/data-control?page=1&pageSize=10",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let row = body["items"]
        .as_array()
        .and_then(|items| items.first())
        .expect("data control row");
    assert_eq!(row["values"]["facility"], json!("YARD-EDIT"));
    assert_eq!(row["values"]["weldPosition"], json!("5G"));
    db::query(
        "INSERT INTO weld_map_row (project_id, weld_map_drawing_no, joint_no, batch_id)
         VALUES ($1, 'D-1', 'J-2', $2)",
    )
    .bind(project_id)
    .bind(batch_id)
    .execute(pool)
    .await
    .unwrap();
    let shared: i64 = db::query_scalar(
        "INSERT INTO report_document (project_id, kind, report_no, notes)
         VALUES ($1, 'Summary', 'SR-WORKBOOK', 'verified shared decision') RETURNING id",
    )
    .bind(project_id)
    .fetch_one(pool)
    .await
    .unwrap();
    db::query(
        "INSERT INTO report_document_joint (project_id, report_id, weld_map_drawing_no, joint_no)
         VALUES ($1, $2, 'D-1', 'J-1'), ($1, $2, 'D-1', 'J-2')",
    )
    .bind(project_id)
    .bind(shared)
    .execute(pool)
    .await
    .unwrap();
    wms_server::qc_data::invalidate_all();

    let (status, bytes) = request(
        &app,
        token,
        "GET",
        "/api/v1/projects/DC/data-control:export",
        "application/json",
        Vec::new(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let mut shared_grid = wms_file::read_sheet(&bytes, None).unwrap();
    let header = &shared_grid.rows[0].cells;
    let summary = header
        .iter()
        .position(|cell| cell.as_deref() == Some("Summary Remark"))
        .unwrap();
    let report_number = header
        .iter()
        .position(|cell| cell.as_deref() == Some("Summary Report No."))
        .unwrap();
    assert_eq!(shared_grid.rows.len(), 3);
    for row in &shared_grid.rows[1..] {
        assert_eq!(row.cells[report_number].as_deref(), Some("SR-WORKBOOK"));
        assert_eq!(
            row.cells[summary].as_deref(),
            Some("verified shared decision")
        );
    }
    let unchanged = wms_file::write_grid(&shared_grid.sheet_name, &shared_grid).unwrap();
    let (content_type, input) = multipart(&unchanged);
    let (ok, answer) = request(
        &app,
        token,
        "POST",
        "/api/v1/projects/DC/data-control:import",
        &content_type,
        input,
    )
    .await;
    assert_eq!(ok, StatusCode::OK, "{}", String::from_utf8_lossy(&answer));

    shared_grid.rows[1].cells[summary] = Some("stale workbook decision".into());
    shared_grid.rows[1].cells[facility_column] = Some("must roll back".into());
    let changed = wms_file::write_grid(&shared_grid.sheet_name, &shared_grid).unwrap();
    let (content_type, input) = multipart(&changed);
    let (refused, payload) = request(
        &app,
        token,
        "POST",
        "/api/v1/projects/DC/data-control:import",
        &content_type,
        input,
    )
    .await;
    assert_eq!(
        refused,
        StatusCode::UNPROCESSABLE_ENTITY,
        "{}",
        String::from_utf8_lossy(&payload)
    );
    let error: Value = serde_json::from_slice(&payload).unwrap();
    assert!(
        error["error"]["rowErrors"]["2"]
            .as_str()
            .unwrap()
            .contains("SR-WORKBOOK")
    );
    let note: String = db::query_scalar("SELECT notes FROM report_document WHERE id = $1")
        .bind(shared)
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(note, "verified shared decision");
    let facility: String = db::query_scalar(
        "SELECT facility_code FROM weld_map_row WHERE project_id=$1 AND joint_no='J-1'",
    )
    .bind(project_id)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(facility, "YARD-EDIT");
    Ok(())
}
