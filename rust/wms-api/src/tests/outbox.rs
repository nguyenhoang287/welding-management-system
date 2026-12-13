use std::io::{Read as _, Write as _};
use std::net::TcpListener;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use wms_sync::SyncStore;

use crate::WmsApi;

use super::http_server;

#[tokio::test]
async fn a_transport_failure_is_retryable_and_holds_back_the_same_row() {
    // Bind a port and close it again: connecting now fails at the transport
    // layer without depending on the machine's firewall or an external host.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    drop(listener);
    let api = WmsApi::new(&format!("http://{address}")).unwrap();
    let store = wms_storage::SqliteStore::open_in_memory().unwrap();
    let now = chrono::Utc::now();
    let queued = |id: &str, resource: &str| wms_sync::OutboxEntry {
        id: id.into(),
        origin: Some(api.origin()),
        resource_key: resource.into(),
        method: "POST".into(),
        path: "/api/v1/projects/SAMPLE/joint-production:record".into(),
        project_code: Some("SAMPLE".into()),
        headers: Default::default(),
        body: b"{}".to_vec(),
        status: wms_sync::OutboxStatus::Pending,
        attempts: 0,
        next_retry_at: None,
        last_error: None,
        conflict_json: None,
        created_at: now,
    };
    store.enqueue(queued("first", "joint:1")).await.unwrap();
    store.enqueue(queued("same-row", "joint:1")).await.unwrap();
    store.enqueue(queued("other-row", "joint:2")).await.unwrap();

    assert_eq!(api.drain_outbox(&store).await.unwrap(), 0);
    let entries = store.pending().await.unwrap();
    let first = entries.iter().find(|entry| entry.id == "first").unwrap();
    assert_eq!(first.status, wms_sync::OutboxStatus::Failed);
    assert!(
        first.next_retry_at.is_some(),
        "a transport failure keeps its retry time"
    );
    assert_eq!(first.attempts, 1);
    let same_row = entries.iter().find(|entry| entry.id == "same-row").unwrap();
    assert_eq!(same_row.status, wms_sync::OutboxStatus::Pending, "same-row");
    assert_eq!(same_row.attempts, 0, "the dependent edit must not be sent");
    // The other row was already in flight when the outage was noticed; it is
    // parked for retry rather than lost, and no new row was started after the
    // drop. One outage therefore costs at most the rows already in flight.
    let other_row = entries
        .iter()
        .find(|entry| entry.id == "other-row")
        .unwrap();
    assert_eq!(other_row.status, wms_sync::OutboxStatus::Failed);
    assert!(
        other_row.next_retry_at.is_some(),
        "an in-flight row is parked behind a retry time, not dropped"
    );
}

