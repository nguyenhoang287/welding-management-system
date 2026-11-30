//! Unit tests for the per-module write gate. Kept in a separate file so the
//! process environment of the integration suite cannot influence the result.

use wms_server::config as wms_config;

#[test]
fn empty_set_means_all_modules_are_allowed() {
    let modules = wms_config::WriteModules::from_names(&[]);
    assert!(modules.allows(wms_config::WriteModules::MATERIALS));
    assert!(modules.allows(wms_config::WriteModules::QC));
}

#[test]
fn named_set_only_enables_listed_modules() {
    let modules = wms_config::WriteModules::from_names(&[wms_config::WriteModules::MATERIALS]);
    assert!(modules.allows(wms_config::WriteModules::MATERIALS));
    assert!(!modules.allows(wms_config::WriteModules::QC));
    assert!(!modules.allows("not_a_module"));
}

#[test]
fn unknown_names_from_env_are_ignored() {
    // Set a value that is definitely not a module; everything else stays OFF
    // except the known name, and an unknown name must never survive.
    let modules = wms_config::WriteModules::from_csv("materials, not_a_module");
    assert!(modules.allows(wms_config::WriteModules::MATERIALS));
    assert!(!modules.allows(wms_config::WriteModules::TASKS));
    assert!(!modules.allows("not_a_module"));
}

#[tokio::test]
async fn workforce_flag_removes_only_the_workforce_routes() {
    let Some(url) = std::env::var("WMS_TEST_CONNECTION")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
    else {
        eprintln!("skip: WMS_TEST_CONNECTION is not set");
        return;
    };
    let db_url = if url.contains("://") {
        url.clone()
    } else {
        let field = |key: &str| -> String {
            url.split(';')
                .find_map(|part| {
                    let (name, value) = part.split_once('=')?;
                    (name.trim().eq_ignore_ascii_case(key)).then(|| value.trim().to_string())
                })
                .unwrap_or_default()
        };
        format!(
            "postgres://{}:{}@{}:{}/{}",
            field("Username"),
            field("Password"),
            field("Host"),
            field("Port"),
            field("Database")
        )
    };
    let pool = wms_server::db::connect(&db_url)
        .await
        .expect("connect to test database");
    let state = wms_server::AppState::new(
        pool,
        wms_server::config::Config {
            database_url: db_url.clone(),
            bind: "127.0.0.1:0".into(),
            migrations_dir: "db/migrations".into(),
            enable_writes: true,
            enable_export_logging: false,
        },
    );
    // REGISTERS alone must NOT mount employment/availability/training writes.
    let modules = wms_config::WriteModules::from_names(&[wms_config::WriteModules::REGISTERS]);
    let app = wms_server::routes::router_with_modules(state.clone(), modules);
    for path in [
        "/api/v1/welders/1/employment",
        "/api/v1/welders/1/availability",
        "/api/v1/welders/1/training",
    ] {
        let request = axum::http::Request::builder()
            .method("POST")
            .uri(path)
            .body(axum::body::Body::empty())
            .expect("request");
        let response = tower::util::ServiceExt::oneshot(app.clone(), request)
            .await
            .expect("response");
        assert_eq!(
            response.status(),
            axum::http::StatusCode::METHOD_NOT_ALLOWED,
            "{path}: the GET route stays, the POST verb is gone"
        );
    }
    // The register route itself stays mounted: without a token it answers 401.
    let modules = wms_config::WriteModules::from_names(&[wms_config::WriteModules::REGISTERS]);
    let app = wms_server::routes::router_with_modules(state, modules);
    let request = axum::http::Request::builder()
        .method("POST")
        .uri("/api/v1/welders")
        .header("content-type", "application/json")
        .body(axum::body::Body::from("{}"))
        .expect("request");
    let response = tower::util::ServiceExt::oneshot(app, request)
        .await
        .expect("response");
    assert_eq!(response.status(), axum::http::StatusCode::UNAUTHORIZED);
}
