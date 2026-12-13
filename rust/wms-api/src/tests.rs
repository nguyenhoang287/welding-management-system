use std::io::{Read as _, Write as _};
use std::net::TcpListener;
use std::thread;
use std::time::Duration;

use reqwest::StatusCode;
use wms_contract::SessionTokens;
use wms_sync::SyncStore;

use crate::files::multipart_body;
use crate::{ApiFailure, WmsApi, parse_error};

mod outbox;

/// Returns one response per connection. `401` on the first request forces the
/// client through its real refresh path before retrying the original body.
pub(super) fn http_server(
    statuses: Vec<(&'static str, Vec<u8>)>,
) -> (String, thread::JoinHandle<Vec<Vec<u8>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let handle = thread::spawn(move || {
        let mut requests = Vec::new();
        for (status, response) in statuses {
            let (mut socket, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            let mut buffer = [0_u8; 2048];
            loop {
                let count = socket.read(&mut buffer).unwrap();
                if count == 0 {
                    break;
                }
                request.extend_from_slice(&buffer[..count]);
                if let Some(header_end) = request.windows(4).position(|part| part == b"\r\n\r\n") {
                    let header = String::from_utf8_lossy(&request[..header_end]);
                    let content_length = header
                        .lines()
                        .find_map(|line| {
                            line.split_once(':')
                                .filter(|(name, _)| name.eq_ignore_ascii_case("content-length"))
                                .map(|(_, value)| value.trim().parse::<usize>().unwrap())
                        })
                        .unwrap_or(0);
                    if request.len() >= header_end + 4 + content_length {
                        break;
                    }
                }
            }
            requests.push(request);
            write!(
                socket,
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                response.len()
            )
            .unwrap();
            socket.write_all(&response).unwrap();
        }
        requests
    });
    (format!("http://{address}"), handle)
}

pub(super) fn session(refresh_token: &str, access_token: &str) -> SessionTokens {
    SessionTokens {
        access_token: access_token.into(),
        refresh_token: refresh_token.into(),
        access_expires_at: chrono::Utc::now() + Duration::from_secs(300),
        refresh_expires_at: chrono::Utc::now() + Duration::from_secs(3600),
        org_id: 1,
        user_id: 1,
        username: "smoke".into(),
        display_name: "Smoke".into(),
        role: wms_contract::UserRole::Admin,
        project_codes: vec!["SAMPLE".into()],
    }
}

fn body(request: &[u8]) -> &[u8] {
    let header_end = request
        .windows(4)
        .position(|part| part == b"\r\n\r\n")
        .unwrap();
    &request[header_end + 4..]
}

/// One request header, matched case-insensitively. Reqwest lower-cases the
/// names it writes, so comparing raw bytes would hide a header that IS there.
fn header(request: &[u8], name: &str) -> Option<String> {
    let header_end = request.windows(4).position(|part| part == b"\r\n\r\n")?;
    String::from_utf8_lossy(&request[..header_end])
        .lines()
        .filter_map(|line| line.split_once(':'))
        .find(|(key, _)| key.trim().eq_ignore_ascii_case(name))
        .map(|(_, value)| value.trim().to_string())
}

#[tokio::test]
async fn data_control_preview_is_authenticated_read_only_and_never_follows_a_redirect() {
    let (base, server) = http_server(vec![
        (
            "200 OK",
            br#"{"rowCount":1,"created":1,"updated":0,"warnings":["synthetic warning"]}"#.to_vec(),
        ),
        (
            "307 Temporary Redirect\r\nLocation: /api/v1/projects/P/data-control:import",
            Vec::new(),
        ),
    ]);
    let api = WmsApi::new(&base).unwrap();
    api.restore_session(&session("refresh", "access")).await;
    let result = api
        .preview_data_control("P / 1", "preview.xlsx", b"fake workbook".to_vec())
        .await
        .unwrap();
    assert_eq!(result.row_count, 1);
    assert_eq!(result.warnings, ["synthetic warning"]);
    let refusal = api
        .preview_data_control("P / 1", "preview.xlsx", b"fake workbook".to_vec())
        .await
        .unwrap_err();
    assert_eq!(refusal.status(), Some(307));
    let requests = server.join().unwrap();
    assert_eq!(requests.len(), 2);
    for request in &requests {
        assert_eq!(
            request_line(request),
            "POST /api/v1/projects/P%20%2F%201/data-control:import?dryRun=true HTTP/1.1"
        );
        assert_eq!(
            header(request, "authorization").as_deref(),
            Some("Bearer access")
        );
        assert!(header(request, "Idempotency-Key").is_none());
        assert!(
            body(request)
                .windows(b"fake workbook".len())
                .any(|part| part == b"fake workbook")
        );
    }
}

fn request_line(request: &[u8]) -> String {
    String::from_utf8_lossy(request)
        .lines()
        .next()
        .unwrap_or_default()
        .to_string()
}

/// Signing out must NAME the session it revokes. The server reads the bearer
/// token and revokes that session; sent anonymously the call answers 204 and
/// revokes nothing.
#[tokio::test]
async fn logout_sends_the_bearer_token_and_forgets_the_session() {
    let (base, server) = http_server(vec![("204 No Content", Vec::new())]);
    let api = WmsApi::new(&base).unwrap();
    api.restore_session(&session("refresh-1", "access-1")).await;

    api.logout().await.unwrap();

    let requests = server.join().unwrap();
    assert_eq!(
        requests.len(),
        1,
        "logout is one request, not a refresh dance"
    );
    assert_eq!(
        request_line(&requests[0]),
        "POST /api/v1/auth/logout HTTP/1.1"
    );
    assert_eq!(
        header(&requests[0], "authorization").as_deref(),
        Some("Bearer access-1"),
        "the token is what names the session being revoked"
    );
    assert!(
        !String::from_utf8_lossy(&requests[0])
            .to_ascii_lowercase()
            .contains("idempotency-key:"),
        "logout carries no key: a retry after expiry must still revoke"
    );
    assert!(api.session_tokens().await.is_none());
}

#[tokio::test]
async fn logout_never_refreshes_an_expired_access_token() {
    let (base, server) = http_server(vec![(
        "401 Unauthorized",
        br#"{"error":{"code":"unauthorized","message":"Expired"}}"#.to_vec(),
    )]);
    let api = WmsApi::new(&base).unwrap();
    api.restore_session(&session("refresh-1", "expired-access"))
        .await;

    api.logout()
        .await
        .expect("sign-out succeeds even when the server says no");

    let requests = server.join().unwrap();
    assert_eq!(
        requests.len(),
        1,
        "a second request would be a refresh, which sign-out must not do"
    );
    assert_eq!(
        header(&requests[0], "authorization").as_deref(),
        Some("Bearer expired-access")
    );
    assert!(api.session_tokens().await.is_none());
}

#[tokio::test]
async fn logout_without_a_session_sends_nothing() {
    let (base, server) = http_server(Vec::new());
    let api = WmsApi::new(&base).unwrap();

    api.logout().await.unwrap();

    assert!(server.join().unwrap().is_empty());
    assert!(api.session_tokens().await.is_none());
}

#[tokio::test]
async fn multipart_import_refresh_retries_exact_bytes_and_key() {
    let (base, server) = http_server(vec![
        ("401 Unauthorized", br#"{"error":{"code":"unauthorized","message":"Expired"}}"#.to_vec()),
        ("200 OK", br#"{"refreshToken":"new-refresh","accessToken":"new-access","accessExpiresAt":"2026-11-25T12:00:00Z","refreshExpiresAt":"2026-12-25T12:00:00Z","orgId":1,"userId":1,"username":"smoke","displayName":"Smoke","role":"Admin","projectCodes":["SAMPLE"]}"#.to_vec()),
        ("200 OK", br#"{"rowCount":1,"created":1,"updated":0,"warnings":[]}"#.to_vec()),
    ]);
    let api = WmsApi::new(&base).unwrap();
    api.restore_session(&session("old-refresh", "old-access"))
        .await;
    let directory = tempfile::tempdir().unwrap();
    let store = wms_storage::SqliteStore::open(directory.path().join("sync.db")).unwrap();

    let report = api
        .import_file(
            &store,
            "/api/v1/projects/SAMPLE/qc/inspections:import",
            "qc.xlsx",
            b"workbook bytes".to_vec(),
        )
        .await
        .unwrap();
    assert_eq!(report.row_count, 1);
    let requests = server.join().unwrap();
    assert_eq!(requests.len(), 3);
    assert_eq!(body(&requests[0]), body(&requests[2]));
    for request in [&requests[0], &requests[2]] {
        // Reqwest writes header names in lower case.
        let text = String::from_utf8_lossy(request).to_ascii_lowercase();
        assert!(text.contains("idempotency-key: "));
        assert!(text.contains("multipart/form-data; boundary="));
    }
    let key = |request: &[u8]| {
        String::from_utf8_lossy(request)
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("idempotency-key")
                    .then(|| value.trim().to_owned())
            })
            .unwrap()
    };
    assert_eq!(key(&requests[0]), key(&requests[2]));
    assert_eq!(
        api.session_tokens().await.unwrap().access_token,
        "new-access"
    );
}

#[tokio::test]
async fn weld_map_import_refreshes_once_and_invalidates_the_imported_page() {
    let (base, server) = http_server(vec![
        ("401 Unauthorized", br#"{"error":{"code":"unauthorized","message":"Expired"}}"#.to_vec()),
        ("200 OK", br#"{"refreshToken":"new-refresh","accessToken":"new-access","accessExpiresAt":"2026-11-25T12:00:00Z","refreshExpiresAt":"2026-12-25T12:00:00Z","orgId":1,"userId":1,"username":"smoke","displayName":"Smoke","role":"Admin","projectCodes":["SAMPLE"]}"#.to_vec()),
        ("200 OK", br#"{"batchId":42,"sourceName":"weld-map.xlsx","rowCount":6,"sheetName":"WeldMap","headerRow":4,"warnings":[]}"#.to_vec()),
    ]);
    let api = WmsApi::new(&base).unwrap();
    api.restore_session(&session("old-refresh", "old-access"))
        .await;
    let store = wms_storage::SqliteStore::open_in_memory().unwrap();
    let cached = "/api/v1/projects/SAMPLE/weld-map-rows?page=1&pageSize=200";
    store
        .cache_put(wms_sync::CachedResponse {
            resource_key: cached.into(),
            body: br#"{"items":[],"total":0}"#.to_vec(),
            fetched_at: chrono::Utc::now(),
        })
        .await
        .unwrap();

    let report = api
        .import_weld_map(
            &store,
            "SAMPLE",
            "weld-map.xlsx",
            b"workbook bytes".to_vec(),
        )
        .await
        .unwrap();
    assert_eq!(report.batch_id, 42);
    assert_eq!(report.row_count, 6);
    assert!(store.cache_get(cached).await.unwrap().is_none());

    let requests = server.join().unwrap();
    assert_eq!(requests.len(), 3);
    assert_eq!(body(&requests[0]), body(&requests[2]));
    let retry = String::from_utf8_lossy(&requests[2]);
    assert!(retry.contains("/api/v1/projects/SAMPLE/weld-map-rows:import"));
}

#[tokio::test]
async fn a_committed_import_with_a_broken_summary_still_invalidates_the_register() {
    let (base, server) = http_server(vec![("200 OK", br#"{"unexpected":true}"#.to_vec())]);
    let api = WmsApi::new(&base).unwrap();
    let store = wms_storage::SqliteStore::open_in_memory().unwrap();
    let cached = "/api/v1/projects/SAMPLE/weld-map-rows?page=1&pageSize=200";
    store
        .cache_put(wms_sync::CachedResponse {
            resource_key: cached.into(),
            body: br#"{"items":[],"total":0}"#.to_vec(),
            fetched_at: chrono::Utc::now(),
        })
        .await
        .unwrap();

    let failure = api
        .import_weld_map(
            &store,
            "SAMPLE",
            "weld-map.xlsx",
            b"workbook bytes".to_vec(),
        )
        .await;
    assert!(matches!(failure, Err(ApiFailure::Serialization(_))));
    assert!(store.cache_get(cached).await.unwrap().is_none());
    server.join().unwrap();
}

#[tokio::test]
async fn a_refused_import_keeps_the_last_cached_register() {
    let (base, server) = http_server(vec![(
        "422 Unprocessable Entity",
        br#"{"error":{"code":"rejected_by_rule","message":"The workbook has broken rows"}}"#
            .to_vec(),
    )]);
    let api = WmsApi::new(&base).unwrap();
    let store = wms_storage::SqliteStore::open_in_memory().unwrap();
    let cached = "/api/v1/projects/SAMPLE/weld-map-rows?page=1&pageSize=200";
    store
        .cache_put(wms_sync::CachedResponse {
            resource_key: cached.into(),
            body: br#"{"items":[],"total":0}"#.to_vec(),
            fetched_at: chrono::Utc::now(),
        })
        .await
        .unwrap();

    let failure = api
        .import_weld_map(
            &store,
            "SAMPLE",
            "weld-map.xlsx",
            b"workbook bytes".to_vec(),
        )
        .await;
    let failure = failure.expect_err("a refused workbook must fail");
    assert_eq!(failure.status(), Some(422));
    assert!(store.cache_get(cached).await.unwrap().is_some());
    server.join().unwrap();
}

#[tokio::test]
async fn an_expired_refresh_token_notifies_the_owner_once() {
    let (base, server) = http_server(vec![(
        "401 Unauthorized",
        br#"{"error":{"code":"unauthorized","message":"Expired"}}"#.to_vec(),
    )]);
    let api = WmsApi::new(&base).unwrap();
    api.restore_session(&session("expired-refresh", "expired-access"))
        .await;
    let notified = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let observer_count = notified.clone();
    api.on_unauthorized(std::sync::Arc::new(move || {
        observer_count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }))
    .await;

    assert!(matches!(api.refresh().await, Err(ApiFailure::Unauthorized)));
    tokio::task::yield_now().await;
    assert_eq!(notified.load(std::sync::atomic::Ordering::SeqCst), 1);
    server.join().unwrap();
}

#[tokio::test]
async fn replacing_the_observer_expires_the_current_owner_not_the_previous_one() {
    let (base, server) = http_server(vec![
        ("200 OK", br#"{"refreshToken":"current-refresh","accessToken":"current-access","accessExpiresAt":"2026-11-25T12:00:00Z","refreshExpiresAt":"2026-12-25T12:00:00Z","orgId":1,"userId":1,"username":"smoke","displayName":"Smoke","role":"Admin","projectCodes":["SAMPLE"]}"#.to_vec()),
        ("401 Unauthorized", br#"{"error":{"code":"unauthorized","message":"Expired"}}"#.to_vec()),
    ]);
    let api = WmsApi::new(&base).unwrap();
    api.restore_session(&session("first-refresh", "first-access"))
        .await;
    let old_notified = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let old_count = old_notified.clone();
    api.on_unauthorized(std::sync::Arc::new(move || {
        old_count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }))
    .await;
    let current_notified = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let current_count = current_notified.clone();
    api.on_unauthorized(std::sync::Arc::new(move || {
        current_count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }))
    .await;
    api.restore_session(&session("current-refresh", "current-access"))
        .await;

    assert!(api.refresh().await.is_ok());
    assert!(matches!(api.refresh().await, Err(ApiFailure::Unauthorized)));
    tokio::task::yield_now().await;
    assert_eq!(old_notified.load(std::sync::atomic::Ordering::SeqCst), 0);
    assert_eq!(
        current_notified.load(std::sync::atomic::Ordering::SeqCst),
        1
    );
    server.join().unwrap();
}

#[tokio::test]
async fn download_refreshes_expired_session_without_caching_refusals() {
    let (base, server) = http_server(vec![
        ("401 Unauthorized", br#"{"error":{"code":"unauthorized","message":"Expired"}}"#.to_vec()),
        ("200 OK", br#"{"refreshToken":"new-refresh","accessToken":"new-access","accessExpiresAt":"2026-11-25T12:00:00Z","refreshExpiresAt":"2026-12-25T12:00:00Z","orgId":1,"userId":1,"username":"smoke","displayName":"Smoke","role":"Admin","projectCodes":["SAMPLE"]}"#.to_vec()),
        ("200 OK", b"xlsx bytes".to_vec()),
    ]);
    let api = WmsApi::new(&base).unwrap();
    api.restore_session(&session("old-refresh", "old-access"))
        .await;
    let (name, bytes) = api
        .download_file("/api/v1/projects/SAMPLE/qc/report?format=xlsx")
        .await
        .unwrap();
    assert_eq!(name, "report");
    assert_eq!(bytes, b"xlsx bytes");
    let requests = server.join().unwrap();
    assert_eq!(requests.len(), 3);
    let refreshed = String::from_utf8_lossy(&requests[2]).to_ascii_lowercase();
    assert!(refreshed.contains("authorization: bearer new-access"));
}

#[test]
fn multipart_bytes_are_stable_and_keep_the_boundary() {
    let first = multipart_body("qc.xlsx", b"workbook", "boundary-1");
    let second = multipart_body("qc.xlsx", b"workbook", "boundary-1");
    assert_eq!(first, second);
    assert!(first.starts_with(b"--boundary-1\r\n"));
    assert!(
        first
            .windows(b"workbook".len())
            .any(|part| part == b"workbook")
    );
    assert!(first.ends_with(b"\r\n--boundary-1--\r\n"));
    assert_ne!(
        first,
        multipart_body("qc.xlsx", b"workbook", "boundary-2"),
        "a different boundary must change the exact bytes being hashed"
    );
}

#[tokio::test]
async fn me_returns_identity_and_all_server_capabilities() {
    let (base, server) = http_server(vec![(
        "200 OK",
        br#"{"id":7,"orgId":2,"username":"admin","displayName":"Administrator","role":"Admin","authenticationMethod":"Password","projectCodes":["W2M"],"can":{"manageUsers":true,"managePeople":true,"manageTasks":false,"exportSensitive":true,"restoreBackup":false,"deleteProject":true,"clearData":false}}"#.to_vec(),
    )]);
    let api = WmsApi::new(&base).unwrap();

    let response = api.me().await.unwrap();
    assert_eq!(response.user.username, "admin");
    assert!(response.can.manage_users);
    assert!(response.can.manage_people);
    assert!(!response.can.manage_tasks);
    assert!(response.can.export_sensitive);
    assert!(!response.can.restore_backup);
    assert!(response.can.delete_project);
    assert!(!response.can.clear_data);
    assert_eq!(
        request_line(&server.join().unwrap()[0]),
        "GET /api/v1/me HTTP/1.1"
    );
}

#[tokio::test]
async fn audit_list_encodes_filters_and_get_uses_the_row_route() {
    let (base, server) = http_server(vec![
        ("200 OK", br#"{"items":[{"id":12,"projectId":null,"operationId":null,"entity":"welder","entityId":"7","action":"update","beforeJson":null,"afterJson":"{\"version\":3}","diffJson":"{}","actorId":4,"createdAt":"2026-11-29T09:00:00Z","createdBy":4,"updatedAt":"2026-11-29T09:00:00Z","updatedBy":4}],"total":1,"page":2,"pageSize":25,"pageCount":1,"hasMore":false,"isEmpty":false}"#.to_vec()),
        ("200 OK", br#"{"id":12,"projectId":null,"operationId":null,"entity":"welder","entityId":"7","action":"update","beforeJson":null,"afterJson":"{\"version\":3}","diffJson":"{}","actorId":4,"createdAt":"2026-11-29T09:00:00Z","createdBy":4,"updatedAt":"2026-11-29T09:00:00Z","updatedBy":4}"#.to_vec()),
    ]);
    let api = WmsApi::new(&base).unwrap();
    let filter = wms_contract::audit::AuditFilter {
        entity: Some("welder".into()),
        entity_id: Some("7".into()),
        action: Some("update".into()),
        operation_id: Some("op 1".into()),
        actor_id: Some(4),
    };

    let page = api.audit(&filter, 2, 25).await.unwrap();
    assert_eq!(page.items[0].after_json.as_deref(), Some("{\"version\":3}"));
    let entry = api.audit_entry(12).await.unwrap();
    assert_eq!(entry.id, 12);

    let requests = server.join().unwrap();
    let list = request_line(&requests[0]);
    assert!(list.contains("page=2&pageSize=25"));
    assert!(list.contains("entityId=7"));
    assert!(list.contains("operationId=op%201"));
    assert_eq!(request_line(&requests[1]), "GET /api/v1/audit/12 HTTP/1.1");
}

#[test]
fn error_envelope_is_typed() {
    let error = parse_error(
        StatusCode::FORBIDDEN,
        br#"{"error":{"code":"forbidden","message":"No access"}}"#,
    );
    assert_eq!(error.code, "forbidden");
    assert_eq!(error.message, "No access");
}

#[tokio::test]
async fn weld_map_settings_reads_the_project_scoped_route() {
    let (base, server) = http_server(vec![(
        "200 OK",
        br#"{"version":9,"settings":{"schemaVersion":1,"template":null,"columns":[{"field":"jointNo","header":"Joint No.","order":0,"hidden":false}]}}"#.to_vec(),
    )]);
    let api = WmsApi::new(&base).unwrap();

    let envelope = api.weld_map_settings("W2M DEMO").await.unwrap();
    assert_eq!(envelope.version, 9);
    assert_eq!(envelope.settings.unwrap().columns.len(), 1);

    // The project code is a path segment, not a raw substring: a code with a
    // space must arrive encoded or the route never matches.
    let requests = server.join().unwrap();
    let request = String::from_utf8_lossy(&requests[0]);
    assert!(request.starts_with("GET /api/v1/projects/W2M%20DEMO/weld-map-settings "));
}

#[tokio::test]
async fn loopback_transport_returns_redirects_without_following_them() {
    let (url, fixture) = http_server(vec![("302 Found\r\nLocation: /readyz", Vec::new())]);
    let port = url.rsplit_once(':').unwrap().1.parse().unwrap();
    let qa = WmsApi::new_loopback_only(port).unwrap();
    let failure = qa
        .get::<serde_json::Value>("/api/v1/projects")
        .await
        .unwrap_err();
    assert_eq!(failure.status(), Some(302));
    assert_eq!(fixture.join().unwrap().len(), 1);
}

#[test]
fn loopback_transport_keeps_all_request_urls_on_the_fixture_origin() {
    let qa = WmsApi::new_loopback_only(61234).unwrap();
    assert!(WmsApi::new_loopback_only(0).is_err());
    assert_eq!(
        qa.request_url("/api/v1/auth/login").unwrap().as_str(),
        "http://127.0.0.1:61234/api/v1/auth/login"
    );
    assert!(
        qa.request_url("http://127.0.0.1:61234/files/report")
            .is_ok()
    );
    assert!(
        qa.request_url("http://127.0.0.1:61235/files/report")
            .is_err()
    );
    assert!(
        qa.request_url("https://wms.example.invalid/files/report")
            .is_err()
    );
    let normal = WmsApi::new("https://wms.example.invalid").unwrap();
    assert_eq!(normal.base_url(), "https://wms.example.invalid");
}