#[tokio::test]
async fn independent_rows_drain_concurrently_but_one_row_stays_in_order() {
    // A server that handles each connection on its own thread and records
    // the peak number of requests in flight.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let in_flight = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));
    let seen: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let (server_in_flight, server_peak, server_seen) =
        (in_flight.clone(), peak.clone(), seen.clone());
    let server = thread::spawn(move || {
        let mut handlers = Vec::new();
        for _ in 0..3 {
            let (mut socket, _) = listener.accept().unwrap();
            let reader = socket.try_clone().unwrap();
            let in_flight = server_in_flight.clone();
            let peak = server_peak.clone();
            let seen = server_seen.clone();
            handlers.push(thread::spawn(move || {
                let mut request = Vec::new();
                let mut buffer = [0_u8; 2048];
                while let Ok(count) = (&reader).read(&mut buffer) {
                    if count == 0 {
                        break;
                    }
                    request.extend_from_slice(&buffer[..count]);
                    if let Some(header_end) =
                        request.windows(4).position(|part| part == b"\r\n\r\n")
                    {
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
                let now = in_flight.fetch_add(1, Ordering::SeqCst) + 1;
                peak.fetch_max(now, Ordering::SeqCst);
                thread::sleep(Duration::from_millis(40));
                seen.lock()
                    .unwrap()
                    .push(String::from_utf8_lossy(&request).into_owned());
                in_flight.fetch_sub(1, Ordering::SeqCst);
                socket
                    .write_all(
                        b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    )
                    .unwrap();
            }));
        }
        for handler in handlers {
            handler.join().unwrap();
        }
    });
    let api = WmsApi::new(&format!("http://{address}")).unwrap();
    let store = wms_storage::SqliteStore::open_in_memory().unwrap();
    let now = chrono::Utc::now();
    let queued = |id: &str, resource: &str| wms_sync::OutboxEntry {
        id: id.into(),
        origin: Some(api.origin()),
        resource_key: resource.into(),
        method: "POST".into(),
        path: "/api/v1/projects/SAMPLE/joint-production:record".into(),
        project_code: Some("SAMPLE".into()),
        headers: Default::default(),
        body: format!("{{\"id\":\"{id}\"}}").into_bytes(),
        status: wms_sync::OutboxStatus::Pending,
        attempts: 0,
        next_retry_at: None,
        last_error: None,
        conflict_json: None,
        created_at: now,
    };
    // Row A has two edits that must stay in order; row B is independent.
    store.enqueue(queued("a1", "joint:A")).await.unwrap();
    store.enqueue(queued("b1", "joint:B")).await.unwrap();
    store.enqueue(queued("a2", "joint:A")).await.unwrap();

    assert_eq!(api.drain_outbox(&store).await.unwrap(), 3);
    assert!(store.pending().await.unwrap().is_empty());
    let order: Vec<String> = seen.lock().unwrap().clone();
    let position = |id: &str| {
        order
            .iter()
            .position(|request| request.contains(&format!("\"id\":\"{id}\"")))
            .unwrap_or_else(|| panic!("{id} was never sent"))
    };
    assert!(
        position("a1") < position("a2"),
        "the edits of one row keep their order"
    );
    assert!(
        peak.load(Ordering::SeqCst) >= 2,
        "two independent rows travel at the same time"
    );
    server.join().unwrap();
}

#[tokio::test]
async fn two_simultaneous_drains_send_each_entry_once() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let attempts = Arc::new(AtomicUsize::new(0));
    let server_attempts = attempts.clone();
    let server = thread::spawn(move || {
        for _ in 0..2 {
            let (mut socket, _) = listener.accept().unwrap();
            let mut buffer = [0u8; 4096];
            let count = socket.read(&mut buffer).unwrap();
            let request = String::from_utf8_lossy(&buffer[..count]);
            assert!(request.to_ascii_lowercase().contains("idempotency-key: "));
            server_attempts.fetch_add(1, Ordering::SeqCst);
            socket
                .write_all(
                    b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .unwrap();
        }
    });
    let api = WmsApi::new(&format!("http://{address}")).unwrap();
    let store = wms_storage::SqliteStore::open_in_memory().unwrap();
    let now = chrono::Utc::now();
    let queued = |id: &str| wms_sync::OutboxEntry {
        id: id.into(),
        origin: Some(api.origin()),
        resource_key: format!("joint:{id}"),
        method: "POST".into(),
        path: "/api/v1/projects/SAMPLE/joint-production:record".into(),
        project_code: Some("SAMPLE".into()),
        headers: [("Idempotency-Key".to_string(), format!("key-{id}"))]
            .into_iter()
            .collect(),
        body: b"{}".to_vec(),
        status: wms_sync::OutboxStatus::Pending,
        attempts: 0,
        next_retry_at: None,
        last_error: None,
        conflict_json: None,
        created_at: now,
    };
    store.enqueue(queued("one")).await.unwrap();
    store.enqueue(queued("two")).await.unwrap();

    let first = api.drain_outbox(&store);
    let second = api.drain_outbox(&store);
    let (first, second) = tokio::join!(first, second);
    assert_eq!(first.unwrap() + second.unwrap(), 2);
    server.join().unwrap();
    assert_eq!(attempts.load(Ordering::SeqCst), 2);
    assert!(store.pending().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_retryable_http_failure_holds_back_the_same_row() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let attempts = Arc::new(AtomicUsize::new(0));
    let server_attempts = attempts.clone();
    let server = thread::spawn(move || {
        for (index, expected) in ["first", "other-row"].into_iter().enumerate() {
            let (mut socket, _) = listener.accept().unwrap();
            let mut buffer = [0u8; 4096];
            let count = socket.read(&mut buffer).unwrap();
            let request = String::from_utf8_lossy(&buffer[..count]);
            assert!(
                request
                    .to_ascii_lowercase()
                    .contains(&format!("idempotency-key: key-{expected}"))
            );
            server_attempts.fetch_add(1, Ordering::SeqCst);
            let response = if index == 0 {
                b"HTTP/1.1 503 Service Unavailable\r\nContent-Type: application/json\r\nContent-Length: 45\r\nConnection: close\r\n\r\n{\"error\":{\"code\":\"unavailable\",\"message\":\"Down\"}}".as_slice()
            } else {
                b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    .as_slice()
            };
            socket.write_all(response).unwrap();
        }
    });
    let api = WmsApi::new(&format!("http://{address}")).unwrap();
    let store = wms_storage::SqliteStore::open_in_memory().unwrap();
    let now = chrono::Utc::now();
    let queued = |id: &str, resource: &str| wms_sync::OutboxEntry {
        id: id.into(),
        origin: Some(api.origin()),
        resource_key: resource.into(),
        method: "POST".into(),
        path: "/api/v1/projects/SAMPLE/joint-production:record".into(),
        project_code: Some("SAMPLE".into()),
        headers: [("Idempotency-Key".to_string(), format!("key-{id}"))]
            .into_iter()
            .collect(),
        body: b"{}".to_vec(),
        status: wms_sync::OutboxStatus::Pending,
        attempts: 0,
        next_retry_at: None,
        last_error: None,
        conflict_json: None,
        created_at: now,
    };
    store.enqueue(queued("first", "joint:1")).await.unwrap();
    store.enqueue(queued("same-row", "joint:1")).await.unwrap();
    store.enqueue(queued("other-row", "joint:2")).await.unwrap();

    assert_eq!(api.drain_outbox(&store).await.unwrap(), 1);
    server.join().unwrap();
    let entries = store.pending().await.unwrap();
    let first = entries.iter().find(|entry| entry.id == "first").unwrap();
    assert_eq!(first.status, wms_sync::OutboxStatus::Failed);
    assert!(first.next_retry_at.is_some());
    let same_row = entries.iter().find(|entry| entry.id == "same-row").unwrap();
    assert_eq!(same_row.status, wms_sync::OutboxStatus::Pending);
    assert_eq!(same_row.attempts, 0, "the dependent edit must not be sent");
    assert!(entries.iter().all(|entry| entry.id != "other-row"));
    assert_eq!(attempts.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn a_due_retry_sends_before_the_next_edit_on_the_same_resource() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let requests = Arc::clone(&seen);
    let server = thread::spawn(move || {
        for _ in 0..2 {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut bytes = Vec::new();
            while !bytes.windows(4).any(|end| end == b"\r\n\r\n") {
                let mut buf = [0; 512];
                let len = socket.read(&mut buf).unwrap();
                assert!(len > 0);
                bytes.extend_from_slice(&buf[..len]);
            }
            let header = String::from_utf8_lossy(&bytes).to_ascii_lowercase();
            let key = header
                .lines()
                .find_map(|line| line.strip_prefix("idempotency-key: "))
                .unwrap();
            requests.lock().unwrap().push(key.to_string());
            socket
                .write_all(
                    b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .unwrap();
        }
    });
    let api = WmsApi::new(&format!("http://{addr}")).unwrap();
    let store = wms_storage::SqliteStore::open_in_memory().unwrap();
    let now = chrono::Utc::now();
    for (id, status, attempts, next_retry_at) in [
        (
            "old",
            wms_sync::OutboxStatus::Failed,
            1,
            Some(now - chrono::Duration::seconds(1)),
        ),
        ("new", wms_sync::OutboxStatus::Pending, 0, None),
    ] {
        store
            .enqueue(wms_sync::OutboxEntry {
                id: id.into(),
                origin: Some(api.origin()),
                resource_key: "joint:1".into(),
                method: "PATCH".into(),
                path: "/api/v1/welders/1".into(),
                project_code: None,
                headers: [("Idempotency-Key".into(), format!("key-{id}"))]
                    .into_iter()
                    .collect(),
                body: b"{}".to_vec(),
                status,
                attempts,
                next_retry_at,
                last_error: None,
                conflict_json: None,
                created_at: if id == "old" {
                    now - chrono::Duration::seconds(2)
                } else {
                    now
                },
            })
            .await
            .unwrap();
    }

    assert_eq!(api.drain_outbox(&store).await.unwrap(), 2);
    server.join().unwrap();
    assert_eq!(seen.lock().unwrap().as_slice(), ["key-old", "key-new"]);
    assert!(store.pending().await.unwrap().is_empty());
}

/// Both 409s reach the queue; only a version conflict may open "keep mine".
#[tokio::test]
async fn idempotency_reuse_is_parked_as_refused_not_as_a_version_conflict() {
    let (base, server) = http_server(vec![(
        "409 Conflict",
        br#"{"error":{"code":"idempotency_key_reuse","message":"The key was reused with a different body"}}"#.to_vec(),
    )]);
    let api = WmsApi::new(&base).unwrap();
    let store = wms_storage::SqliteStore::open_in_memory().unwrap();
    store
        .enqueue(wms_sync::OutboxEntry {
            id: "reused".into(),
            origin: Some(api.origin()),
            resource_key: "welder:7".into(),
            method: "PATCH".into(),
            path: "/api/v1/welders/7".into(),
            project_code: None,
            headers: [(
                "Idempotency-Key".to_string(),
                "22222222-2222-2222-2222-222222222222".to_string(),
            )]
            .into_iter()
            .collect(),
            body: br#"{"version":2,"name":"A"}"#.to_vec(),
            status: wms_sync::OutboxStatus::Pending,
            attempts: 0,
            next_retry_at: None,
            last_error: None,
            conflict_json: None,
            created_at: chrono::Utc::now(),
        })
        .await
        .unwrap();

    assert_eq!(api.drain_outbox(&store).await.unwrap(), 0);
    server.join().unwrap();
    let entry = store
        .pending()
        .await
        .unwrap()
        .into_iter()
        .find(|entry| entry.id == "reused")
        .unwrap();
    assert_eq!(
        entry.status,
        wms_sync::OutboxStatus::Failed,
        "key reuse is refused, not parked as a conflict"
    );
    assert!(
        entry.conflict_json.is_none(),
        "no conflict body means no 'Keep mine' button pointing at a dead key"
    );
    assert!(
        entry.next_retry_at.is_none(),
        "the same bytes will be refused again; retrying is not the answer"
    );
    assert!(
        entry
            .last_error
            .as_deref()
            .is_some_and(|text| text.contains("idempotency_key_reuse")),
        "the operator must be told WHICH 409 this was: {:?}",
        entry.last_error
    );
    // A refused entry holds back later edits of the same row: they were typed
    // on a state the server never accepted.
    assert!(wms_sync::rules::blocks_following(entry.status));
}

/// Control case for the test above: a real version conflict DOES store
/// the server's body and stays open for "Keep mine".
#[tokio::test]
async fn a_version_conflict_keeps_the_server_row_for_keep_mine() {
    let (base, server) = http_server(vec![(
        "409 Conflict",
        br#"{"error":{"code":"conflict","message":"Somebody changed it","conflict":{"resource":"welder","id":7,"expectedVersion":2,"currentVersion":5,"changedFields":["name"]}}}"#.to_vec(),
    )]);
    let api = WmsApi::new(&base).unwrap();
    let store = wms_storage::SqliteStore::open_in_memory().unwrap();
    store
        .enqueue(wms_sync::OutboxEntry {
            id: "stale".into(),
            origin: Some(api.origin()),
            resource_key: "welder:7".into(),
            method: "PATCH".into(),
            path: "/api/v1/welders/7".into(),
            project_code: None,
            headers: Default::default(),
            body: br#"{"version":2,"name":"A"}"#.to_vec(),
            status: wms_sync::OutboxStatus::Pending,
            attempts: 0,
            next_retry_at: None,
            last_error: None,
            conflict_json: None,
            created_at: chrono::Utc::now(),
        })
        .await
        .unwrap();

    assert_eq!(api.drain_outbox(&store).await.unwrap(), 0);
    server.join().unwrap();
    let entry = store
        .pending()
        .await
        .unwrap()
        .into_iter()
        .find(|entry| entry.id == "stale")
        .unwrap();
    assert_eq!(entry.status, wms_sync::OutboxStatus::Conflict);
    let conflict = entry
        .conflict_json
        .expect("the server row is what we re-stamp from");
    let parsed: wms_contract::ConflictBody = serde_json::from_str(&conflict).unwrap();
    assert_eq!(parsed.current_version, 5);
    assert!(
        api.keep_mine(&store, "stale").await.unwrap(),
        "'keep mine' must be able to re-stamp a real conflict"
    );
}

#[test]
fn a_locally_built_entry_is_stamped_with_this_client_origin() {
    let api = WmsApi::new("http://127.0.0.1:5233").unwrap();
    let entry = wms_sync::OutboxEntry {
        id: "local".into(),
        origin: None,
        resource_key: "PATCH:/api/v1/projects/P/data-control/rows".into(),
        method: "PATCH".into(),
        path: "/api/v1/projects/P/data-control/rows".into(),
        project_code: Some("P".into()),
        headers: Default::default(),
        body: b"{}".to_vec(),
        status: wms_sync::OutboxStatus::Pending,
        attempts: 0,
        next_retry_at: None,
        last_error: None,
        conflict_json: None,
        created_at: chrono::Utc::now(),
    };
    let stamped = api.stamp_entry(entry);
    assert_eq!(stamped.origin, Some(api.origin()));

    // An entry that already names a server is left alone: a stale queue from
    // another backend must not be re-pointed at this one.
    let other = wms_sync::ServerOrigin::parse("http://127.0.0.1:5999").unwrap();
    let already = api.stamp_entry(wms_sync::OutboxEntry {
        origin: Some(other.clone()),
        ..stamped.clone()
    });
    assert_eq!(already.origin, Some(other));
}
