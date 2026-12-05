//! HTTP-level smoke for the 104-column Data Control workbook.
//!
//! <para>Downloads the server-built template, uploads those exact bytes to the
//! dry-run import route, and proves the multipart path produced a typed 422
//! rather than a broken upload. Dry run never commits, so this smoke writes no
//! business data. It also reads the amendment history and the live OpenAPI
//! catalogue to prove the new routes are mounted on the running server.</para>

use wms_api::{ApiFailure, WmsApi};
use wms_contract::SignInRequest;
use wms_storage::SqliteStore;

#[tokio::main]
async fn main() {
    let confirmed = std::env::var("WMS_ALLOW_WRITE_SMOKE")
        .is_ok_and(|value| value.trim().eq_ignore_ascii_case("true"));
    if !confirmed {
        eprintln!("Refusing to upload a Data Control workbook without WMS_ALLOW_WRITE_SMOKE=true.");
        std::process::exit(2);
    }
    let base = std::env::var("WMS_API_URL").unwrap_or_else(|_| "http://127.0.0.1:5233".into());
    let username = std::env::var("WMS_USERNAME").unwrap_or_else(|_| "admin".into());
    let password = std::env::var("WMS_PASSWORD")
        .expect("set WMS_PASSWORD to an authorized test account password");
    let project = std::env::var("WMS_PROJECT").unwrap_or_else(|_| "SAMPLE-20261130".into());
    let code = urlencoding::encode(&project);

    let api = WmsApi::new(&base).expect("valid API URL");
    api.sign_in(&SignInRequest {
        username,
        password,
        device_label: Some("Rust Data Control import smoke".into()),
    })
    .await
    .expect("sign in");

    // 1. The server builds the customer's 104-column workbook.
    let template_path = format!("/api/v1/projects/{code}/data-control:export?template=true");
    let (name, bytes) = api
        .download_file(&template_path)
        .await
        .expect("download the Data Control template");
    assert!(
        name.ends_with(".xlsx"),
        "the template must arrive as a workbook, got {name}"
    );
    assert!(
        bytes.starts_with(b"PK\x03\x04"),
        "an xlsx workbook is a zip container"
    );

    // 2. Upload the exact bytes to the dry-run route. The template carries no
    //    editable metadata, so the parser must refuse it as a typed row error.
    let directory = std::env::temp_dir().join(format!(
        "wms-data-control-import-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&directory).expect("create temp dir");
    let store = SqliteStore::open(directory.join("sync.db")).expect("open local store");
    let import_path = format!("/api/v1/projects/{code}/data-control:import?dryRun=true");
    let failure = api
        .import_file(&store, &import_path, &name, bytes)
        .await
        .expect_err("the empty template must not be imported");
    let ApiFailure::Api { status, error } = &failure else {
        panic!("expected a typed refusal, got {failure:?}");
    };
    assert_eq!(*status, 422, "an import refusal is 422: {failure}");
    assert!(
        !error.row_errors.is_empty() || !error.message.is_empty(),
        "the refusal must explain itself: {error:?}"
    );

    // 3. The read-only amendment history and the live route catalogue.
    let amendments: Vec<serde_json::Value> = api
        .get(&format!("/api/v1/projects/{code}/qc/amendments/list"))
        .await
        .expect("read the amendment history");
    let spec: serde_json::Value = api.get("/openapi/v1.json").await.expect("read openapi");
    let paths = spec
        .get("paths")
        .and_then(|value| value.as_object())
        .expect("openapi paths");
    for path in [
        "/api/v1/projects/{code}/data-control:export",
        "/api/v1/projects/{code}/data-control:import",
        "/api/v1/projects/{code}/data-control/rows:batch",
        "/api/v1/projects/{code}/qc/amendments",
        "/api/v1/projects/{code}/qc/amendments/{tail}",
        "/api/v1/projects/{code}/qc/amendments/list",
    ] {
        assert!(paths.contains_key(path), "missing route in openapi: {path}");
    }

    api.logout().await.expect("logout");
    println!(
        "Rust Data Control import smoke OK on {project}: template {name} round-tripped as multipart, refusal had {} row error(s), {} amendment(s), {} route(s)",
        error.row_errors.len(),
        amendments.len(),
        paths.len()
    );
    let _ = std::fs::remove_dir_all(&directory);
}
