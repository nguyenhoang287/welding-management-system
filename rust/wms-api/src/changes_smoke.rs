//! Explicit smoke test against an isolated PostgreSQL-backed WMS Server.
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;
use tempfile::tempdir;
use wms_contract::{
    PagedResult, SignInRequest,
    data_control::{DataControlPatch, DataControlRowDto},
};
use wms_storage::SqliteStore;
use wms_sync::SyncStore;

use crate::WmsApi;

struct Proxy {
    address: std::net::SocketAddr,
    online: Arc<AtomicBool>,
    stopped: Arc<AtomicBool>,
}

impl Proxy {
    fn new(upstream: std::net::SocketAddr) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let online = Arc::new(AtomicBool::new(true));
        let stopped = Arc::new(AtomicBool::new(false));
        let network = online.clone();
        let ending = stopped.clone();
        std::thread::spawn(move || {
            for socket in listener.incoming() {
                if ending.load(Ordering::SeqCst) {
                    break;
                }
                let Ok(mut local) = socket else { continue };
                if !network.load(Ordering::SeqCst) {
                    continue;
                }
                let mut server = TcpStream::connect(upstream).unwrap();
                let mut to_server = server.try_clone().unwrap();
                let mut to_local = local.try_clone().unwrap();
                std::thread::spawn(move || {
                    let _ = std::io::copy(&mut local, &mut to_server);
                    let _ = to_server.shutdown(Shutdown::Write);
                });
                std::thread::spawn(move || {
                    let _ = std::io::copy(&mut server, &mut to_local);
                    let _ = to_local.shutdown(Shutdown::Write);
                });
            }
        });
        Self {
            address,
            online,
            stopped,
        }
    }
}

impl Drop for Proxy {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(self.address);
    }
}

type Grid = PagedResult<DataControlRowDto>;

