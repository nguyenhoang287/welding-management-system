use super::*;
use tower::util::ServiceExt;

#[test]
fn utc_json_removes_only_trailing_fraction_zeroes() {
    for (input, expected) in [
        ("2026-11-25T09:45:37.362468Z", "2026-11-25T09:45:37.362468Z"),
        ("2026-11-25T09:45:37.120000Z", "2026-11-25T09:45:37.12Z"),
        ("2026-11-25T09:45:37Z", "2026-11-25T09:45:37Z"),
    ] {
        let value = chrono::DateTime::parse_from_rfc3339(input)
            .unwrap()
            .with_timezone(&chrono::Utc);
        assert_eq!(dotnet_utc_json(value), serde_json::json!(expected));
    }
}

#[test]
fn me_advertises_the_same_seven_company_capabilities_as_dotnet() {
    let body = MeBody {
        id: 1,
        org_id: 7,
        username: "admin".into(),
        display_name: "Admin".into(),
        role: "Admin".into(),
        authentication_method: "Password".into(),
        project_codes: vec!["DEMO".into()],
        can: MeCapabilities {
            manage_users: true,
            manage_people: true,
            manage_tasks: true,
            export_sensitive: true,
            restore_backup: true,
            delete_project: true,
            clear_data: true,
        },
    };
    let value = serde_json::to_value(body).unwrap();
    let keys: std::collections::BTreeSet<_> = value["can"]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        keys,
        [
            "clearData",
            "deleteProject",
            "exportSensitive",
            "managePeople",
            "manageTasks",
            "manageUsers",
            "restoreBackup",
        ]
        .into_iter()
        .collect()
    );
    assert!(
        value["can"]
            .as_object()
            .unwrap()
            .values()
            .all(|v| v == true)
    );
    let operator = MeCapabilities {
        manage_users: false,
        manage_people: false,
        manage_tasks: false,
        export_sensitive: false,
        restore_backup: false,
        delete_project: false,
        clear_data: false,
    };
    assert!(
        serde_json::to_value(operator)
            .unwrap()
            .as_object()
            .unwrap()
            .values()
            .all(|v| v == false)
    );
}

#[test]
fn project_list_and_get_queries_keep_the_callers_org_boundary() {
    for query in [PROJECT_LIST_QUERY, PROJECT_GET_QUERY] {
        assert!(
            query.contains("org_id = $"),
            "query must bind org_id: {query}"
        );
    }
    assert!(PROJECT_LIST_QUERY.contains("ORDER BY p.code, p.id"));
}

#[test]
fn sensitive_exports_follow_the_company_capability() {
    let admin = crate::auth::CurrentUser {
        id: 1,
        org_id: 7,
        username: "admin".into(),
        display_name: "Admin".into(),
        role: "Admin".into(),
        project_codes: Vec::new(),
    };
    let operator = crate::auth::CurrentUser {
        id: 2,
        role: "Operator".into(),
        ..admin.clone()
    };
    assert!(crate::registers_write::ensure_export_sensitive(&admin).is_ok());
    assert_eq!(
        crate::registers_write::ensure_export_sensitive(&operator)
            .unwrap_err()
            .status,
        403
    );
}

#[tokio::test]
async fn qc_write_route_is_gated_by_enable_writes() {
    use crate::config::Config;

    let state = |writes: bool| {
        AppState::new(
            crate::db::connect_lazy("postgres://wms:wms@127.0.0.1:5433/wms")
                .expect("lazy pool does not connect"),
            Config {
                database_url: "postgres://wms:wms@127.0.0.1:5433/wms".into(),
                bind: "127.0.0.1:0".into(),
                migrations_dir: "db/migrations".into(),
                enable_writes: writes,
            },
        )
    };
    let request = || {
        axum::http::Request::builder()
            .method("POST")
            .uri("/api/v1/projects/DEMO/qc/inspections")
            .header("content-type", "application/json")
            .body(axum::body::Body::from(
                r#"{"weldMapDrawingNo":"WM-1","jointNo":"J-1","method":"RT","requestDate":"2026-01-15"}"#,
            ))
            .unwrap()
    };

    let app = router(state(false));
    let response = app.oneshot(request()).await.unwrap();
    assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(
        response.headers().get(axum::http::header::ALLOW).unwrap(),
        "GET,HEAD"
    );

    let app = router(state(true));
    let response = app.oneshot(request()).await.unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn readyz_reports_draining_before_the_database_is_asked() {
    let state = AppState::new(
        crate::db::connect_lazy("postgres://wms:wms@127.0.0.1:5433/wms")
            .expect("lazy pool does not connect"),
        crate::config::Config {
            database_url: "postgres://wms:wms@127.0.0.1:5433/wms".into(),
            bind: "127.0.0.1:0".into(),
            migrations_dir: "db/migrations".into(),
            enable_writes: false,
        },
    );
    state.begin_shutdown();
    let app = router(state);
    let response = app
        .oneshot(
            axum::http::Request::builder()
                .uri("/readyz")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn request_id_is_echoed_when_safe_and_replaced_when_not() {
    let state = AppState::new(
        crate::db::connect_lazy("postgres://wms:wms@127.0.0.1:5433/wms")
            .expect("lazy pool does not connect"),
        crate::config::Config {
            database_url: "postgres://wms:wms@127.0.0.1:5433/wms".into(),
            bind: "127.0.0.1:0".into(),
            migrations_dir: "db/migrations".into(),
            enable_writes: false,
        },
    );
    let app = router(state);

    let response = app
        .clone()
        .oneshot(
            axum::http::Request::builder()
                .uri("/healthz")
                .header("x-request-id", "abc-123_XYZ.4")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        response
            .headers()
            .get("x-request-id")
            .and_then(|value| value.to_str().ok()),
        Some("abc-123_XYZ.4")
    );

    let response = app
        .oneshot(
            axum::http::Request::builder()
                .uri("/healthz")
                .header("x-request-id", "bad id with spaces")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let generated = response
        .headers()
        .get("x-request-id")
        .and_then(|value| value.to_str().ok())
        .expect("every response carries a request id");
    assert_ne!(generated, "bad id with spaces");
    assert!(generated.len() >= 8);
}

#[tokio::test]
async fn write_routes_are_absent_in_read_only_mode() {
    let state = AppState::new(
        crate::db::connect_lazy("postgres://wms:wms@127.0.0.1:5433/wms")
            .expect("lazy pool does not connect"),
        crate::config::Config {
            database_url: "postgres://wms:wms@127.0.0.1:5433/wms".into(),
            bind: "127.0.0.1:0".into(),
            migrations_dir: "db/migrations".into(),
            enable_writes: false,
        },
    );
    let app = router(state);
    let response = app
        .oneshot(
            axum::http::Request::builder()
                .method("POST")
                .uri("/api/v1/projects/DEMO/materials")
                .header("content-type", "application/json")
                .body(axum::body::Body::from(r#"{"heatNo":"H-1"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(
        response.headers().get(axum::http::header::ALLOW).unwrap(),
        "GET,HEAD"
    );
}
