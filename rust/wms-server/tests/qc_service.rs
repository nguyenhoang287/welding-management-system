//! Database-gated integration test for the QC evidence handlers.
//!
//! <para>The test builds its own scratch database, applies the repository's real
//! migrations (0011–0020 include the append-only triggers, the 0020 report
//! uniqueness and the 0019 job-approval guard), and drives the QC handlers
//! through real HTTP requests on a router that mounts ONLY the QC routes —
//! the rest of the server's surface is not this test's business. It never
//! touches the shared development database. Set `WMS_TEST_CONNECTION` to a
//! PostgreSQL connection string whose role may create databases; without it
//! the test skips, exactly like the production and materials write tests.</para>
//!
//! <para>The scenario walks one joint through the whole contract: create →
//! result → defect → repair (qualification write gate) → re-exam → hold →
//! release → summary → job approval with a frozen snapshot, plus the fences
//! around it: cross-org 404, membership/permission 403, maker-checker on both
//! the hold and the job, once-guards, the 0020 report uniqueness, and the
//! audit trail's actor column. Register exports are real workbooks and approved
//! snapshot reports are rendered in all three supported formats.</para>

use std::sync::{Arc, RwLock};

use axum::body::{Body, to_bytes};
use axum::http::{Request as HttpRequest, StatusCode};
use futures_util::FutureExt;
use serde_json::{Value, json};
use tower::util::ServiceExt;
use wms_server::AppState;
use wms_server::auth::CurrentUser;
use wms_server::config::Config;
use wms_server::db::{self, PgPool};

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
        self.name = format!("wms_qc_test_{}", uuid::Uuid::new_v4().simple());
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

/// The identity the NEXT request carries. Real requests resolve this from a
/// bearer token; the router here mounts the QC routes directly, so the
/// injected `Option<CurrentUser>` extension is the honest stand-in for the
/// authenticate middleware — same shape, same handler contract.
type CurrentUserHandle = Arc<RwLock<Option<CurrentUser>>>;

fn as_user(handle: &CurrentUserHandle, user: CurrentUser) {
    *handle.write().expect("user lock") = Some(user);
}

fn person(id: i64, org_id: i64, role: &str, projects: &[&str]) -> CurrentUser {
    CurrentUser {
        id,
        org_id,
        username: format!("user{id}"),
        display_name: if role == "Admin" {
            "Admin".to_string()
        } else {
            "Viewer".to_string()
        },
        role: role.to_string(),
        project_codes: projects.iter().map(|code| (*code).to_string()).collect(),
    }
}

/// The QC surface, registered the way `routes.rs` must register it: the
/// `:{verb}` operations capture the WHOLE last segment (`{tail}`), because
/// matchit refuses a parameter with a static suffix in one segment —
/// "Dynamic suffixes are not currently supported" — and panics AT ROUTER
/// CONSTRUCTION, not per request. The client-facing URLs below are the
/// contract URLs (`…/inspections/12:result`); the tail extractors in `qc`
/// read the id and verb apart.
fn qc_router(state: AppState, current: CurrentUserHandle) -> axum::Router {
    use axum::routing::{get, post};

    axum::Router::new()
        .route(
            "/api/v1/projects/{code}/qc/inspections",
            get(wms_server::qc::list_qc_inspections).post(wms_server::qc::create_qc_inspection),
        )
        .route(
            "/api/v1/projects/{code}/qc/inspections/{tail}",
            post(wms_server::qc::record_qc_inspection_result),
        )
        .route(
            "/api/v1/projects/{code}/qc/inspections/{id}/defects",
            get(wms_server::qc::list_qc_inspection_defects)
                .post(wms_server::qc::add_qc_inspection_defect),
        )
        .route(
            "/api/v1/projects/{code}/qc/inspections/{id}/repairs",
            post(wms_server::qc::create_qc_repair),
        )
        .route(
            "/api/v1/projects/{code}/qc/holds",
            get(wms_server::qc::list_qc_holds).post(wms_server::qc::set_qc_hold),
        )
        .route(
            "/api/v1/projects/{code}/qc/holds/{tail}",
            post(wms_server::qc::release_qc_hold),
        )
        .route(
            "/api/v1/projects/{code}/qc/joints/{drawing_no}/{joint_no}/summary",
            get(wms_server::qc::get_joint_qc_summary),
        )
        .route(
            "/api/v1/projects/{code}/qc/repairs/{tail}",
            post(wms_server::qc::check_qc_repair_qualification),
        )
        .route(
            "/api/v1/projects/{code}/qc/jobs",
            post(wms_server::qc::prepare_qc_job_approval),
        )
        .route(
            "/api/v1/projects/{code}/qc/jobs/{tail}",
            get(wms_server::qc::get_qc_job_or_report).post(wms_server::qc::approve_qc_job),
        )
        .route(
            "/api/v1/projects/{code}/qc/amendments",
            post(wms_server::qc::propose_qc_amendment),
        )
        .route(
            "/api/v1/projects/{code}/qc/amendments/{tail}",
            post(wms_server::qc::apply_qc_amendment),
        )
        .route(
            "/api/v1/projects/{code}/qc/amendments/list",
            get(wms_server::qc::list_qc_amendments),
        )
        .route(
            "/api/v1/projects/{code}/qc/orphan-joints",
            get(wms_server::qc::list_qc_orphan_joints),
        )
        .route(
            "/api/v1/projects/{code}/qc/inspections:record",
            post(wms_server::qc::record_qc_inspection_report),
        )
        .route(
            "/api/v1/projects/{code}/qc/inspections:export",
            get(wms_server::qc::export_qc_inspections),
        )
        // The handler stack mirrors routes.rs: the permission map loads once
        // per request inside the idempotency wrapper, and the identity rides
        // outermost so both inner layers can see it.
        .layer(axum::middleware::from_fn_with_state(
            state.pool.clone(),
            wms_server::permission_gate::load_for_request,
        ))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            wms_server::idempotency::middleware,
        ))
        .layer(axum::middleware::from_fn(
            move |mut request: axum::extract::Request, next: axum::middleware::Next| {
                let current = current.clone();
                async move {
                    let user = current.read().expect("user lock").clone();
                    request.extensions_mut().insert(user);
                    next.run(request).await
                }
            },
        ))
        .with_state(state)
}

async fn send_json(
    app: &axum::Router,
    method: &str,
    path: &str,
    body: Value,
) -> (StatusCode, Value, bool) {
    send_json_keyed(app, &uuid::Uuid::new_v4().to_string(), method, path, body).await
}

