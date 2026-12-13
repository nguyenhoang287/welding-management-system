//! Database-gated contract tests for the Rust server's public read surface.
//!
//! These tests pin response shapes independently of the .NET reference. They use
//! an isolated PostgreSQL database and the repository's real migrations, so the
//! same gate remains useful after the reference server is removed.

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode};
use futures_util::FutureExt;
use serde_json::Value;
use tower::util::ServiceExt;
use wms_server::auth::Sessions;
use wms_server::config::Config;
use wms_server::db::{self, PgPool};
use wms_server::routes;
use wms_server::security;

const TEST_PASSWORD: &str = "Read-contract-test-password-1!A";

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
            "wms_read_contract_{}_{}",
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
async fn migrations_are_idempotent_and_leave_the_contract_schema() {
    let Some((_url, database, pool)) = scratch().await else {
        eprintln!("skip: WMS_TEST_CONNECTION is not set");
        return;
    };
    let migrations = scratch_migrations();
    let result = std::panic::AssertUnwindSafe(async {
        let applied = wms_server::migrations::apply(&pool, &migrations)
            .await
            .expect("apply real migrations");
        assert_eq!(applied.len(), migrations.len());
        let second = wms_server::migrations::apply(&pool, &migrations)
            .await
            .expect("re-apply real migrations");
        assert!(second.is_empty(), "the migration ledger must be idempotent");

        let table_count: i64 = db::query_scalar(
            "SELECT count(*) FROM information_schema.tables WHERE table_schema = 'public' AND table_type = 'BASE TABLE'",
        )
        .fetch_one(&pool)
        .await
        .expect("count public tables");
        assert_eq!(table_count, 61, "the contract schema must stay complete");
        let ledger_count: i64 = db::query_scalar("SELECT count(*) FROM schema_migration")
            .fetch_one(&pool)
            .await
            .expect("count migration ledger rows");
        assert_eq!(ledger_count, migrations.len() as i64);
        Ok::<(), ()>(())
    })
    .catch_unwind()
    .await;

    drop(pool);
    database.cleanup().await;
    let _ = result.expect("migration contract");
}

#[tokio::test(flavor = "multi_thread")]
async fn every_read_endpoint_keeps_its_public_shape() {
    let Some((url, database, pool)) = scratch().await else {
        eprintln!("skip: WMS_TEST_CONNECTION is not set");
        return;
    };
    let migrations = scratch_migrations();
    let result = std::panic::AssertUnwindSafe(async {
        wms_server::migrations::apply(&pool, &migrations)
            .await
            .expect("apply real migrations");
        verify_read_contract(&pool, &url)
            .await
            .expect("read endpoint contract");
        Ok::<(), ()>(())
    })
    .catch_unwind()
    .await;

    drop(pool);
    database.cleanup().await;
    let _ = result.expect("read endpoint contract");
}

#[tokio::test(flavor = "multi_thread")]
async fn migration_0042_refuses_to_drop_existing_legacy_rows() {
    let Some((_url, database, pool)) = scratch().await else {
        eprintln!("skip: WMS_TEST_CONNECTION is not set");
        return;
    };
    let result = std::panic::AssertUnwindSafe(async {
        let migrations = scratch_migrations();
        let boundary = migrations
            .iter()
            .position(|m| m.id.starts_with("0042_"))
            .unwrap();
        wms_server::migrations::apply(&pool, &migrations[..boundary])
            .await
            .unwrap();
        let project = scratch_project(&pool).await;
        db::query("INSERT INTO item(project_id, code, kind) VALUES ($1, 'LEGACY-1', 'Joint')")
            .bind(project)
            .execute(&pool)
            .await
            .unwrap();
        let error = wms_server::migrations::apply(&pool, &migrations)
            .await
            .expect_err("legacy records must stop the destructive migration");
        assert!(matches!(
            error,
            wms_server::migrations::MigrationError::LegacyDataPresent
        ));
        let intact: i64 = db::query_scalar("SELECT count(*) FROM item WHERE code = 'LEGACY-1'")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(intact, 1);
        let applied: bool = db::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM schema_migration WHERE id LIKE '0042_%')",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(!applied);
    })
    .catch_unwind()
    .await;
    drop(pool);
    database.cleanup().await;
    result.expect("legacy upgrade guard");
}