#[tokio::test]
#[ignore = "requires the isolated loopback WMS fixture (never a running installation)"]
async fn real_server_edit_and_unlink_reach_an_offline_profile() {
    let upstream: std::net::SocketAddr = std::env::var("WMS_SYNC_SMOKE_ADDRESS")
        .expect("isolated WMS smoke address")
        .parse()
        .unwrap();
    assert!(upstream.ip().is_loopback() && upstream.port() >= 49152);
    let project = std::env::var("WMS_SYNC_SMOKE_PROJECT").expect("isolated WMS smoke project");
    assert!(
        project.starts_with("SYNC-FIXTURE-")
            && project
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-')
    );
    let password = std::env::var("WMS_SYNC_SMOKE_PASSWORD").expect("fixture account password");

    let proxy = Proxy::new(upstream);
    let follower_url = format!("http://{}", proxy.address);
    let writer = WmsApi::new(&format!("http://{upstream}")).unwrap();
    let mut follower = WmsApi::new(&follower_url).unwrap();
    follower.client = reqwest::Client::builder()
        .pool_max_idle_per_host(0)
        .timeout(Duration::from_secs(20))
        .build()
        .unwrap();

    let sign_in = |name: &str| SignInRequest {
        username: name.into(),
        password: password.clone(),
        device_label: Some("isolated sync smoke".into()),
    };
    writer.sign_in(&sign_in("sync_writer")).await.unwrap();
    let follower_session = follower.sign_in(&sign_in("sync_follower")).await.unwrap();
    let grid = format!("/api/v1/projects/{project}/data-control?page=1&pageSize=100");
    let edit = format!("/api/v1/projects/{project}/data-control/rows");
    let profile = tempdir().unwrap();
    let db = profile.path().join("follower.db");
    let store = SqliteStore::open(&db).unwrap();
    assert!(
        follower
            .poll_change_feed(&store, Some(&project))
            .await
            .unwrap()
    );
    let old = follower.cached_get::<Grid>(&store, &grid).await.unwrap();
    assert!(!old.cached);
    let old_row = old.data.items.first().expect("the fake WPS joint");
    assert_eq!(
        (old_row.drawing_no.as_str(), old_row.joint_no.as_str()),
        ("SYNC-DRAW", "SYNC-JOINT")
    );
    assert_eq!(old_row.values["location"], "OLD-SYNC-LOCATION");
    assert_eq!(old_row.values["summaryReportNo"], "OLD-SYNC-REPORT");

    let second = old
        .data
        .items
        .iter()
        .find(|row| row.joint_no == "SYNC-JOINT-2")
        .unwrap();
    let first_version = old_row.report_versions["Summary"];
    assert_eq!(second.report_versions["Summary"], first_version);
    let report_patch = |row: &DataControlRowDto, text: &str| DataControlPatch {
        drawing_no: row.drawing_no.clone(),
        joint_no: row.joint_no.clone(),
        version: row.version,
        values: [("summaryRemark".into(), Some(text.into()))].into(),
        report_versions: row.report_versions.clone(),
    };
    writer
        .send_with_refresh(
            reqwest::Method::PATCH,
            &edit,
            Some(serde_json::to_vec(&report_patch(old_row, "A's QC decision")).unwrap()),
            Some(uuid::Uuid::new_v4().to_string()),
        )
        .await
        .unwrap();

    let pending = report_patch(second, "B's unsent draft");
    let pending_bytes = serde_json::to_vec(&pending).unwrap();
    let draft = wms_sync::OutboxEntry {
        id: "report-conflict-fixture".into(),
        origin: Some(follower.origin()),
        resource_key: format!("report:{}", first_version.report_id),
        method: "PATCH".into(),
        path: edit.clone(),
        project_code: Some(project.clone()),
        headers: [("Idempotency-Key".into(), uuid::Uuid::new_v4().to_string())].into(),
        body: pending_bytes.clone(),
        status: wms_sync::OutboxStatus::Pending,
        attempts: 0,
        next_retry_at: None,
        last_error: None,
        conflict_json: None,
        created_at: chrono::Utc::now(),
    };
    store.enqueue(draft.clone()).await.unwrap();
    assert_eq!(follower.drain_outbox(&store).await.unwrap(), 0);
    let stopped = store.pending().await.unwrap().pop().unwrap();
    assert_eq!(stopped.status, wms_sync::OutboxStatus::Conflict);
    assert_eq!(stopped.body, pending_bytes);
    let conflict: wms_contract::ConflictBody =
        serde_json::from_str(stopped.conflict_json.as_deref().unwrap()).unwrap();
    assert_eq!(conflict.resource, "report_document");
    assert_eq!(conflict.id, first_version.report_id);
    assert_eq!(conflict.expected_version, first_version.version);
    assert_eq!(conflict.current_version, first_version.version + 1);
    assert_eq!(
        conflict.current.as_ref().unwrap()["notes"],
        "A's QC decision"
    );
    let after_conflict = writer.data_control(&project, 1, 100, "").await.unwrap();
    assert!(
        after_conflict
            .items
            .iter()
            .all(|row| row.values["summaryRemark"] == "A's QC decision")
    );
    let dest = DataControlPatch {
        report_versions: Default::default(),
        drawing_no: second.drawing_no.clone(),
        joint_no: second.joint_no.clone(),
        version: second.version,
        values: [
            ("summaryReportNo".into(), Some("DEST-SYNC-REPORT".into())),
            (
                "summaryRemark".into(),
                Some("must not overwrite destination".into()),
            ),
        ]
        .into(),
    };
    let relink_conflict = writer
        .send_with_refresh(
            reqwest::Method::PATCH,
            &edit,
            Some(serde_json::to_vec(&dest).unwrap()),
            Some(uuid::Uuid::new_v4().to_string()),
        )
        .await
        .unwrap_err();
    assert_eq!(relink_conflict.status(), Some(409));
    assert_eq!(
        relink_conflict
            .error()
            .unwrap()
            .conflict
            .as_ref()
            .unwrap()
            .current
            .as_ref()
            .unwrap()["notes"],
        "do not replace destination"
    );
    assert!(follower.keep_mine(&store, &draft.id).await.unwrap());
    let ready = store.pending().await.unwrap().pop().unwrap();
    let restamped: DataControlPatch = serde_json::from_slice(&ready.body).unwrap();
    assert_eq!(
        restamped.version, pending.version,
        "do not re-stamp the weld-map version"
    );
    assert_eq!(
        restamped.report_versions["Summary"].version,
        first_version.version + 1
    );
    assert_eq!(follower.drain_outbox(&store).await.unwrap(), 1);
    let resolved = writer.data_control(&project, 1, 100, "").await.unwrap();
    assert!(
        resolved
            .items
            .iter()
            .all(|row| row.values["summaryRemark"] == "B's unsent draft")
    );
    assert!(
        resolved
            .items
            .iter()
            .all(|row| row.report_versions["Summary"].version == first_version.version + 2)
    );

    // Our accepted write invalidates B's cache too. Warm it before disconnecting.
    assert!(
        !follower
            .cached_get::<Grid>(&store, &grid)
            .await
            .unwrap()
            .cached
    );

    proxy.online.store(false, Ordering::SeqCst);
    assert!(
        follower
            .cached_get::<Grid>(&store, &grid)
            .await
            .unwrap()
            .cached
    );
    let patch = DataControlPatch {
        report_versions: Default::default(),
        drawing_no: old_row.drawing_no.clone(),
        joint_no: old_row.joint_no.clone(),
        version: old_row.version,
        values: [
            ("location".into(), Some("NEW-SYNC-LOCATION".into())),
            ("summaryReportNo".into(), None),
        ]
        .into(),
    };
    writer
        .send_with_refresh(
            reqwest::Method::PATCH,
            &edit,
            Some(serde_json::to_vec(&patch).unwrap()),
            Some(uuid::Uuid::new_v4().to_string()),
        )
        .await
        .unwrap();
    assert!(
        follower
            .poll_change_feed(&store, Some(&project))
            .await
            .is_err()
    );
    assert!(
        store
            .cache_get(&follower.cache_key(&grid))
            .await
            .unwrap()
            .is_some()
    );
    proxy.online.store(true, Ordering::SeqCst);
    assert!(
        follower
            .poll_change_feed(&store, Some(&project))
            .await
            .unwrap()
    );
    assert!(
        store
            .cache_get(&follower.cache_key(&grid))
            .await
            .unwrap()
            .is_none()
    );
    let updated = follower.cached_get::<Grid>(&store, &grid).await.unwrap();
    assert_eq!(
        updated.data.items[0].values["location"],
        "NEW-SYNC-LOCATION"
    );
    assert!(
        updated.data.items[0]
            .values
            .get("summaryReportNo")
            .is_none_or(String::is_empty)
    );

    drop(store);
    let reopened = SqliteStore::open(&db).unwrap();
    let restarted = WmsApi::new(&follower_url).unwrap();
    restarted.restore_session(&follower_session).await;
    assert!(
        !restarted
            .poll_change_feed(&reopened, Some(&project))
            .await
            .unwrap()
    );
    let persisted = reopened
        .cache_get(&restarted.cache_key(&grid))
        .await
        .unwrap()
        .unwrap();
    let grid: Grid = serde_json::from_slice(&persisted.body).unwrap();
    assert_eq!(grid.items[0].values["location"], "NEW-SYNC-LOCATION");
    assert!(
        grid.items[0]
            .values
            .get("summaryReportNo")
            .is_none_or(String::is_empty)
    );
}