async fn send_json_keyed(
    app: &axum::Router,
    key: &str,
    method: &str,
    path: &str,
    body: Value,
) -> (StatusCode, Value, bool) {
    let mut builder = HttpRequest::builder().method(method).uri(path);
    if !body.is_null() {
        builder = builder.header("content-type", "application/json");
    }
    let request = builder
        .header("idempotency-key", key)
        .body(Body::from(serde_json::to_vec(&body).expect("JSON request")))
        .expect("request");
    let response = app.clone().oneshot(request).await.expect("response");
    let status = response.status();
    let replay = response.headers().contains_key("idempotent-replay");
    let bytes = to_bytes(response.into_body(), 4 * 1024 * 1024)
        .await
        .expect("response body");
    let json = if bytes.is_empty() {
        json!({})
    } else {
        serde_json::from_slice(&bytes).expect("JSON response")
    };
    (status, json, replay)
}

async fn send_get(app: &axum::Router, path: &str) -> (StatusCode, Value) {
    let request = HttpRequest::builder()
        .method("GET")
        .uri(path)
        .body(Body::empty())
        .expect("request");
    let response = app.clone().oneshot(request).await.expect("response");
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 4 * 1024 * 1024)
        .await
        .expect("response body");
    let json = if bytes.is_empty() {
        json!({})
    } else {
        serde_json::from_slice(&bytes).expect("JSON response")
    };
    (status, json)
}

fn error_code(body: &Value) -> &str {
    body["error"]["code"].as_str().unwrap_or("")
}

async fn count(pool: &PgPool, sql: &str) -> i64 {
    db::query_scalar::<_, i64>(sql)
        .fetch_one(pool)
        .await
        .expect("count query")
}

