use wms_api::WmsApi;
use wms_contract::SignInRequest;
use wms_contract::registers::{CreateWelderRequest, UpdateWelderRequest};
use wms_storage::SqliteStore;
use wms_sync::SyncStore;
use wms_sync::register_write::{PendingRegisterWrite, RegisterTarget};

/// Exercises the register writes through the SAME path the desktop takes: enqueue
/// into the outbox, drain it, then read the register back. It writes real rows, so
/// it is a manual smoke on a dev database, not a test.
///
/// <para>What it proves, in order:</para>
/// <list type="number">
/// <item><description>a queued create leaves the queue and lands, exactly once —
/// a second drain sends nothing;</description></item>
/// <item><description>a successful write drops the cached list it made
/// stale;</description></item>
/// <item><description>an EDIT carrying a stale version is parked as a CONFLICT
/// (not retried), the server's 409 body survives, and "keep mine" re-stamps the
/// version and lands;</description></item>
/// <item><description>a version-checked DELETE removes the row.</description></item>
/// </list>
#[tokio::main]
async fn main() {
    let base = std::env::var("WMS_API_URL").unwrap_or_else(|_| "http://127.0.0.1:5233".into());
    let username = std::env::var("WMS_USERNAME").unwrap_or_else(|_| "admin".into());
    let password = std::env::var("WMS_PASSWORD")
        .expect("set WMS_PASSWORD to an authorized test account password");

    let api = WmsApi::new(&base).expect("valid API URL");
    api.sign_in(&SignInRequest {
        username,
        password,
        device_label: Some("Rust register smoke".into()),
    })
    .await
    .expect("sign in");

    // A throwaway database file per run: the outbox is per-machine state and
    // reusing the real sync.db would leave test rows in the developer's app.
    let path = std::env::temp_dir().join(format!("wms-register-smoke-{}.db", uuid_like()));
    let store = SqliteStore::open(&path).expect("open local store");
    let origin = wms_sync::ServerOrigin::parse(&base).expect("valid server origin");

    let name = format!("RUST-SMOKE-{}", uuid_like());
    let request = CreateWelderRequest {
        name: name.clone(),
        dob: None,
        id_number: None,
        phone: Some("0900000000".into()),
        notes: Some("created by wms-register-smoke".into()),
        status: None,
    };

    // 0. Seed the cache the way the Registers screen does, so step 3 can prove the
    //    write dropped it. Without this the invalidation could be a no-op and the
    //    smoke would still pass.
    // The API client scopes every cache key to the server origin; an unscoped
    // seed would sit outside the invalidation prefix and this smoke would report
    // a stale-cache bug production does not have.
    let roster_key =
        wms_sync::origin::scoped_cache_key(&origin, "/api/v1/welders?page=1&pageSize=200");
    store
        .cache_put(wms_sync::CachedResponse {
            resource_key: roster_key.clone(),
            body: b"[]".to_vec(),
            fetched_at: chrono::Utc::now(),
        })
        .await
        .expect("seed cache");

    // 1. Queue exactly what the UI would queue. `to_entry` leaves the origin
    // unset on purpose (a caller must know which server it is writing to); the
    // drain refuses a legacy row rather than moving it to the current backend.
    let write = PendingRegisterWrite::create(RegisterTarget::Welder, None, None, &request)
        .expect("build create");
    let mut entry = write.to_entry();
    entry.origin = Some(origin.clone());
    store.enqueue(entry).await.expect("enqueue");
    assert_eq!(store.pending().await.expect("pending").len(), 1);

    // 2. Drain: the queued row leaves the outbox and the server has the welder.
    let sent = api.drain_outbox(&store).await.expect("drain");
    assert!(sent >= 1, "the queued welder was not sent");
    assert!(
        store.pending().await.expect("pending").is_empty(),
        "the outbox should be empty after a successful drain"
    );

    // 3. A second drain must not send it again.
    let resent = api.drain_outbox(&store).await.expect("second drain");
    assert_eq!(resent, 0, "an empty outbox must not resend anything");

    // 3b. The drain dropped the cached roster, so the next read cannot replay a
    //     list that does not contain the new welder.
    assert!(
        store
            .cache_get(&roster_key)
            .await
            .expect("cache get")
            .is_none(),
        "a successful write must invalidate the cached roster"
    );

    // 4. The register really contains it. The comparison ignores case on purpose:
    // WelderName.NormalizeName strips diacritics and uppercases on the server, so
    // what comes back is never byte-identical to what was typed.
    let page = api
        .welders_matching(Some(&name), 1, 200)
        .await
        .expect("list welders");
    let created = page
        .items
        .iter()
        .find(|row| row.name.eq_ignore_ascii_case(&name))
        .expect("the created welder is missing from the register")
        .clone();

    // 5. An edit written against a version that has moved on is a CONFLICT. The
    //    server also bumped the row itself, so version 1 is now stale.
    api.update_welder(
        created.id,
        &UpdateWelderRequest {
            version: created.version,
            name: None,
            dob: None,
            id_number: None,
            phone: Some("0911111111".into()),
            notes: None,
            status: None,
        },
    )
    .await
    .expect("bump the row so the queued edit is stale");

    let stale = PendingRegisterWrite::update(
        RegisterTarget::Welder,
        None,
        created.id,
        &UpdateWelderRequest {
            version: created.version,
            name: None,
            dob: None,
            id_number: None,
            phone: Some("0922222222".into()),
            notes: None,
            status: None,
        },
    )
    .expect("build stale edit");
    let mut stale_entry = stale.to_entry();
    stale_entry.origin = Some(origin.clone());
    store.enqueue(stale_entry).await.expect("enqueue edit");
    let sent = api.drain_outbox(&store).await.expect("drain stale edit");
    assert_eq!(sent, 0, "a refused edit must not count as sent");

    let parked = store.pending().await.expect("pending");
    let conflict = parked
        .iter()
        .find(|entry| entry.id == stale.id)
        .expect("the refused edit must stay queued");
    assert_eq!(
        conflict.status,
        wms_sync::OutboxStatus::Conflict,
        "a 409 must park the entry as a conflict, not retry it"
    );
    assert!(
        conflict.conflict_json.is_some(),
        "the server's 409 body must travel back through the entry"
    );

    // 6. "Keep mine": re-stamp the stale version with the current one and send.
    assert!(
        api.keep_mine(&store, &stale.id).await.expect("keep mine"),
        "keep mine must re-stamp and requeue"
    );
    let sent = api.drain_outbox(&store).await.expect("drain kept edit");
    assert_eq!(sent, 1, "the re-stamped edit must land");

    let after_edit = api
        .welders_matching(Some(&name), 1, 200)
        .await
        .expect("list welders")
        .items
        .into_iter()
        .find(|row| row.id == created.id)
        .expect("the welder is still there");
    assert_eq!(
        after_edit.phone.as_deref(),
        Some("0922222222"),
        "keep mine must send MY value, not the other person's"
    );

    // 7. A version-checked DELETE removes the row. 404 on a re-delivered DELETE
    //    counts as done (the row is gone, which is what was asked).
    let latest_version = after_edit.version;
    let delete =
        PendingRegisterWrite::delete(RegisterTarget::Welder, None, created.id, latest_version)
            .expect("build delete");
    let mut delete_entry = delete.to_entry();
    delete_entry.origin = Some(origin.clone());
    store.enqueue(delete_entry).await.expect("enqueue delete");
    let sent = api.drain_outbox(&store).await.expect("drain delete");
    assert_eq!(sent, 1, "the delete must land");
    assert!(
        api.welders_matching(Some(&name), 1, 200)
            .await
            .expect("list welders")
            .items
            .iter()
            .all(|row| row.id != created.id),
        "a deleted welder must leave the register"
    );

    // 8. The "Waiting to be sent" screen's two buttons, on the same store the
    //    desktop uses: an entry parked by a failure must become sendable again
    //    ("Try again"), and abandoning one must actually remove it ("Discard").
    let parked = PendingRegisterWrite::create(
        RegisterTarget::Welder,
        None,
        None,
        &CreateWelderRequest {
            name: format!("RUST-SMOKE-DISCARD-{}", uuid_like()),
            dob: None,
            id_number: None,
            phone: None,
            notes: Some("never sent: the smoke discards it".into()),
            status: None,
        },
    )
    .expect("build parked");
    let mut parked_entry = parked.to_entry();
    parked_entry.origin = Some(origin.clone());
    store.enqueue(parked_entry).await.expect("enqueue parked");
    assert_eq!(store.pending().await.expect("pending").len(), 1);

    store
        .mark_failed(
            &parked.id,
            "simulated network failure",
            Some(chrono::Utc::now() + chrono::Duration::seconds(600)),
        )
        .await
        .expect("mark failed");
    let failed = store.pending().await.expect("pending");
    assert_eq!(failed[0].status, wms_sync::OutboxStatus::Failed);
    assert!(
        failed[0].next_retry_at.is_some(),
        "a failure must park the entry behind a retry time"
    );

    store.reset_retry(&parked.id).await.expect("reset retry");
    let reset = store.pending().await.expect("pending");
    assert_eq!(reset[0].status, wms_sync::OutboxStatus::Pending);
    assert!(
        reset[0].next_retry_at.is_none(),
        "Try again must clear the backoff, not leave the entry parked"
    );

    store.discard(&parked.id).await.expect("discard");
    assert!(
        store.pending().await.expect("pending").is_empty(),
        "Discard must remove the entry from the queue"
    );

    let _ = std::fs::remove_file(&path);
    println!("Rust register smoke OK: created/edited/deleted welder {name}, drain sent {sent}");
    api.logout().await.expect("logout");
}

fn uuid_like() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}
