//! Exercises the Rust multipart path against the real .NET server: download the
//! QC template, upload those exact bytes back, and prove a refusal is a parsed
//! row-level answer rather than a broken upload. Nothing is written — the template
//! names a weld-map joint that does not exist, so the server must refuse the whole
//! file and keep the register unchanged.
//!
//! This is the HTTP-level counterpart of the unit test that pins boundary/bytes:
//! that one proves the two attempts are byte-identical, this one proves the server
//! actually accepts the built body and answers with the typed `rowErrors` envelope.

use wms_api::{ApiFailure, WmsApi};
use wms_contract::SignInRequest;
use wms_storage::SqliteStore;

#[tokio::main]
async fn main() {
    let confirmed = std::env::var("WMS_ALLOW_WRITE_SMOKE")
        .is_ok_and(|value| value.trim().eq_ignore_ascii_case("true"));
    if !confirmed {
        eprintln!("Refusing to upload a QC import without WMS_ALLOW_WRITE_SMOKE=true.");
        std::process::exit(2);
    }
    let base = std::env::var("WMS_API_URL").unwrap_or_else(|_| "http://127.0.0.1:5233".into());
    let username = std::env::var("WMS_USERNAME").unwrap_or_else(|_| "admin".into());
    let password = std::env::var("WMS_PASSWORD")
        .expect("set WMS_PASSWORD to an authorized test account password");
    let project = std::env::var("WMS_PROJECT").unwrap_or_else(|_| "SAMPLE-20261130".into());

    let api = WmsApi::new(&base).expect("valid API URL");
    api.sign_in(&SignInRequest {
        username,
        password,
        device_label: Some("Rust QC import smoke".into()),
    })
    .await
    .expect("sign in");

    let before = api
        .qc_inspections(&project)
        .await
        .expect("list inspections before import")
        .len();

    // 1. Export the template through the same download path the desktop uses.
    let template_path = format!(
        "/api/v1/projects/{}/qc/inspections:export?template=true",
        urlencoding::encode(&project)
    );
    let (name, bytes) = api
        .download_file(&template_path)
        .await
        .expect("download the QC template");
    assert!(
        name.ends_with(".xlsx"),
        "the template must arrive as a workbook, got {name}"
    );
    assert!(
        bytes.starts_with(b"PK\x03\x04"),
        "an xlsx workbook is a zip container"
    );

    // 2. Upload those exact bytes back. The template's example row names a joint
    //    that is not in this project's weld map, so the server must refuse the
    //    whole file with row errors — which only happens if multipart parsing saw
    //    a complete, well-formed workbook.
    let directory = tempfile_dir();
    let store = SqliteStore::open(directory.join("sync.db")).expect("open local store");
    let import_path = format!(
        "/api/v1/projects/{}/qc/inspections:import",
        urlencoding::encode(&project)
    );
    let failure = api
        .import_file(&store, &import_path, &name, bytes)
        .await
        .expect_err("the template's example joint must not be imported");
    let ApiFailure::Api { status, error } = &failure else {
        panic!("expected a typed refusal, got {failure:?}");
    };
    assert_eq!(*status, 422, "an import refusal is 422: {failure}");
    assert!(
        !error.row_errors.is_empty(),
        "the refusal must name the broken Excel row(s): {error:?}"
    );
    assert!(
        error
            .row_errors
            .values()
            .any(|message| message.contains("weld map")),
        "the example joint should be reported as missing from the weld map: {error:?}"
    );

    // 3. All-or-nothing: a refused file writes nothing.
    let after = api
        .qc_inspections(&project)
        .await
        .expect("list inspections after import")
        .len();
    assert_eq!(before, after, "a refused import must not create evidence");

    api.logout().await.expect("logout");
    println!(
        "Rust QC import smoke OK on {project}: template {name} round-tripped as multipart, refusal kept {} row error(s) and wrote nothing",
        error.row_errors.len()
    );
}

fn tempfile_dir() -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!("wms-qc-import-{}", uuid_like()));
    std::fs::create_dir_all(&path).expect("create temp dir");
    path
}

fn uuid_like() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    format!("{nanos:x}")
}