async fn scratch_project(pool: &PgPool) -> i64 {
    let org: i64 = db::query_scalar(
        "INSERT INTO org(code, name) VALUES ('MIG', 'Migration fixture') RETURNING id",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    db::query_scalar(
        "INSERT INTO project(org_id, code, name, client, location, site, id_prefix, id_width, cert_no_prefix, cert_no_width)
         VALUES ($1, 'MIG', 'Migration fixture', 'Client', 'Location', 'Site', 'J', 4, 'C', 5) RETURNING id"
    ).bind(org).fetch_one(pool).await.unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn weld_map_wps_links_only_approved_revisions_and_flags_unknown_numbers() {
    let Some((_url, database, pool)) = scratch().await else {
        eprintln!("skip: WMS_TEST_CONNECTION is not set");
        return;
    };
    let result = std::panic::AssertUnwindSafe(async {
        wms_server::migrations::apply(&pool, &scratch_migrations()).await.unwrap();
        let project = scratch_project(&pool).await;
        let batch: i64 = db::query_scalar(
            "INSERT INTO qac_import_batch(project_id, dataset_kind, source_name, source_sha256, source_sheet, project_code, row_count, mapping_revision)
             VALUES ($1, 'WeldMap', 'fixture.xlsx', $2, 'Sheet1', 'MIG', 1, 'r1') RETURNING id"
        ).bind(project).bind("0".repeat(64)).fetch_one(&pool).await.unwrap();
        let document: i64 = db::query_scalar(
            "INSERT INTO wps_document(project_id, wps_no) VALUES ($1, 'WPS-1') RETURNING id"
        ).bind(project).fetch_one(&pool).await.unwrap();
        let approved: i64 = db::query_scalar(
            "INSERT INTO wps_revision(project_id, wps_document_id, revision, title, status)
             VALUES ($1, $2, 'A', 'Approved revision', 'Approved') RETURNING id"
        ).bind(project).bind(document).fetch_one(&pool).await.unwrap();
        db::query(
            "INSERT INTO wps_revision(project_id, wps_document_id, revision, title, status)
             VALUES ($1, $2, 'B', 'New draft', 'Draft')"
        ).bind(project).bind(document).execute(&pool).await.unwrap();
        let row: i64 = db::query_scalar(
            "INSERT INTO weld_map_row(project_id, weld_map_drawing_no, joint_no, piece_mark_no, batch_id, wps_no)
             VALUES ($1, 'WM-1', 'J-1', 'P-1', $2, 'WPS-1') RETURNING id"
        ).bind(project).bind(batch).fetch_one(&pool).await.unwrap();
        let linked: (Option<i64>, bool) = db::query_as(
            "SELECT wps_revision_id, wps_needs_review FROM joint WHERE project_id = $1"
        ).bind(project).fetch_one(&pool).await.unwrap();
        assert_eq!(linked, (Some(approved), false));
        db::query("UPDATE weld_map_row SET wps_no = 'UNKNOWN' WHERE id = $1")
            .bind(row).execute(&pool).await.unwrap();
        let review: (Option<i64>, bool, String) = db::query_as(
            "SELECT wps_revision_id, wps_needs_review, wps_no_raw FROM joint WHERE project_id = $1"
        ).bind(project).fetch_one(&pool).await.unwrap();
        assert_eq!(review, (None, true, "UNKNOWN".to_string()));
    }).catch_unwind().await;
    drop(pool);
    database.cleanup().await;
    result.expect("weld-map WPS projection");
}

async fn verify_read_contract(pool: &PgPool, database_url: &str) -> Result<(), String> {
    let suffix = uuid::Uuid::new_v4().simple().to_string();
    let org_id: i64 = db::query_scalar(
        "INSERT INTO org(code, name) VALUES ($1, 'Read contract org') RETURNING id",
    )
    .bind(format!("RC-{suffix}"))
    .fetch_one(pool)
    .await
    .expect("insert organisation");
    let user_id: i64 = db::query_scalar(
        "INSERT INTO app_user(org_id, username, display_name, password_hash, role)
         VALUES ($1, $2, $2, $3, 'Admin') RETURNING id",
    )
    .bind(org_id)
    .bind(format!("admin-{suffix}"))
    .bind(security::hash_password(TEST_PASSWORD, 1_000))
    .fetch_one(pool)
    .await
    .expect("insert user");
    let project_id: i64 = db::query_scalar(
        "INSERT INTO project(org_id, code, name, client, location, site,
                             id_prefix, id_width, cert_no_prefix, cert_no_width)
         VALUES ($1, $2, $2, 'Fixture client', 'Fixture location', 'Fixture site',
                 'J', 4, 'C', 5) RETURNING id",
    )
    .bind(org_id)
    .bind(format!("RC-{suffix}"))
    .fetch_one(pool)
    .await
    .expect("insert project");
    let project_code = format!("RC-{suffix}");

    let role_id: i64 = db::query_scalar(
        "INSERT INTO app_role(key, name) VALUES ($1, 'Read contract viewer') RETURNING id",
    )
    .bind(format!("read-contract-viewer-{suffix}"))
    .fetch_one(pool)
    .await
    .expect("insert role");
    for key in [
        "project.view",
        "production.view",
        "material.view",
        "drawing.view",
        "welder.view",
        "certificate.view",
        "audit.view",
        "weldmap.edit",
        "quality.edit",
        "wps.view",
    ] {
        db::query("INSERT INTO app_role_permission(role_id, permission_key) VALUES ($1, $2)")
            .bind(role_id)
            .bind(key)
            .execute(pool)
            .await
            .expect("grant read permission");
    }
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

    let batch_id: i64 = db::query_scalar(
        "INSERT INTO qac_import_batch
            (project_id, dataset_kind, source_name, source_sha256, source_sheet,
             project_code, row_count, mapping_revision)
         VALUES ($1, 'WeldMap', 'contract.xlsx', $2, 'Sheet1', $3, 1, 'r1')
         RETURNING id",
    )
    .bind(project_id)
    .bind("0".repeat(64))
    .bind(&project_code)
    .fetch_one(pool)
    .await
    .expect("insert import batch");
    db::query(
        "INSERT INTO weld_map_row
            (project_id, weld_map_drawing_no, joint_no, piece_mark_no, batch_id)
         VALUES ($1, 'WM-1', 'J-1', 'P-1', $2)",
    )
    .bind(project_id)
    .bind(batch_id)
    .execute(pool)
    .await
    .expect("insert joint");
    db::query(
        "INSERT INTO qac_source_row
            (project_id, batch_id, source_row, piece_mark_no, fields_json)
         VALUES ($1, $2, 2, 'P-1', '{}'::jsonb)",
    )
    .bind(project_id)
    .bind(batch_id)
    .execute(pool)
    .await
    .expect("insert source snapshot");
    db::query(
        "INSERT INTO joint_stage_event
            (project_id, weld_map_drawing_no, joint_no, stage, status, event_date, created_by)
         VALUES ($1, 'WM-1', 'J-1', 'Cutting', 'Passed', $2, $3)",
    )
    .bind(project_id)
    .bind(chrono::Local::now().date_naive())
    .bind(user_id)
    .execute(pool)
    .await
    .expect("insert stage event");
    let material_id: i64 = db::query_scalar(
        "INSERT INTO material_item(project_id, heat_no, description, created_by)
         VALUES ($1, $2, 'Fixture material', $3) RETURNING id",
    )
    .bind(project_id)
    .bind(format!("HEAT-{suffix}"))
    .bind(user_id)
    .fetch_one(pool)
    .await
    .expect("insert material");
    db::query(
        "INSERT INTO drawing(project_id, number, revision, title, created_by)
         VALUES ($1, $2, 'A', 'Fixture drawing', $3)",
    )
    .bind(project_id)
    .bind(format!("DWG-{suffix}"))
    .bind(user_id)
    .execute(pool)
    .await
    .expect("insert drawing");
    let wps_document_id: i64 = db::query_scalar(
        "INSERT INTO wps_document(project_id, wps_no, subcontractor, created_by)
         VALUES ($1, $2, 'SUPPLYBASE', $3) RETURNING id",
    )
    .bind(project_id)
    .bind(format!("WPS-{suffix}"))
    .bind(user_id)
    .fetch_one(pool)
    .await
    .expect("insert WPS head");
    let approved_revision_id: i64 = db::query_scalar(
        "INSERT INTO wps_revision
            (project_id, wps_document_id, revision, title, discipline, process,
             thickness_range, status, created_by)
         VALUES ($1, $2, 'A', 'Approved root pass', 'Structural', 'GTAW/FCAW',
                 '3-20 mm', 'Approved', $3)
         RETURNING id",
    )
    .bind(project_id)
    .bind(wps_document_id)
    .bind(user_id)
    .fetch_one(pool)
    .await
    .expect("insert approved WPS revision");
    db::query(
        "INSERT INTO wps_revision
            (project_id, wps_document_id, revision, title, discipline, process, status, created_by)
         VALUES ($1, $2, 'B', 'Draft fill pass', 'Structural', 'SMAW/FCAW', 'Draft', $3)",
    )
    .bind(project_id)
    .bind(wps_document_id)
    .bind(user_id)
    .execute(pool)
    .await
    .expect("insert draft WPS revision");
    db::query(
        "INSERT INTO wps_file
            (project_id, wps_revision_id, kind, original_name, rel_path, extension,
             size_bytes, sha256, created_by)
         VALUES ($1, $2, 'PrimaryPdf', 'wps-a.pdf', 'wps/a.pdf', 'pdf', 1024, $3, $4)",
    )
    .bind(project_id)
    .bind(approved_revision_id)
    .bind("a".repeat(64))
    .bind(user_id)
    .execute(pool)
    .await
    .expect("insert WPS file");
    let welder_id: i64 = db::query_scalar(
        "INSERT INTO welder(org_id, name, status) VALUES ($1, $2, 'Active') RETURNING id",
    )
    .bind(org_id)
    .bind(format!("Welder {suffix}"))
    .fetch_one(pool)
    .await
    .expect("insert welder");
    db::query(
        "INSERT INTO certificate
            (org_id, welder_id, discipline, process, position, code,
             date_of_test, valid_until, origin)
         VALUES ($1, $2, 'WPS', 'SMAW', '1G', $3, $4, $5, 'External')",
    )
    .bind(org_id)
    .bind(welder_id)
    .bind(format!("CERT-{suffix}"))
    .bind(chrono::Local::now().date_naive())
    .bind(chrono::Local::now().date_naive() + chrono::Duration::days(30))
    .execute(pool)
    .await
    .expect("insert certificate");
    db::query(
        "INSERT INTO audit_log(org_id, entity, entity_id, action, diff_json, actor_id)
         VALUES ($1, 'ReadContract', $2, 'Created', '{}'::jsonb, $3)",
    )
    .bind(org_id)
    .bind(project_id.to_string())
    .bind(user_id)
    .execute(pool)
    .await
    .expect("insert audit");

    let username = format!("admin-{suffix}");
    let tokens = Sessions::new(pool)
        .sign_in(&username, TEST_PASSWORD, None)
        .await
        .expect("sign in");
    let app = routes::router(wms_server::AppState::new(
        pool.clone(),
        Config {
            database_url: database_url.into(),
            bind: "127.0.0.1:0".into(),
            migrations_dir: "db/migrations".into(),
            enable_writes: false,
        },
    ));

    let me = get_json(&app, &tokens.access_token, "/api/v1/me").await;
    assert_object(
        &me,
        &[
            "id",
            "orgId",
            "username",
            "displayName",
            "role",
            "authenticationMethod",
            "projectCodes",
            "can",
        ],
    );

    let projects = get_json(&app, &tokens.access_token, "/api/v1/projects").await;
    assert_object(&projects, &["items", "total"]);
    assert_eq!(projects["total"], 1);
    assert_object(
        &projects["items"][0],
        &[
            "id",
            "code",
            "name",
            "client",
            "location",
            "site",
            "idPrefix",
            "idWidth",
            "certNoPrefix",
            "certNoWidth",
            "version",
        ],
    );

    let project = get_json(
        &app,
        &tokens.access_token,
        &format!("/api/v1/projects/{project_code}"),
    )
    .await;
    assert_object(
        &project,
        &[
            "id",
            "code",
            "name",
            "client",
            "location",
            "site",
            "idPrefix",
            "idWidth",
            "certNoPrefix",
            "certNoWidth",
            "version",
        ],
    );

    let dashboard = get_json(
        &app,
        &tokens.access_token,
        &format!("/api/v1/projects/{project_code}/dashboard"),
    )
    .await;
    assert_object(
        &dashboard,
        &[
            "projectCode",
            "projectName",
            "client",
            "location",
            "today",
            "generatedAtUtc",
            "pipeline",
            "alerts",
        ],
    );
    assert_object(
        &dashboard["pipeline"],
        &[
            "totalJoints",
            "notStarted",
            "inProgress",
            "done",
            "unresolvedFailures",
            "stalled",
            "stages",
            "stalledJoints",
            "unresolvedFailureJoints",
        ],
    );
    assert_eq!(dashboard["pipeline"]["totalJoints"], 1);

    let joints = get_json(
        &app,
        &tokens.access_token,
        &format!("/api/v1/projects/{project_code}/joint-production?page=1&pageSize=25"),
    )
    .await;
    assert_object(
        &joints,
        &[
            "items",
            "page",
            "pageSize",
            "total",
            "pageCount",
            "hasMore",
            "isEmpty",
        ],
    );
    assert_eq!(joints["total"], 1);

    // The read-only Weld Summary must have the same joint count and expose the
    // derived holder + seven stage cells on the wire.
    let summary = get_json(
        &app,
        &tokens.access_token,
        &format!("/api/v1/projects/{project_code}/weld-summary?page=1&pageSize=25"),
    )
    .await;
    assert_object(
        &summary,
        &[
            "items",
            "page",
            "pageSize",
            "total",
            "pageCount",
            "hasMore",
            "isEmpty",
        ],
    );
    assert_eq!(summary["total"], 1);
    let summary_row = &summary["items"][0];
    assert_object(
        summary_row,
        &[
            "weldMapDrawingNo",
            "jointNo",
            "stages",
            "currentStage",
            "holder",
            "rework",
            "allPassed",
            "anyFailed",
            "qcMethods",
            "qcComplete",
            "openHoldCount",
        ],
    );
    assert_eq!(summary_row["holder"], "Qc");
    assert_eq!(summary_row["currentStage"], "Dimension");
    // Like the Production pivot, only RECORDED stages travel on the wire; the
    // screen fills the untouched steps from the seven-step catalogue.
    assert_eq!(summary_row["stages"].as_array().unwrap().len(), 1);
    assert_eq!(summary_row["openHoldCount"], 0);

    // QC Data Control is catalogue-driven: every one of the customer's 104
    // columns must be present, even when the fact behind it is blank.
    let data_control = get_json(
        &app,
        &tokens.access_token,
        &format!("/api/v1/projects/{project_code}/data-control?page=1&pageSize=25"),
    )
    .await;
    assert_object(
        &data_control,
        &[
            "items",
            "page",
            "pageSize",
            "total",
            "pageCount",
            "hasMore",
            "isEmpty",
        ],
    );
    assert_eq!(data_control["total"], 1);
    let control_row = &data_control["items"][0];
    assert_object(
        control_row,
        &["weldMapId", "drawingNo", "jointNo", "version", "values"],
    );
    assert_eq!(control_row["drawingNo"], "WM-1");
    assert_eq!(control_row["jointNo"], "J-1");
    assert_eq!(control_row["version"], 1);
    let values = control_row["values"].as_object().expect("values object");
    assert_eq!(values.len(), 104);
    assert_eq!(values["drawingNo"], "WM-1");
    assert_eq!(values["jointNo"], "J-1");
    assert_eq!(values["status"], "Not Complete");
    assert_eq!(values["errorStatus"], "1");
    assert!(
        values["errorInfo"]
            .as_str()
            .unwrap()
            .contains("Missing WPS")
    );

    // The grid saves changed cells through PATCH. The write router is a
    // separate instance because the read app deliberately has writes off.
    let write_app = routes::router(wms_server::AppState::new(
        pool.clone(),
        Config {
            database_url: "postgres://unused".into(),
            bind: "127.0.0.1:0".into(),
            migrations_dir: "db/migrations".into(),
            enable_writes: true,
        },
    ));
    let patch_body = serde_json::json!({
        "drawingNo": "WM-1",
        "jointNo": "J-1",
        "version": 1,
        "values": {
            "weldPosition": "5G",
            "summaryReportNo": "WS-1",
            "summaryReportDate": "02/12/2026"
        }
    });
    let patched = write_app
        .clone()
        .oneshot(
            Request::builder()
                .method("PATCH")
                .uri(format!("/api/v1/projects/{project_code}/data-control/rows"))
                .header("authorization", format!("Bearer {}", tokens.access_token))
                .header("content-type", "application/json")
                .header("idempotency-key", uuid::Uuid::new_v4().to_string())
                .body(Body::from(patch_body.to_string()))
                .expect("patch request"),
        )
        .await
        .expect("patch response");
    assert_eq!(patched.status(), StatusCode::OK);
    let patched_body = to_bytes(patched.into_body(), usize::MAX)
        .await
        .expect("patch body");
    let patched_row: Value = serde_json::from_slice(&patched_body).expect("patch row json");
    assert_eq!(patched_row["values"]["weldPosition"], "5G");
    assert_eq!(patched_row["values"]["summaryReportNo"], "WS-1");
    assert_eq!(patched_row["values"]["summaryReportDate"], "02/12/2026");
    assert_eq!(patched_row["version"], 2);

    let after_patch = get_json(
        &write_app,
        &tokens.access_token,
        &format!("/api/v1/projects/{project_code}/data-control?page=1&pageSize=25"),
    )
    .await;
    assert_eq!(after_patch["items"][0]["values"]["weldPosition"], "5G");

    // LAM is a UT lamination check: the percentage makes a UT examination
    // mandatory, and the customer's Lamination report document is the other
    // half of the same requirement. One grid cell without the other is Not
    // Complete, and the reason travels in Error Info.
    let lam_patch = write_app
        .clone()
        .oneshot(
            Request::builder()
                .method("PATCH")
                .uri(format!("/api/v1/projects/{project_code}/data-control/rows"))
                .header("authorization", format!("Bearer {}", tokens.access_token))
                .header("content-type", "application/json")
                .header("idempotency-key", uuid::Uuid::new_v4().to_string())
                .body(Body::from(
                    serde_json::json!({
                        "drawingNo": "WM-1",
                        "jointNo": "J-1",
                        "version": 2,
                        "values": { "lamRate": "1" }
                    })
                    .to_string(),
                ))
                .expect("lam request"),
        )
        .await
        .expect("lam response");
    assert_eq!(lam_patch.status(), StatusCode::OK);
    let lam_body = to_bytes(lam_patch.into_body(), usize::MAX)
        .await
        .expect("lam body");
    let lam_row: Value = serde_json::from_slice(&lam_body).expect("lam row json");
    assert_eq!(lam_row["values"]["lamFlag"], "x", "{lam_row:?}");
    assert_eq!(lam_row["values"]["status"], "Not Complete");
    assert!(
        lam_row["values"]["errorInfo"]
            .as_str()
            .unwrap_or_default()
            .contains("Missing lamination report"),
        "a required LAM must name the missing document: {lam_row:?}"
    );

    let report_patch = write_app
        .clone()
        .oneshot(
            Request::builder()
                .method("PATCH")
                .uri(format!("/api/v1/projects/{project_code}/data-control/rows"))
                .header("authorization", format!("Bearer {}", tokens.access_token))
                .header("content-type", "application/json")
                .header("idempotency-key", uuid::Uuid::new_v4().to_string())
                .body(Body::from(
                    serde_json::json!({
                        "drawingNo": "WM-1",
                        "jointNo": "J-1",
                        "version": 3,
                        "values": { "laminationReportNo": "LAM-1" }
                    })
                    .to_string(),
                ))
                .expect("lamination report request"),
        )
        .await
        .expect("lamination report response");
    assert_eq!(report_patch.status(), StatusCode::OK);
    let report_body = to_bytes(report_patch.into_body(), usize::MAX)
        .await
        .expect("lamination report body");
    let report_row: Value = serde_json::from_slice(&report_body).expect("report row json");
    assert!(
        !report_row["values"]["errorInfo"]
            .as_str()
            .unwrap_or_default()
            .contains("Missing lamination report"),
        "linking the Lamination report clears the blocker: {report_row:?}"
    );

    let settings = get_json(
        &app,
        &tokens.access_token,
        &format!("/api/v1/projects/{project_code}/weld-map-settings"),
    )
    .await;
    assert_object(&settings, &["version", "settings"]);
    assert_eq!(
        settings["settings"]["columns"].as_array().unwrap().len(),
        34
    );
    assert_eq!(settings["settings"]["schemaVersion"], 1);

    let weld_rows = get_json(
        &app,
        &tokens.access_token,
        &format!("/api/v1/projects/{project_code}/weld-map-rows?page=1&pageSize=25"),
    )
    .await;
    assert_object(
        &weld_rows,
        &[
            "items",
            "page",
            "pageSize",
            "total",
            "pageCount",
            "hasMore",
            "isEmpty",
        ],
    );
    assert_eq!(weld_rows["total"], 1);
    assert_eq!(weld_rows["items"][0]["weldMapDrawingNo"], "WM-1");

    let batches = get_json(
        &app,
        &tokens.access_token,
        &format!("/api/v1/projects/{project_code}/qac-batches?page=1&pageSize=25"),
    )
    .await;
    assert_object(
        &batches,
        &[
            "items",
            "page",
            "pageSize",
            "total",
            "pageCount",
            "hasMore",
            "isEmpty",
        ],
    );
    assert_eq!(batches["total"], 1);
    assert_object(
        &batches["items"][0],
        &[
            "id",
            "datasetKind",
            "sourceName",
            "sourceSha256",
            "sourceSheet",
            "projectCode",
            "rowCount",
            "mappingRevision",
            "importedAt",
            "createdBy",
        ],
    );

    let source_rows = get_json(
        &app,
        &tokens.access_token,
        &format!("/api/v1/qac-batches/{batch_id}/rows?page=1&pageSize=25"),
    )
    .await;
    assert_object(
        &source_rows,
        &[
            "items",
            "page",
            "pageSize",
            "total",
            "pageCount",
            "hasMore",
            "isEmpty",
        ],
    );
    assert_eq!(source_rows["total"], 1);
    assert_eq!(source_rows["items"][0]["sourceRow"], 2);

    let materials = get_json(
        &app,
        &tokens.access_token,
        &format!("/api/v1/projects/{project_code}/materials?page=1&pageSize=25"),
    )
    .await;
    assert_object(
        &materials,
        &[
            "items",
            "page",
            "pageSize",
            "total",
            "pageCount",
            "hasMore",
            "isEmpty",
        ],
    );
    assert_eq!(materials["total"], 1);
    let material = get_json(
        &app,
        &tokens.access_token,
        &format!("/api/v1/materials/{material_id}"),
    )
    .await;
    assert!(material.is_object());

    let drawings = get_json(
        &app,
        &tokens.access_token,
        &format!("/api/v1/projects/{project_code}/drawings?page=1&pageSize=25"),
    )
    .await;
    assert_object(
        &drawings,
        &[
            "items",
            "page",
            "pageSize",
            "total",
            "pageCount",
            "hasMore",
            "isEmpty",
        ],
    );
    assert_eq!(drawings["total"], 1);

    // The WPS list shows the APPROVED revision even when a newer draft exists,
    // and carries its file count.
    let wps = get_json(
        &app,
        &tokens.access_token,
        &format!("/api/v1/projects/{project_code}/wps?page=1&pageSize=25"),
    )
    .await;
    assert_object(
        &wps,
        &[
            "items",
            "page",
            "pageSize",
            "total",
            "pageCount",
            "hasMore",
            "isEmpty",
        ],
    );
    assert_eq!(wps["total"], 1);
    let wps_row = &wps["items"][0];
    assert_object(
        wps_row,
        &[
            "id",
            "wpsNo",
            "subcontractor",
            "revisionId",
            "revision",
            "process",
            "discipline",
            "status",
            "fileCount",
            "hasPrimaryPdf",
            "remark",
            "version",
        ],
    );
    assert_eq!(wps_row["revision"], "A");
    assert_eq!(wps_row["status"], "Approved");
    assert_eq!(wps_row["process"], "GTAW/FCAW");
    assert_eq!(wps_row["subcontractor"], "SUPPLYBASE");
    assert_eq!(wps_row["fileCount"], 1);
    assert_eq!(wps_row["hasPrimaryPdf"], true);

    let wps_detail = get_json(
        &app,
        &tokens.access_token,
        &format!("/api/v1/wps/{wps_document_id}"),
    )
    .await;
    assert_object(
        &wps_detail,
        &["id", "wpsNo", "subcontractor", "version", "revisions"],
    );
    let revisions = wps_detail["revisions"].as_array().expect("revisions");
    assert_eq!(revisions.len(), 2);
    assert_eq!(revisions[0]["status"], "Approved");
    assert_eq!(revisions[0]["files"].as_array().expect("files").len(), 1);
    assert_eq!(revisions[1]["status"], "Draft");

    let welders = get_json(
        &app,
        &tokens.access_token,
        "/api/v1/welders?page=1&pageSize=25",
    )
    .await;
    assert_object(
        &welders,
        &[
            "items",
            "page",
            "pageSize",
            "total",
            "pageCount",
            "hasMore",
            "isEmpty",
        ],
    );
    assert_eq!(welders["total"], 1);
    let welders_page_two = get_json(
        &app,
        &tokens.access_token,
        "/api/v1/welders?page=2&pageSize=5",
    )
    .await;
    assert_object(
        &welders_page_two,
        &[
            "items",
            "page",
            "pageSize",
            "total",
            "pageCount",
            "hasMore",
            "isEmpty",
        ],
    );

    let certificates = get_json(
        &app,
        &tokens.access_token,
        "/api/v1/certificates?page=1&pageSize=25",
    )
    .await;
    assert_object(
        &certificates,
        &[
            "items",
            "page",
            "pageSize",
            "total",
            "pageCount",
            "hasMore",
            "isEmpty",
        ],
    );
    assert_eq!(certificates["total"], 1);

    for path in [
        "/api/v1/audit?page=1&pageSize=5",
        "/api/v1/audit",
        "/api/v1/audit?pageSize=0",
    ] {
        let audit = get_json(&app, &tokens.access_token, path).await;
        assert_object(
            &audit,
            &[
                "items",
                "page",
                "pageSize",
                "total",
                "pageCount",
                "hasMore",
                "isEmpty",
            ],
        );
    }

    let anonymous = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/projects")
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("response");
    assert_eq!(anonymous.status(), StatusCode::UNAUTHORIZED);

    Ok(())
}

fn assert_object(value: &Value, keys: &[&str]) {
    let object = value
        .as_object()
        .unwrap_or_else(|| panic!("expected object, got {value}"));
    for key in keys {
        assert!(object.contains_key(*key), "missing key '{key}' in {value}");
    }
}

async fn get_json(app: &Router, token: &str, path: &str) -> Value {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(path)
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("response");
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    assert_eq!(
        status,
        StatusCode::OK,
        "request failed: {path}: {}",
        String::from_utf8_lossy(&bytes)
    );
    serde_json::from_slice(&bytes).unwrap()
}