#[tokio::test(flavor = "multi_thread")]
async fn qc_lifecycle_is_append_only_made_checked_and_org_fenced() {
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
    let _ = result.expect("qc service contract");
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
    let admin_id: i64 = db::query_scalar(
        "INSERT INTO app_user(org_id, username, display_name, role, password_hash)
         VALUES ($1, 'admin', 'Admin', 'Admin', 'x') RETURNING id",
    )
    .bind(org_id)
    .fetch_one(pool)
    .await
    .expect("insert admin");
    let checker_id: i64 = db::query_scalar(
        "INSERT INTO app_user(org_id, username, display_name, role, password_hash)
         VALUES ($1, 'checker', 'Checker', 'Admin', 'x') RETURNING id",
    )
    .bind(org_id)
    .fetch_one(pool)
    .await
    .expect("insert checker");
    let viewer_id: i64 = db::query_scalar(
        "INSERT INTO app_user(org_id, username, display_name, role, password_hash)
         VALUES ($1, 'viewer', 'Viewer', 'Operator', 'x') RETURNING id",
    )
    .bind(org_id)
    .fetch_one(pool)
    .await
    .expect("insert viewer");
    let outsider_id: i64 = db::query_scalar(
        "INSERT INTO app_user(org_id, username, display_name, role, password_hash)
         VALUES ($1, 'outsider', 'Outsider', 'Admin', 'x') RETURNING id",
    )
    .bind(other_org)
    .fetch_one(pool)
    .await
    .expect("insert outsider");

    let project_id: i64 = db::query_scalar(
        "INSERT INTO project(org_id, code, name) VALUES ($1, 'WM', 'Weld map') RETURNING id",
    )
    .bind(org_id)
    .fetch_one(pool)
    .await
    .expect("insert project");
    db::query_scalar::<_, i64>(
        "INSERT INTO project(org_id, code, name) VALUES ($1, 'OTHER-WM', 'Other') RETURNING id",
    )
    .bind(other_org)
    .fetch_one(pool)
    .await
    .expect("insert other project");

    // The viewer sees the project but carries only `quality.view` — every
    // write must answer 403 with the missing key named.
    let viewer_role: i64 = db::query_scalar(
        "INSERT INTO app_role(key, name) VALUES ('qc-viewer', 'QC viewer') RETURNING id",
    )
    .fetch_one(pool)
    .await
    .expect("insert role");
    db::query(
        "INSERT INTO app_role_permission(role_id, permission_key) VALUES ($1, 'quality.view')",
    )
    .bind(viewer_role)
    .execute(pool)
    .await
    .expect("grant quality.view");
    db::query(
        "INSERT INTO project_member(org_id, user_id, project_id, role_id) VALUES ($1, $2, $3, $4)",
    )
    .bind(org_id)
    .bind(viewer_id)
    .bind(project_id)
    .bind(viewer_role)
    .execute(pool)
    .await
    .expect("add viewer membership");

    // One joint, with RT required and the job requirements the qualification
    // gate reads: process/position/material/backing from extra_json and the
    // thickness from thickness_weld (the .NET columns are free text there).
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
    db::query(
        "INSERT INTO weld_map_row(project_id, weld_map_drawing_no, joint_no, piece_mark_no,
                                  batch_id, rt_percent, thickness_weld, extra_json)
         VALUES ($1, 'WM-1', 'J-1', 'P-1', $2, '100', '12', $3)",
    )
    .bind(project_id)
    .bind(batch_id)
    .bind(json!({
        "Process": "SMAW", "Position": "3G", "BaseMaterial": "S355", "Backing": "Backing"
    }))
    .execute(pool)
    .await
    .expect("insert joint");

    // A welder + WPS + certificate triple that is genuinely eligible at the
    // repair date: the qualification write gate must refuse repairs without
    // one and accept the repair that carries this one.
    let welder_id: i64 =
        db::query_scalar("INSERT INTO welder(org_id, name) VALUES ($1, 'Welder A') RETURNING id")
            .bind(org_id)
            .fetch_one(pool)
            .await
            .expect("insert welder");
    let wps_document_id: i64 = db::query_scalar(
        "INSERT INTO wps_document(project_id, wps_no) VALUES ($1, 'WPS-1') RETURNING id",
    )
    .bind(project_id)
    .fetch_one(pool)
    .await
    .expect("insert wps document");
    let wps_revision_id: i64 = db::query_scalar(
        "INSERT INTO wps_revision(project_id, wps_document_id, revision, title, process,
                                  \"position\", base_material, thickness_range, backing,
                                  issued_date, status)
         VALUES ($1, $2, 'A', 'Welding', 'SMAW', '3G', 'S355', '3-12', 'Backing',
                 '2026-01-01', 'Approved') RETURNING id",
    )
    .bind(project_id)
    .bind(wps_document_id)
    .fetch_one(pool)
    .await
    .expect("insert wps revision");
    let certificate_id: i64 = db::query_scalar(
        "INSERT INTO certificate(org_id, welder_id, discipline, process, \"position\", code,
                                 base_metal, thickness_range, backing, date_of_test, valid_until)
         VALUES ($1, $2, 'Welding', 'SMAW', '3G', 'C-1', 'S355', '3-12', 'Backing',
                 '2026-01-01', '2026-12-31') RETURNING id",
    )
    .bind(org_id)
    .bind(welder_id)
    .fetch_one(pool)
    .await
    .expect("insert certificate");

    // P3: the project read model is cached per project and invalidated by writes.
    let first = wms_server::qc_data::load(pool, project_id)
        .await
        .expect("first read-model load");
    let second = wms_server::qc_data::load(pool, project_id)
        .await
        .expect("second read-model load");
    assert!(
        std::sync::Arc::ptr_eq(&first, &second),
        "the second read must hit the project cache"
    );
    wms_server::qc_data::invalidate_all();
    let third = wms_server::qc_data::load(pool, project_id)
        .await
        .expect("third read-model load");
    assert!(
        !std::sync::Arc::ptr_eq(&first, &third),
        "a write must drop the cached read model"
    );

    let admin = person(admin_id, org_id, "Admin", &["WM"]);
    let checker = person(checker_id, org_id, "Admin", &["WM"]);
    let viewer = person(viewer_id, org_id, "Operator", &["WM"]);
    let outsider = person(outsider_id, other_org, "Admin", &["OTHER-WM"]);

    let current: CurrentUserHandle = Arc::new(RwLock::new(None));
    as_user(&current, admin.clone());
    let app = qc_router(
        AppState::new(
            pool.clone(),
            Config {
                database_url: url.into(),
                bind: "127.0.0.1:0".into(),
                migrations_dir: "db/migrations".into(),
                enable_writes: true,
            },
        ),
        current.clone(),
    );

    let base = "/api/v1/projects/WM/qc";

    // ---------------------------------------------------------------- reads
    let (status, body) = send_get(&app, &format!("{base}/inspections")).await;
    assert_eq!(status, StatusCode::OK, "{body:?}");
    assert_eq!(body["total"], 0);
    assert_eq!(body["page"], 1);
    assert_eq!(body["pageSize"], 200);
    assert_eq!(body["isEmpty"], true);

    // --------------------------------------------------------------- create
    let create = json!({
        "weldMapDrawingNo": "WM-1", "jointNo": "J-1", "method": "RT",
        "requestDate": "2026-11-20", "requestNo": "R-1",
        "inspector": "Inspector A", "coveragePercent": 50.0
    });
    let key = uuid::Uuid::new_v4().to_string();
    let replay_body = create.clone();
    let (status, body, _replay) =
        send_json_keyed(&app, &key, "POST", &format!("{base}/inspections"), create).await;
    assert_eq!(status, StatusCode::CREATED, "{body:?}");
    assert_eq!(body["outcome"], "Committed");
    assert_eq!(body["data"]["result"], "Pending");
    assert_eq!(body["data"]["method"], "RT");
    assert_eq!(body["data"]["createdByName"], "Admin");
    let inspection_1 = body["data"]["id"].as_i64().expect("inspection id");

    // A replay with the same key and bytes returns the STORED response — the
    // append-only evidence layer has no version to protect it, so the
    // idempotency record is the only thing between a retry and a double fact.
    let replay_request = HttpRequest::builder()
        .method("POST")
        .uri(format!("{base}/inspections"))
        .header("content-type", "application/json")
        .header("idempotency-key", key)
        .body(Body::from(
            serde_json::to_vec(&replay_body).expect("JSON request"),
        ))
        .unwrap();
    let replayed = app.clone().oneshot(replay_request).await.expect("response");
    assert_eq!(replayed.status(), StatusCode::CREATED);
    assert!(replayed.headers().contains_key("idempotent-replay"));
    let replayed_bytes = to_bytes(replayed.into_body(), 1024 * 1024).await.unwrap();
    let replayed_json: Value = serde_json::from_slice(&replayed_bytes).unwrap();
    assert_eq!(replayed_json["data"]["id"], inspection_1);
    assert_eq!(count(pool, "SELECT count(*) FROM qc_inspection").await, 1);

    // ---------------------------------------------------------------- result
    let (status, body, _) = send_json(
        &app,
        "POST",
        &format!("{base}/inspections/{inspection_1}:result"),
        json!({
            "inspectionId": inspection_1, "inspectionDate": "2026-11-24",
            "reportNo": "RT-1", "result": "Reject", "inspector": "Inspector A"
        }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body:?}");
    assert_eq!(body["data"]["result"], "Reject");
    let result_1 = body["data"]["resultInspectionId"]
        .as_i64()
        .expect("result id");
    assert!(result_1 > 0, "the inspection links to a result fact");
    // Two different tables have independent sequences: id 1 in `qc_inspection`
    // and id 1 in `qc_inspection_result` are not the same row. The fact of a
    // separate append is proved by the result table's row count, not by
    // comparing ids from different sequences.
    assert_eq!(
        count(pool, "SELECT count(*) FROM qc_inspection_result").await,
        1
    );

    // The report-number registry is ONE namespace: a report document may not
    // reuse a number that already belongs to an inspection result. The DB
    // trigger raises 23505 instead of silently keeping both.
    let cross = db::query(
        "INSERT INTO report_document (project_id, kind, report_no, created_by, updated_by)
         VALUES ($1, 'Summary', 'RT-1', $2, $2)",
    )
    .bind(project_id)
    .bind(admin_id)
    .execute(pool)
    .await;
    assert!(
        cross.is_err(),
        "a report document must not reuse a result report number"
    );

    // One result per attempt: the once-guard is a rule refusal (422), never
    // a version conflict, because append-only evidence has no version.
    let (status, body, _) = send_json(
        &app,
        "POST",
        &format!("{base}/inspections/{inspection_1}:result"),
        json!({
            "inspectionId": inspection_1, "inspectionDate": "2026-11-25",
            "reportNo": "RT-2", "result": "Accept",
            "acceptanceStandard": "AWS D1.1", "acceptanceClause": "6.9"
        }),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body:?}");
    assert_eq!(error_code(&body), "rejected_by_rule");
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("already has a result")
    );

    // A body that names a different inspection than the URL is refused
    // before any gate, with the mismatch named on the field.
    let (status, body, _) = send_json(
        &app,
        "POST",
        &format!("{base}/inspections/9999:result"),
        json!({
            "inspectionId": inspection_1, "inspectionDate": "2026-11-25",
            "result": "Pending"
        }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body:?}");
    assert_eq!(error_code(&body), "validation_failed");
    assert_eq!(
        body["error"]["fieldErrors"]["inspectionId"],
        "Inspection id must match the URL."
    );

    // The report number is unique per project, compared the way the 0020
    // index keys it: trimmed and case-folded. " rt-1 " IS "RT-1".
    let (status, body, _) = send_json(
        &app,
        "POST",
        &format!("{base}/inspections"),
        json!({
            "weldMapDrawingNo": "WM-1", "jointNo": "J-1", "method": "RT",
            "requestDate": "2026-11-27"
        }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body:?}");
    let inspection_2 = body["data"]["id"].as_i64().expect("inspection id");
    let (status, body, _) = send_json(
        &app,
        "POST",
        &format!("{base}/inspections/{inspection_2}:result"),
        json!({
            "inspectionId": inspection_2, "inspectionDate": "2026-11-27",
            "reportNo": " rt-1 ", "result": "Accept",
            "acceptanceStandard": "AWS D1.1", "acceptanceClause": "6.9"
        }),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body:?}");
    assert_eq!(error_code(&body), "unique_violation");
    assert!(
        body["error"]["fieldErrors"]["reportNo"]
            .as_str()
            .unwrap()
            .contains("rt-1"),
        "{body:?}"
    );

    // A genuinely new report number is accepted, so the duplicate refusal is
    // about the key, not about the attempt.
    let (status, body, _) = send_json(
        &app,
        "POST",
        &format!("{base}/inspections/{inspection_2}:result"),
        json!({
            "inspectionId": inspection_2, "inspectionDate": "2026-11-27",
            "reportNo": "RT-2", "result": "Accept",
            "acceptanceStandard": "AWS D1.1", "acceptanceClause": "6.9"
        }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body:?}");
    assert_eq!(body["data"]["reportNo"], "RT-2");
    assert_eq!(body["data"]["notes"], serde_json::Value::Null);

    // A pending attempt must refuse a defect; the defect rides the RESULT
    // fact id, never the request id.
    let (status, body, _) = send_json(
        &app,
        "POST",
        &format!("{base}/inspections"),
        json!({
            "weldMapDrawingNo": "WM-1", "jointNo": "J-1", "method": "RT",
            "requestDate": "2026-11-26"
        }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body:?}");
    let inspection_3 = body["data"]["id"].as_i64().expect("inspection id");
    let (status, body, _) = send_json(
        &app,
        "POST",
        &format!("{base}/inspections/{inspection_3}/defects"),
        json!({"inspectionId": inspection_3, "defectType": "Porosity", "location": "Root"}),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body:?}");
    assert_eq!(error_code(&body), "rejected_by_rule");
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("result-bearing")
    );

    let (status, body, _) = send_json(
        &app,
        "POST",
        &format!("{base}/inspections/{inspection_1}/defects"),
        json!({
            "inspectionId": inspection_1, "defectType": "Porosity",
            "location": "Root", "size": 2.0, "length": 15.5, "unit": "mm"
        }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body:?}");
    assert_eq!(body["data"]["inspectionId"], result_1);
    assert_eq!(body["data"]["createdByName"], "Admin");

    let (status, body) =
        send_get(&app, &format!("{base}/inspections/{inspection_1}/defects")).await;
    assert_eq!(status, StatusCode::OK, "{body:?}");
    assert_eq!(body.as_array().expect("defects").len(), 1);
    assert_eq!(body[0]["defectType"], "Porosity");

    // ---------------------------------------------------------------- repair
    // The qualification gate is a WRITE gate: without a full eligible
    // certificate/WPS triple the repair is refused as NotJudged — missing
    // data can never be talked into a pass.
    let (status, body, _) = send_json(
        &app,
        "POST",
        &format!("{base}/inspections/{inspection_1}/repairs"),
        json!({
            "inspectionId": inspection_1, "repairDate": "2026-11-25",
            "requiredReexamMethod": "RT"
        }),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body:?}");
    assert_eq!(error_code(&body), "rejected_by_rule");
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap()
            .starts_with("Qualification NotJudged")
    );

    let (status, body, _) = send_json(
        &app,
        "POST",
        &format!("{base}/inspections/{inspection_1}/repairs"),
        json!({
            "inspectionId": inspection_1, "repairDate": "2026-11-25",
            "requiredReexamMethod": "RT", "welderId": welder_id,
            "wpsRevisionId": wps_revision_id, "certificateId": certificate_id
        }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body:?}");
    assert_eq!(body["data"]["welderName"], "Welder A");
    assert_eq!(body["data"]["wpsNo"], "WPS-1");
    assert_eq!(body["data"]["certificateCode"], "C-1");
    // The machine requirements line is NOT shown to the caller; with no
    // human notes the DTO reads null.
    assert_eq!(body["data"]["notes"], serde_json::Value::Null);
    let repair_id = body["data"]["id"].as_i64().expect("repair id");
    let stored_notes: String = db::query_scalar("SELECT notes FROM qc_repair WHERE id = $1")
        .bind(repair_id)
        .fetch_one(pool)
        .await
        .expect("stored notes");
    assert!(
        stored_notes.ends_with("\"backing\":\"Backing\"}"),
        "the weld-map requirements are frozen onto the repair: {stored_notes}"
    );

    // An open repair blocks an amendment of the result that opened it.
    let (status, body, _) = send_json(
        &app,
        "POST",
        &format!("{base}/amendments"),
        json!({
            "inspectionId": inspection_1,
            "reason": "correct the note",
            "notes": "amended while repair is open"
        }),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body:?}");
    assert_eq!(error_code(&body), "rejected_by_rule");

    // The re-exam must name the repair's required method; a wrong one is a
    // rule refusal before anything is written.
    let (status, body, _) = send_json(
        &app,
        "POST",
        &format!("{base}/inspections"),
        json!({
            "weldMapDrawingNo": "WM-1", "jointNo": "J-1", "method": "VT",
            "requestDate": "2026-11-26", "reexamRepairId": repair_id
        }),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body:?}");
    assert_eq!(error_code(&body), "rejected_by_rule");
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("re-examination by RT.")
    );

    let (status, body, _) = send_json(
        &app,
        "POST",
        &format!("{base}/inspections"),
        json!({
            "weldMapDrawingNo": "WM-1", "jointNo": "J-1", "method": "RT",
            "requestDate": "2026-11-26", "reexamRepairId": repair_id
        }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body:?}");
    assert_eq!(body["data"]["repairId"], repair_id);
    let reexam_id = body["data"]["id"].as_i64().expect("reexam id");
    assert_eq!(body["data"]["result"], "Pending");

    // The re-exam result closes the repair: the NULL → fact-id links are the
    // only mutations append-only evidence allows.
    let (status, body, _) = send_json(
        &app,
        "POST",
        &format!("{base}/inspections/{reexam_id}:result"),
        json!({
            "inspectionId": reexam_id, "inspectionDate": "2026-11-26",
            "reportNo": "RT-4", "result": "Accept",
            "acceptanceStandard": "AWS D1.1", "acceptanceClause": "6.9"
        }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body:?}");
    let reexam_result = body["data"]["resultInspectionId"].as_i64().expect("result");
    let linked_reexam: i64 =
        db::query_scalar("SELECT reexam_inspection_id FROM qc_repair WHERE id = $1")
            .bind(repair_id)
            .fetch_one(pool)
            .await
            .expect("linked reexam");
    assert_eq!(linked_reexam, reexam_id);
    let linked_reexam_result: Option<i64> =
        db::query_scalar("SELECT reexamines_repair_id FROM qc_inspection_result WHERE id = $1")
            .bind(reexam_result)
            .fetch_one(pool)
            .await
            .expect("reexam result repair link");
    assert_eq!(linked_reexam_result, Some(repair_id));

    // Amendments are maker-checker: the proposer cannot apply, a checker can;
    // a report number owned by another result is refused as a 422.
    let (status, proposed, _) = send_json(
        &app,
        "POST",
        &format!("{base}/amendments"),
        json!({
            "inspectionId": inspection_1,
            "reason": "correct the result note",
            "notes": "amended by a checker",
            "coveragePercent": 75
        }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{proposed:?}");
    let amendment_id = proposed["data"]["id"].as_i64().expect("amendment id");
    let (status, body, _) = send_json(
        &app,
        "POST",
        &format!("{base}/amendments/{amendment_id}:apply"),
        json!({"note": "self approval must fail"}),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body:?}");
    assert_eq!(error_code(&body), "rejected_by_rule");

    let (status, body, _) = send_json(
        &app,
        "POST",
        &format!("{base}/amendments"),
        json!({
            "inspectionId": inspection_1,
            "reason": "try a duplicate report number",
            "reportNo": "RT-2"
        }),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body:?}");
    assert_eq!(error_code(&body), "unique_violation");

    as_user(&current, checker.clone());
    let (status, applied, _) = send_json(
        &app,
        "POST",
        &format!("{base}/amendments/{amendment_id}:apply"),
        json!({"note": "checked and applied"}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{applied:?}");
    assert_eq!(applied["data"]["status"], "Applied");
    as_user(&current, admin.clone());

    let (status, second, _) = send_json(
        &app, "POST", &format!("{base}/amendments"),
        json!({"inspectionId": inspection_1, "reason": "correct another note", "notes": "second correction"}),
    ).await;
    assert_eq!(status, StatusCode::CREATED, "{second:?}");
    let second_id = second["data"]["id"].as_i64().unwrap();
    as_user(&current, checker.clone());
    let (status, second_applied, _) = send_json(
        &app,
        "POST",
        &format!("{base}/amendments/{second_id}:apply"),
        json!({"note": "second check"}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{second_applied:?}");
    let coverage: rust_decimal::Decimal = db::query_scalar(
        "SELECT r.amended_coverage FROM qc_inspection_effective_result r WHERE r.inspection_id = $1"
    ).bind(inspection_1).fetch_one(pool).await.unwrap();
    assert_eq!(coverage, rust_decimal::Decimal::new(75, 0));
    as_user(&current, admin.clone());

    // ---------------------------------------------------------------- holds
    let (status, body) = send_get(&app, &format!("{base}/joints/WM-1/J-1/summary")).await;
    assert_eq!(status, StatusCode::OK, "{body:?}");
    // The repair loop is closed, but this fixture deliberately leaves earlier
    // RT attempts without a result. The pure rule marks a method pending when
    // ANY attempt is pending, so the joint cannot be complete yet.
    assert_eq!(body["complete"], false, "{body:?}");
    assert_eq!(body["hasUnresolvedRejectOrRepair"], false, "{body:?}");
    assert_eq!(body["hasHold"], false);
    assert_eq!(body["openHoldCount"], 0);
    let rt_complete = body["methods"]
        .as_array()
        .unwrap()
        .iter()
        .find(|method| method["method"] == "RT")
        .expect("RT in summary");
    assert_eq!(rt_complete["complete"], false);

    as_user(&current, admin.clone());
    let (status, body, _) = send_json(
        &app,
        "POST",
        &format!("{base}/holds"),
        json!({"targetType": "Joint", "weldMapDrawingNo": "WM-1", "jointNo": "J-1",
               "reason": "Waiting for NCR"}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body:?}");
    assert_eq!(body["data"]["action"], "Set");
    let hold_id = body["data"]["id"].as_i64().expect("hold id");

    let (status, body) = send_get(&app, &format!("{base}/joints/WM-1/J-1/summary")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["hasHold"], true);
    assert_eq!(body["complete"], false, "an open hold stops the joint");
    assert_eq!(body["openHoldCount"], 1);

    // Maker-checker on the hold: the person who set it cannot release it.
    let (status, body, _) = send_json(
        &app,
        "POST",
        &format!("{base}/holds/{hold_id}:release"),
        json!({"holdId": hold_id, "reason": "self release attempt"}),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body:?}");
    assert_eq!(error_code(&body), "rejected_by_rule");
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("cannot release it")
    );

    as_user(&current, checker.clone());
    let (status, body, _) = send_json(
        &app,
        "POST",
        &format!("{base}/holds/{hold_id}:release"),
        json!({"holdId": hold_id}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body:?}");
    assert_eq!(body["data"]["action"], "Release");
    assert_eq!(body["data"]["holdId"], hold_id);
    // No reason given: the default release reason names the hold.
    assert_eq!(body["data"]["reason"], format!("Released hold {hold_id}."));

    // The release row deliberately carries no drawing/joint: the .NET release
    // INSERT keeps only `holdId`, so a coordinate-filtered list sees the Set.
    // The full event history has both facts.
    let (status, body) = send_get(&app, &format!("{base}/holds")).await;
    assert_eq!(status, StatusCode::OK, "{body:?}");
    assert_eq!(body["total"], 2, "one Set, one Release");
    let actions: Vec<&str> = body["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["action"].as_str().unwrap())
        .collect();
    assert!(
        actions.contains(&"Set") && actions.contains(&"Release"),
        "{actions:?}"
    );

    // ----------------------------------------------------------------- jobs
    as_user(&current, admin.clone());
    let (status, body, _) = send_json(
        &app,
        "POST",
        &format!("{base}/jobs"),
        json!({"targetType": "Joint", "weldMapDrawingNo": "WM-1", "jointNo": "J-1",
               "note": "Ready for review"}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body:?}");
    assert_eq!(body["data"]["status"], "Prepared");
    assert_eq!(
        body["data"]["snapshot"],
        json!([]),
        "nothing is frozen at preparation"
    );
    let job_id = body["data"]["id"].as_i64().expect("job id");
    let job_no = body["data"]["jobNo"].as_str().unwrap().to_string();
    assert!(job_no.starts_with("QCJ-"));

    // An empty target is not a job.
    let (status, body, _) = send_json(
        &app,
        "POST",
        &format!("{base}/jobs"),
        json!({"targetType": "Joint", "weldMapDrawingNo": "WM-9", "jointNo": "J-9"}),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body:?}");
    assert_eq!(error_code(&body), "not_found");

    // Maker-checker on the job decision.
    let (status, body, _) = send_json(
        &app,
        "POST",
        &format!("{base}/jobs/{job_id}:approve"),
        json!({"note": "self approval attempt"}),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body:?}");
    assert_eq!(error_code(&body), "rejected_by_rule");
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("cannot decide it")
    );

    // The inspection opened for the pending-defect refusal is still open —
    // close it first: an unresolved Pending attempt blocks approval.
    let (status, body, _) = send_json(
        &app,
        "POST",
        &format!("{base}/inspections/{inspection_3}:result"),
        json!({
            "inspectionId": inspection_3, "inspectionDate": "2026-11-28",
            "reportNo": "RT-3", "result": "Accept",
            "acceptanceStandard": "AWS D1.1", "acceptanceClause": "6.9"
        }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body:?}");

    // An empty decision note is a field refusal, not a rule refusal.
    let (status, body, _) = send_json(
        &app,
        "POST",
        &format!("{base}/jobs/{job_id}:approve"),
        json!({"note": ""}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body:?}");
    assert_eq!(
        body["error"]["fieldErrors"]["note"],
        "A decision note is required."
    );

    as_user(&current, checker.clone());
    let (status, body, _) = send_json(
        &app,
        "POST",
        &format!("{base}/jobs/{job_id}:approve"),
        json!({"note": "All evidence reviewed"}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body:?}");
    assert_eq!(body["data"]["status"], "Approved");
    assert_eq!(body["data"]["approvedByName"], "Checker");

    // An approved job freezes the joint: its evidence cannot be amended.
    let (amend_status, amend_body, _) = send_json(
        &app,
        "POST",
        &format!("{base}/amendments"),
        json!({
            "inspectionId": inspection_1,
            "reason": "amend after the job was approved",
            "notes": "must be refused"
        }),
    )
    .await;
    assert_eq!(
        amend_status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "{amend_body:?}"
    );
    assert_eq!(error_code(&amend_body), "rejected_by_rule");

    assert_eq!(body["data"]["decisionNote"], "All evidence reviewed");
    assert_eq!(body["data"]["ruleVersion"], "QC-JOB-APPROVAL-1");
    let snapshot = body["data"]["snapshot"].as_array().expect("snapshot");
    assert_eq!(snapshot.len(), 1);
    assert_eq!(snapshot[0]["complete"], true);
    assert_eq!(snapshot[0]["hasUnresolvedRejectOrRepair"], false);
    assert_eq!(snapshot[0]["openHoldCount"], 0);
    let evidence = snapshot[0]["evidence"].as_array().expect("evidence");
    assert_eq!(evidence.len(), 4, "three attempts plus the re-exam");
    assert_eq!(evidence[0]["result"], "Reject");
    assert_eq!(evidence[0]["reportNo"], "RT-1");
    assert_eq!(evidence[0]["defectCount"], 1);
    assert_eq!(evidence[0]["qualificationDecision"], "Eligible");
    assert_eq!(evidence[0]["qualificationRuleVersion"], "QC-QUAL-1");

    // The snapshot is a JSON array in the store, each joint embedding its
    // evidence — the shape the 0019 guard requires and reports render from.
    let snapshot_json: String =
        db::query_scalar("SELECT snapshot_json::text FROM qc_job_approval WHERE id = $1")
            .bind(job_id)
            .fetch_one(pool)
            .await
            .expect("snapshot");
    let stored: Value = serde_json::from_str(&snapshot_json).unwrap();
    assert!(stored.is_array());
    assert_eq!(stored[0]["evidence"].as_array().unwrap().len(), 4);

    // A decision is final: the database guard AND the rule both refuse.
    let (status, body, _) = send_json(
        &app,
        "POST",
        &format!("{base}/jobs/{job_id}:approve"),
        json!({"note": "second decision"}),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body:?}");
    assert_eq!(error_code(&body), "rejected_by_rule");
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("already been decided")
    );

    // The report endpoint reads the FROZEN snapshot only — an unapproved job
    // has none to render.
    let (status, body, _) = send_json(
        &app,
        "POST",
        &format!("{base}/jobs"),
        json!({"targetType": "Joint", "weldMapDrawingNo": "WM-1", "jointNo": "J-1"}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body:?}");
    let unapproved_job = body["data"]["id"].as_i64().expect("job id");
    let (status, body) = send_get(
        &app,
        &format!("{base}/jobs/{unapproved_job}:report?format=xlsx"),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body:?}");
    assert_eq!(error_code(&body), "rejected_by_rule");
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("Only an approved QC job has a report snapshot.")
    );

    // ------------------------------------------------------------ qualification
    as_user(&current, admin.clone());
    let (status, body, _) = send_json(
        &app,
        "POST",
        &format!("{base}/repairs/{repair_id}:qualification"),
        json!({"repairId": repair_id, "actionDate": "2026-06-01",
               "useJointRequirements": true}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body:?}");
    assert_eq!(body["decision"], "Eligible");
    assert_eq!(body["ruleVersion"], "QC-QUAL-1");
    assert_eq!(body["certificateIssuedDate"], "2026-01-01");
    assert_eq!(body["certificateValidUntil"], "2026-12-31");
    assert_eq!(body["reasons"], json!([]));

    // The same job after the certificate expired is NotEligible — the action
    // date is the caller's clock, so the past is judged as it was.
    let (status, body, _) = send_json(
        &app,
        "POST",
        &format!("{base}/repairs/{repair_id}:qualification"),
        json!({"repairId": repair_id, "actionDate": "2027-01-01",
               "useJointRequirements": true}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body:?}");
    assert_eq!(body["decision"], "NotEligible");

    // With no job values and no weld-map fill-in, the gate answers NotJudged —
    // never Eligible on missing data.
    let (status, body, _) = send_json(
        &app,
        "POST",
        &format!("{base}/repairs/{repair_id}:qualification"),
        json!({"repairId": repair_id, "actionDate": "2026-06-01"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body:?}");
    assert_eq!(body["decision"], "NotJudged");
    assert!(!body["reasons"].as_array().unwrap().is_empty());

    // ----------------------------------------------------------------- lists
    let (status, body) = send_get(
        &app,
        &format!("{base}/inspections?drawingNo=WM-1&method=RT&result=Accept"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body:?}");
    assert_eq!(body["total"], 3, "the re-exam, RT-2 and RT-3 accept");

    // --------------------------------------------------- fences and refusals
    // Cross-org: the project code exists, but not for THIS caller's org —
    // 404, never 403, so the answer does not confirm the code exists.
    as_user(&current, outsider.clone());
    let (status, body, _) = send_json(
        &app,
        "POST",
        &format!("{base}/inspections"),
        json!({
            "weldMapDrawingNo": "WM-1", "jointNo": "J-1", "method": "RT",
            "requestDate": "2026-11-29"
        }),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body:?}");
    assert_eq!(error_code(&body), "not_found");

    // Permission: the viewer may read everything but write nothing — the
    // refusal names the missing catalogue key.
    as_user(&current, viewer.clone());
    let (status, body) = send_get(&app, &format!("{base}/inspections")).await;
    assert_eq!(status, StatusCode::OK, "quality.view may read: {body:?}");
    let (status, body, _) = send_json(
        &app,
        "POST",
        &format!("{base}/inspections"),
        json!({
            "weldMapDrawingNo": "WM-1", "jointNo": "J-1", "method": "RT",
            "requestDate": "2026-11-29"
        }),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body:?}");
    assert_eq!(error_code(&body), "forbidden");
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("quality.edit")
    );
    let (status, _body) = send_get(&app, &format!("{base}/joints/WM-1/J-1/summary")).await;
    assert_eq!(status, StatusCode::OK, "the summary is a read");

    // ---------------------------------------------------------------- audit
    as_user(&current, admin.clone());
    assert!(
        count(
            pool,
            &("SELECT count(*) FROM audit_log WHERE entity = 'qc_inspection'
             AND action = 'Created' AND actor_id = "
                .to_string()
                + &admin_id.to_string()),
        )
        .await
            >= 1
    );
    assert!(
        count(
            pool,
            &("SELECT count(*) FROM audit_log WHERE entity = 'qc_inspection_result'
             AND action = 'Created' AND actor_id = "
                .to_string()
                + &admin_id.to_string()),
        )
        .await
            >= 1
    );
    assert!(
        count(
            pool,
            &("SELECT count(*) FROM audit_log WHERE entity = 'qc_hold_event'
             AND action = 'HoldReleased' AND actor_id = "
                .to_string()
                + &checker_id.to_string()),
        )
        .await
            >= 1
    );
    assert_eq!(
        count(
            pool,
            "SELECT count(*) FROM audit_log WHERE entity = 'qc_job_approval'
             AND action = 'Approved'",
        )
        .await,
        1,
        "exactly one approval, with its audit entry on the same transaction"
    );

    // ----------------------------------------------------- file-shaped seams
    // The register export is a real XLSX in the exact import shape. The client
    // must be able to download it and import it unchanged.
    let export_log_before_register = count(pool, "SELECT count(*) FROM export_log").await;
    let request = HttpRequest::builder()
        .method("GET")
        .uri(format!("{base}/inspections:export"))
        .body(Body::empty())
        .expect("request");
    let response = app.clone().oneshot(request).await.expect("response");
    assert_eq!(response.status(), StatusCode::OK);
    let disposition = response
        .headers()
        .get("content-disposition")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_string();
    assert!(disposition.contains("qc-inspections-"));
    let bytes = to_bytes(response.into_body(), 4 * 1024 * 1024)
        .await
        .expect("workbook bytes");
    let grid = wms_file::read_sheet(&bytes, None).expect("valid workbook");
    assert_eq!(grid.sheet_name, "Inspections");
    assert_eq!(grid.rows[0].cells[0].as_deref(), Some("WeldMapDrawingNo"));
    // Contract §3.3b: a register export (template=false) writes one export fact.
    assert_eq!(
        count(pool, "SELECT count(*) FROM export_log").await,
        export_log_before_register + 1,
        "the QC register export must be logged"
    );
    assert_eq!(
        db::query_scalar::<_, String>("SELECT discipline FROM export_log ORDER BY id DESC LIMIT 1")
            .fetch_one(pool)
            .await
            .expect("register export discipline"),
        "QC"
    );

    // The template download is not a register export and must not log.
    let request = HttpRequest::builder()
        .method("GET")
        .uri(format!("{base}/inspections:export?template=true"))
        .body(Body::empty())
        .expect("template request");
    let response = app
        .clone()
        .oneshot(request)
        .await
        .expect("template response");
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        count(pool, "SELECT count(*) FROM export_log").await,
        export_log_before_register + 1,
        "a template download must not write an export fact"
    );

    let export_log_count = count(pool, "SELECT count(*) FROM export_log").await;
    let export_audit_count = count(
        pool,
        "SELECT count(*) FROM audit_log WHERE entity = 'export_log' AND action = 'Exported'",
    )
    .await;

    // An approved job is always rendered from its immutable snapshot. Exercise
    // every format: XLSX remains a workbook, while PDF and DOCX carry their
    // format magic and one content-disposition extension. Each download adds
    // exactly one export fact and one audit row.
    for (index, (format, content_type, magic)) in [
        (
            "xlsx",
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
            &b"PK"[..],
        ),
        ("pdf", "application/pdf", &b"%PDF"[..]),
        (
            "docx",
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            &b"PK"[..],
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let request = HttpRequest::builder()
            .method("GET")
            .uri(format!("{base}/jobs/{job_id}:report?format={format}"))
            .body(Body::empty())
            .expect("request");
        let response = app.clone().oneshot(request).await.expect("response");
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response
                .headers()
                .get("content-type")
                .and_then(|value| value.to_str().ok()),
            Some(content_type)
        );
        let disposition = response
            .headers()
            .get("content-disposition")
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default();
        assert!(disposition.contains(&format!(".{format}\"")));
        let bytes = to_bytes(response.into_body(), 4 * 1024 * 1024)
            .await
            .expect("report bytes");
        assert!(bytes.starts_with(magic));
        assert_eq!(
            count(pool, "SELECT count(*) FROM export_log").await,
            export_log_count + index as i64 + 1
        );
        assert_eq!(
            count(
                pool,
                "SELECT count(*) FROM audit_log WHERE entity = 'export_log' AND action = 'Exported'",
            )
            .await,
            export_audit_count + index as i64 + 1
        );
        assert_eq!(
            db::query_scalar::<_, String>(
                "SELECT template FROM export_log ORDER BY id DESC LIMIT 1"
            )
            .fetch_one(pool)
            .await
            .expect("latest export template"),
            format!("QCJOB-{job_no}")
        );
        assert_eq!(
            db::query_scalar::<_, String>(
                "SELECT discipline FROM export_log ORDER BY id DESC LIMIT 1"
            )
            .fetch_one(pool)
            .await
            .expect("latest export discipline"),
            "QC"
        );
        if format == "xlsx" {
            let grid = wms_file::read_sheet(&bytes, Some(0)).expect("valid workbook");
            assert_eq!(grid.rows[6].cells[0].as_deref(), Some("Bản vẽ"));
            assert_eq!(grid.rows.len(), 11);
        } else if format == "pdf" {
            assert!(bytes.windows(4).any(|window| window == b"%PDF"));
            assert!(bytes.windows(5).any(|window| window == b"%%EOF"));
        } else {
            let text = String::from_utf8_lossy(&bytes);
            assert!(text.contains("word/document.xml"));
        }
    }

    // ------------------------------------------------ NDT report entry
    // One call opens the attempt, records the result and appends defects; a
    // retry with the same report number replays that attempt instead of
    // creating a second one. The same number on another joint is a 422.
    db::query(
        "INSERT INTO weld_map_row(project_id, weld_map_drawing_no, joint_no, batch_id)
         VALUES ($1, 'WM-2', 'J-2', $2)",
    )
    .bind(project_id)
    .bind(batch_id)
    .execute(pool)
    .await
    .expect("insert second joint");

    let report = json!({
        "weldMapDrawingNo": "WM-2", "jointNo": "J-2", "method": "UT",
        "inspectionDate": "2026-12-03", "requestDate": "2026-12-03",
        "reportNo": "UT-REPORT-1", "result": "Accept",
        "acceptanceStandard": "ASME IX", "acceptanceClause": "QW-191",
        "inspector": "Inspector B",
        "defects": [{
            "defectType": "Porosity", "location": "Toe", "length": 12.0, "unit": "mm"
        }]
    });
    let (status, body, _) = send_json(
        &app,
        "POST",
        &format!("{base}/inspections:record"),
        report.clone(),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body:?}");
    assert_eq!(body["data"]["result"], "Accept");
    assert_eq!(body["data"]["method"], "UT");
    assert_eq!(body["data"]["reportNo"], "UT-REPORT-1");
    let ndt_inspection = body["data"]["id"].as_i64().expect("inspection id");
    let ndt_result = body["data"]["resultInspectionId"]
        .as_i64()
        .expect("result id");
    assert_eq!(
        count(
            pool,
            &format!("SELECT count(*) FROM qc_inspection_defect WHERE result_id = {ndt_result}"),
        )
        .await,
        1,
        "the report defect is appended to the result"
    );

    let (status, body, _) =
        send_json(&app, "POST", &format!("{base}/inspections:record"), report).await;
    assert_eq!(status, StatusCode::CREATED, "{body:?}");
    assert_eq!(body["data"]["id"], ndt_inspection);
    assert_eq!(
        count(
            pool,
            "SELECT count(*) FROM qc_inspection
             WHERE weld_map_drawing_no = 'WM-2' AND joint_no = 'J-2'",
        )
        .await,
        1,
        "a replayed report does not open a second attempt"
    );
    assert_eq!(
        count(
            pool,
            &format!("SELECT count(*) FROM qc_inspection_defect WHERE result_id = {ndt_result}"),
        )
        .await,
        1,
        "a replayed report does not duplicate the defect"
    );

    let (status, body, _) = send_json(
        &app,
        "POST",
        &format!("{base}/inspections:record"),
        json!({
            "weldMapDrawingNo": "WM-1", "jointNo": "J-1", "method": "RT",
            "inspectionDate": "2026-12-03", "requestDate": "2026-12-03",
            "reportNo": "UT-REPORT-1", "result": "Accept",
            "acceptanceStandard": "ASME IX", "acceptanceClause": "QW-191"
        }),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body:?}");
    assert_eq!(error_code(&body), "unique_violation");

    let (status, body, _) = send_json(
        &app,
        "POST",
        &format!("{base}/inspections:import-placeholder"),
        json!({}),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body:?}");

    // ------------------------------------------- inspector + requirements
    // The inspector is the account that operated (a user FK); the free-text
    // column stays only as a legacy display snapshot.
    assert_eq!(
        db::query_scalar::<_, Option<i64>>(
            "SELECT inspector_user_id FROM qc_inspection_result WHERE id = $1"
        )
        .bind(ndt_result)
        .fetch_one(pool)
        .await
        .expect("result inspector"),
        Some(admin_id)
    );
    assert_eq!(
        db::query_scalar::<_, Option<i64>>(
            "SELECT inspector_user_id FROM qc_inspection WHERE id = $1"
        )
        .bind(ndt_inspection)
        .fetch_one(pool)
        .await
        .expect("request inspector"),
        Some(admin_id)
    );

    // The weld-map trigger projects the customer's TEXT cell into the numeric
    // requirement: '1' means 100% (the legacy workbook convention) and an
    // ambiguous cell is flagged for review instead of being guessed.
    db::query(
        "INSERT INTO weld_map_row(project_id, weld_map_drawing_no, joint_no, batch_id,
                utlam_percent, ut_percent, mt_percent)
         VALUES ($1, 'WM-3', 'J-3', $2, '1', '50', 'x')",
    )
    .bind(project_id)
    .bind(batch_id)
    .execute(pool)
    .await
    .expect("insert third joint");
    assert_eq!(
        db::query_scalar::<_, String>(
            "SELECT r.percent::text FROM joint_ndt_requirement r
             JOIN joint j ON j.id = r.joint_id
             WHERE j.project_id = $1 AND j.weld_map_drawing_no = 'WM-3'
               AND j.joint_no = 'J-3' AND r.method = 'LAM'"
        )
        .bind(project_id)
        .fetch_one(pool)
        .await
        .expect("lam requirement"),
        "100.00"
    );
    assert!(
        db::query_scalar::<_, bool>(
            "SELECT r.needs_review FROM joint_ndt_requirement r
             JOIN joint j ON j.id = r.joint_id
             WHERE j.project_id = $1 AND j.weld_map_drawing_no = 'WM-3'
               AND j.joint_no = 'J-3' AND r.method = 'MT'"
        )
        .bind(project_id)
        .fetch_one(pool)
        .await
        .expect("mt review flag"),
        "an ambiguous percentage cell is reviewed, not guessed"
    );

    // ------------------------------------------------------------ orphan queue
    let (status, body) = send_get(&app, &format!("{base}/orphan-joints")).await;
    assert_eq!(status, StatusCode::OK, "{body:?}");
    assert_eq!(
        body["total"], 0,
        "every fixture row names a joint in the catalogue: {body:?}"
    );
    // The parent gate refuses NEW orphans; disable it once to reproduce the
    // legacy rows the queue exists for, then restore it immediately.
    db::query("ALTER TABLE qc_inspection DISABLE TRIGGER trg_wms_qc_require_joint")
        .execute(pool)
        .await
        .expect("disable joint gate");
    db::query(
        "INSERT INTO qc_inspection(request_id, project_id, weld_map_drawing_no, joint_no,
                method, request_date, attempt_no, created_by)
         VALUES ('ORPHAN-1', $1, 'WM-ORPHAN', 'J-ORPHAN', 'RT', '2026-01-01', 1, $2)",
    )
    .bind(project_id)
    .bind(admin_id)
    .execute(pool)
    .await
    .expect("insert legacy orphan");
    db::query("ALTER TABLE qc_inspection ENABLE TRIGGER trg_wms_qc_require_joint")
        .execute(pool)
        .await
        .expect("enable joint gate");
    let (status, body) = send_get(&app, &format!("{base}/orphan-joints")).await;
    assert_eq!(status, StatusCode::OK, "{body:?}");
    assert_eq!(body["total"], 1, "{body:?}");
    assert_eq!(body["items"][0]["weldMapDrawingNo"], "WM-ORPHAN");
    assert_eq!(body["items"][0]["jointNo"], "J-ORPHAN");
    assert_eq!(body["items"][0]["sources"], json!(["qc_inspection"]));
    assert_eq!(body["items"][0]["recordCount"], 1);

    Ok(())
}
