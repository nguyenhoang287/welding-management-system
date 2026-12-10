//! Tests for the single write-mode switch (`WMS_ENABLE_WRITES`).

use wms_server::config::parse_enable_writes;

#[test]
fn writes_default_enabled_and_disable_only_explicitly() {
    assert!(parse_enable_writes(None));
    assert!(parse_enable_writes(Some("true")));
    assert!(parse_enable_writes(Some("1")));
    assert!(!parse_enable_writes(Some("false")));
    assert!(!parse_enable_writes(Some("0")));
    assert!(!parse_enable_writes(Some("no")));
}

#[tokio::test]
async fn read_only_mode_drops_write_routes_while_keeping_reads() {
    let pool =
        wms_server::db::connect_lazy("postgres://wms:wms@127.0.0.1:5433/wms").expect("lazy pool");
    let make_app = |enable_writes: bool| {
        wms_server::routes::router(wms_server::AppState::new(
            pool.clone(),
            wms_server::config::Config {
                database_url: "postgres://wms:wms@127.0.0.1:5433/wms".into(),
                bind: "127.0.0.1:0".into(),
                migrations_dir: "db/migrations".into(),
                enable_writes,
            },
        ))
    };

    let ro = make_app(false);
    for path in [
        "/api/v1/welders",
        "/api/v1/welders/1/employment",
        "/api/v1/projects/DEMO/qc/inspections",
    ] {
        let request = axum::http::Request::builder()
            .method("POST")
            .uri(path)
            .header("content-type", "application/json")
            .body(axum::body::Body::from("{}"))
            .expect("request");
        let response = tower::util::ServiceExt::oneshot(ro.clone(), request)
            .await
            .expect("response");
        assert_eq!(
            response.status(),
            axum::http::StatusCode::METHOD_NOT_ALLOWED,
            "{path}: GET stays mounted, POST is absent in read-only mode"
        );
    }

    let rw = make_app(true);
    let request = axum::http::Request::builder()
        .method("POST")
        .uri("/api/v1/welders")
        .header("content-type", "application/json")
        .body(axum::body::Body::from("{}"))
        .expect("request");
    let response = tower::util::ServiceExt::oneshot(rw, request)
        .await
        .expect("response");
    assert_eq!(response.status(), axum::http::StatusCode::UNAUTHORIZED);
}
