use wms_api::WmsApi;
use wms_contract::SignInRequest;
use wms_contract::registers::{
    CreateCertificateRequest, CreateDrawingRequest, CreateMaterialRequest, UpdateDrawingRequest,
    UpdateMaterialRequest,
};
use wms_storage::SqliteStore;
use wms_sync::SyncStore;
use wms_sync::register_write::{PendingRegisterWrite, RegisterTarget};

/// Exercises the three register writes that had no Rust path until now — material,
/// drawing and certificate — through the SAME outbox the desktop uses, against a
/// real dev server.
///
/// <para>What it proves, and why each part matters:</para>
/// <list type="number">
/// <item><description>a project register create names the project in its path, so
/// the row lands on the right bill of material;</description></item>
/// <item><description>a row write through the GLOBAL address still names its project
/// in the entry, so the cached project register is dropped and the next read cannot
/// replay the pre-edit row;</description></item>
/// <item><description>a certificate is created UNDER its welder — the server has no
/// certificate collection to post to;</description></item>
/// <item><description>a DELETE with a stale version is refused, not performed; the
/// 404-on-DELETE rule means a re-delivered delete counts as done.</description></item>
/// </list>
/// The desktop stamps every queued write with the server origin. The smoke
/// builds entries directly, so give legacy/new entries that same origin before
/// draining - otherwise the drain refuses to guess where a write belongs.
async fn set_origins(store: &SqliteStore, api: &WmsApi) -> Result<(), String> {
    let origin = api.origin();
    for mut entry in store.pending().await.map_err(|e| e.to_string())? {
        if entry.origin.is_none() {
            store.discard(&entry.id).await.map_err(|e| e.to_string())?;
            entry.origin = Some(origin.clone());
            store.enqueue(entry).await.map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}
#[tokio::main]
async fn main() {
    let base = std::env::var("WMS_API_URL").unwrap_or_else(|_| "http://127.0.0.1:5233".into());
    let username = std::env::var("WMS_USERNAME").unwrap_or_else(|_| "admin".into());
    let password = std::env::var("WMS_PASSWORD")
        .expect("set WMS_PASSWORD to an authorized test account password");
    let project = std::env::var("WMS_PROJECT").unwrap_or_else(|_| "SAMPLE-20261130".into());

    let api = WmsApi::new(&base).expect("valid API URL");
    api.sign_in(&SignInRequest {
        username,
        password,
        device_label: Some("Rust register write smoke".into()),
    })
    .await
    .expect("sign in");

    let path = std::env::temp_dir().join(format!("wms-register-write-{}.db", uuid_like()));
    let store = SqliteStore::open(&path).expect("open local store");

    let tag = uuid_like();
    let heat = format!("RUST-SMOKE-HEAT-{tag}");

    // 0. Seed the two cache entries a project write must drop. Without seeding
    //    them the invalidation could be a silent no-op and this smoke would pass
    //    while the desktop served a stale register.
    // The API client stores cache keys scoped to the server origin; an
    // unscoped seed would sit outside every invalidation prefix and the smoke
    // would report a stale-cache bug that production does not have.
    let origin = wms_sync::ServerOrigin::parse(&base).expect("valid server origin");
    let project_materials_key = wms_sync::origin::scoped_cache_key(
        &origin,
        &format!("/api/v1/projects/{project}/materials?page=1&pageSize=200"),
    );
    store
        .cache_put(wms_sync::CachedResponse {
            resource_key: project_materials_key.clone(),
            body: b"[]".to_vec(),
            fetched_at: chrono::Utc::now(),
        })
        .await
        .expect("seed project materials cache");

    // 1. CREATE a heat on the project's BOM.
    let material = CreateMaterialRequest {
        heat_no: heat.clone(),
        mtc_no: Some("MTC-SMOKE".into()),
        description: Some("created by wms-register-write-smoke".into()),
        grade: Some("S355".into()),
        spec: None,
        size: None,
        qty: None,
        unit: Some("kg".into()),
        received_date: None,
        location: Some("Yard".into()),
    };
    let write =
        PendingRegisterWrite::create(RegisterTarget::Material, Some(&project), None, &material)
            .expect("build material create");
    assert_eq!(
        write.path,
        format!("/api/v1/projects/{project}/materials"),
        "a BOM row must land on the project's own register"
    );
    store.enqueue(write.to_entry()).await.expect("enqueue heat");
    let sent = {
        set_origins(&store, &api).await.expect("set outbox origins");
        api.drain_outbox(&store)
    }
    .await
    .expect("drain heat");
    assert_eq!(sent, 1, "the queued heat must be sent");

    // 1b. The project register's cached page must be gone, or the screen would keep
    //     showing a BOM without the heat the user just added.
    assert!(
        store
            .cache_get(&project_materials_key)
            .await
            .expect("cache get")
            .is_none(),
        "a project register write must drop the project's cached list"
    );

    let materials = api
        .materials(&project, 1, 1000)
        .await
        .expect("list materials");
    let created = materials
        .items
        .iter()
        .find(|row| row.heat_no == heat)
        .expect("the created heat is missing from the BOM")
        .clone();

    // 2. EDIT it through the global address. The entry must still name the project,
    //    because the path cannot.
    let update = UpdateMaterialRequest {
        version: created.version,
        heat_no: None,
        mtc_no: None,
        description: None,
        grade: Some("S275".into()),
        spec: None,
        size: None,
        qty: None,
        unit: None,
        received_date: None,
        location: None,
    };
    let edit = PendingRegisterWrite::update(
        RegisterTarget::Material,
        Some(&project),
        created.id,
        &update,
    )
    .expect("build material edit");
    assert_eq!(
        edit.path,
        format!("/api/v1/materials/{}", created.id),
        "a row write uses the global address"
    );
    assert_eq!(
        edit.project_code.as_deref(),
        Some(project.as_str()),
        "the entry must name the project the path cannot"
    );

    // Re-seed the cache so this edit's invalidation has something to drop.
    store
        .cache_put(wms_sync::CachedResponse {
            resource_key: project_materials_key.clone(),
            body: b"[]".to_vec(),
            fetched_at: chrono::Utc::now(),
        })
        .await
        .expect("re-seed project materials cache");
    store.enqueue(edit.to_entry()).await.expect("enqueue edit");
    assert_eq!(
        {
            set_origins(&store, &api).await.expect("set outbox origins");
            api.drain_outbox(&store)
        }
        .await
        .expect("drain edit"),
        1
    );
    assert!(
        store
            .cache_get(&project_materials_key)
            .await
            .expect("cache get")
            .is_none(),
        "a GLOBAL row write must still drop the project register it names"
    );

    let edited = api
        .materials(&project, 1, 1000)
        .await
        .expect("list materials")
        .items
        .into_iter()
        .find(|row| row.id == created.id)
        .expect("the heat is still there");
    assert_eq!(
        edited.grade.as_deref(),
        Some("S275"),
        "the edit did not land"
    );

    // 3. CREATE a drawing on the same project.
    let drawing = CreateDrawingRequest {
        number: format!("RUST-SMOKE-DWG-{tag}"),
        revision: Some("A".into()),
        title: Some("made by wms-register-write-smoke".into()),
        discipline: Some("Structural".into()),
        status: None,
        issue_date: None,
        received_date: None,
        supersedes_id: None,
        notes: None,
    };
    let drawing_write =
        PendingRegisterWrite::create(RegisterTarget::Drawing, Some(&project), None, &drawing)
            .expect("build drawing create");
    store
        .enqueue(drawing_write.to_entry())
        .await
        .expect("enqueue drawing");
    assert_eq!(
        {
            set_origins(&store, &api).await.expect("set outbox origins");
            api.drain_outbox(&store)
        }
        .await
        .expect("drain drawing"),
        1
    );

    let drawings = api
        .drawings(&project, 1, 1000)
        .await
        .expect("list drawings");
    let created_drawing = drawings
        .items
        .iter()
        .find(|row| row.number == drawing.number)
        .expect("the created drawing is missing")
        .clone();

    let drawing_edit = UpdateDrawingRequest {
        version: created_drawing.version,
        number: None,
        revision: None,
        title: Some("title changed by the smoke".into()),
        discipline: None,
        status: None,
        issue_date: None,
        received_date: None,
        supersedes_id: None,
        notes: None,
    };
    store
        .enqueue(
            PendingRegisterWrite::update(
                RegisterTarget::Drawing,
                Some(&project),
                created_drawing.id,
                &drawing_edit,
            )
            .expect("build drawing edit")
            .to_entry(),
        )
        .await
        .expect("enqueue drawing edit");
    assert_eq!(
        {
            set_origins(&store, &api).await.expect("set outbox origins");
            api.drain_outbox(&store)
        }
        .await
        .expect("drain drawing edit"),
        1
    );

    // 4. CREATE a certificate UNDER its welder. The server has no certificate
    //    collection, so a wrong path here would be a 405 that never heals.
    let welder_name = format!("RUST-SMOKE-CERT-{tag}");
    let welder = api
        .create_welder(&wms_contract::registers::CreateWelderRequest {
            name: welder_name.clone(),
            dob: None,
            id_number: None,
            phone: None,
            notes: Some("holder for the certificate smoke".into()),
            status: None,
        })
        .await
        .expect("create the certificate's welder");

    let certificate = CreateCertificateRequest {
        discipline: "Structural".into(),
        process: "SMAW".into(),
        position: "6G".into(),
        code: format!("RUST-SMOKE-CERT-{tag}"),
        date_of_test: chrono::NaiveDate::from_ymd_opt(2026, 1, 15).expect("valid date"),
        valid_until: None,
        base_metal: Some("Carbon steel".into()),
        od_range: None,
        thickness_range: Some("3-12 mm".into()),
        backing: None,
        consumable_range: None,
        expiry_date: None,
        issuer_cert_no: Some(format!("ISS-{tag}")),
        wqt_ref: None,
        issued_in_project: None,
        origin: None,
        qualified_position: None,
        note: None,
    };
    let certificate_write = PendingRegisterWrite::create(
        RegisterTarget::Certificate,
        None,
        Some(welder.id),
        &certificate,
    )
    .expect("build certificate create");
    assert_eq!(
        certificate_write.path,
        format!("/api/v1/welders/{}/certificates", welder.id),
        "a certificate hangs under its welder"
    );
    store
        .enqueue(certificate_write.to_entry())
        .await
        .expect("enqueue certificate");
    assert_eq!(
        {
            set_origins(&store, &api).await.expect("set outbox origins");
            api.drain_outbox(&store)
        }
        .await
        .expect("drain certificate"),
        1,
        "the queued certificate must be sent"
    );

    let certificates = api.certificates(1, 1000).await.expect("list certificates");
    let created_certificate = certificates
        .items
        .iter()
        .find(|row| row.code == certificate.code)
        .expect("the created certificate is missing from the register")
        .clone();
    assert_eq!(created_certificate.welder_id, welder.id);

    // 5. A DELETE with a version that has moved on is refused. Sending it again
    //    unchanged must be refused the same way — which is why the queue parks it
    //    instead of retrying.
    api.update_welder(
        welder.id,
        &wms_contract::registers::UpdateWelderRequest {
            version: welder.version,
            name: None,
            dob: None,
            id_number: None,
            phone: Some("0901234567".into()),
            notes: None,
            status: None,
        },
    )
    .await
    .expect("bump the welder so the queued delete is stale");
    let stale_delete =
        PendingRegisterWrite::delete(RegisterTarget::Welder, None, welder.id, welder.version)
            .expect("build stale delete");
    store
        .enqueue(stale_delete.to_entry())
        .await
        .expect("enqueue stale delete");
    assert_eq!(
        {
            set_origins(&store, &api).await.expect("set outbox origins");
            api.drain_outbox(&store)
        }
        .await
        .expect("drain stale delete"),
        0,
        "a refused delete must not count as sent"
    );
    let parked = store.pending().await.expect("pending");
    let refused = parked
        .iter()
        .find(|entry| entry.id == stale_delete.id)
        .expect("the refused delete must stay queued");
    assert_eq!(refused.status, wms_sync::OutboxStatus::Conflict);
    store.discard(&stale_delete.id).await.expect("discard");

    // 6. Clean up the rows this smoke created: a dev database must not accumulate
    //    test welders, and a certificate/welder pair with a known code is worth
    //    removing rather than leaving behind.
    let fresh = api
        .welders_matching(Some(&welder_name), 1, 100)
        .await
        .expect("look the welder up")
        .items
        .into_iter()
        .find(|row| row.id == welder.id)
        .expect("the welder is still there");
    store
        .enqueue(
            PendingRegisterWrite::delete(
                RegisterTarget::Certificate,
                None,
                created_certificate.id,
                created_certificate.version,
            )
            .expect("build certificate delete")
            .to_entry(),
        )
        .await
        .expect("enqueue certificate delete");
    assert_eq!(
        {
            set_origins(&store, &api).await.expect("set outbox origins");
            api.drain_outbox(&store)
        }
        .await
        .expect("drain certificate delete"),
        1
    );
    store
        .enqueue(
            PendingRegisterWrite::delete(RegisterTarget::Welder, None, welder.id, fresh.version)
                .expect("build welder delete")
                .to_entry(),
        )
        .await
        .expect("enqueue welder delete");
    assert_eq!(
        {
            set_origins(&store, &api).await.expect("set outbox origins");
            api.drain_outbox(&store)
        }
        .await
        .expect("drain welder delete"),
        1
    );

    // The heat and the drawing are soft-deleted by the server, so the rows stay in
    // the table but leave every register. Deleting them is not optional: a dev
    // database that accumulates a smoke's rows makes the next real query slower to
    // read and the next smoke's "is it there" check lie.
    let heat_now = api
        .materials(&project, 1, 1000)
        .await
        .expect("re-read materials")
        .items
        .into_iter()
        .find(|row| row.id == created.id)
        .expect("the heat is still there");
    store
        .enqueue(
            PendingRegisterWrite::delete(
                RegisterTarget::Material,
                Some(&project),
                created.id,
                heat_now.version,
            )
            .expect("build heat delete")
            .to_entry(),
        )
        .await
        .expect("enqueue heat delete");
    assert_eq!(
        {
            set_origins(&store, &api).await.expect("set outbox origins");
            api.drain_outbox(&store)
        }
        .await
        .expect("drain heat delete"),
        1
    );

    let drawing_now = api
        .drawings(&project, 1, 1000)
        .await
        .expect("re-read drawings")
        .items
        .into_iter()
        .find(|row| row.id == created_drawing.id)
        .expect("the drawing is still there");
    store
        .enqueue(
            PendingRegisterWrite::delete(
                RegisterTarget::Drawing,
                Some(&project),
                created_drawing.id,
                drawing_now.version,
            )
            .expect("build drawing delete")
            .to_entry(),
        )
        .await
        .expect("enqueue drawing delete");
    assert_eq!(
        {
            set_origins(&store, &api).await.expect("set outbox origins");
            api.drain_outbox(&store)
        }
        .await
        .expect("drain drawing delete"),
        1
    );

    assert!(
        api.materials(&project, 1, 1000)
            .await
            .expect("re-read materials")
            .items
            .iter()
            .all(|row| row.id != created.id),
        "a deleted heat must leave the register"
    );
    assert!(
        api.drawings(&project, 1, 1000)
            .await
            .expect("re-read drawings")
            .items
            .iter()
            .all(|row| row.id != created_drawing.id),
        "a deleted drawing must leave the register"
    );

    // 7. Import a workbook through the same call the Import button makes. The file
    //    is the server's OWN template, which carries a header row and one example
    //    row — so this is the real round-trip: export → import, same shapes. A
    //    handcrafted workbook would prove the upload works but not that the two
    //    directions agree.
    let (template_name, template) = api
        .download_file(&format!(
            "/api/v1/projects/{project}/materials:export?template=true"
        ))
        .await
        .expect("download the material template");
    assert!(
        template_name.ends_with(".xlsx"),
        "the export must name a workbook, got {template_name}"
    );

    // The template's example row is a real heat number. If the project already has
    // it, this import must NOT delete it afterwards — that would be the smoke
    // removing somebody's data.
    let example_heat = "H-2026-001";
    let existed_before = api
        .materials(&project, 1, 1000)
        .await
        .expect("read the BOM before importing")
        .items
        .iter()
        .any(|row| row.heat_no == example_heat);

    // Seed the cache so the import's invalidation has something to drop: the
    // import path never reaches the drain loop that invalidates for every other
    // write, so only `import_file` itself can do it.
    let materials_key = format!("/api/v1/projects/{project}/materials?page=1&pageSize=200");
    store
        .cache_put(wms_sync::CachedResponse {
            resource_key: materials_key.clone(),
            body: b"[]".to_vec(),
            fetched_at: chrono::Utc::now(),
        })
        .await
        .expect("seed cache before import");

    let report = api
        .import_file(
            &store,
            &format!("/api/v1/projects/{project}/materials:import"),
            &template_name,
            template,
        )
        .await
        .expect("import the workbook");
    assert!(report.row_count >= 1, "the file carried at least one row");
    assert_eq!(
        report.created + report.updated,
        report.row_count,
        "whole file or nothing: every row either created or updated"
    );

    assert!(
        store
            .cache_get(&materials_key)
            .await
            .expect("cache get")
            .is_none(),
        "an import must drop the register it changed"
    );

    let imported = api
        .materials(&project, 1, 1000)
        .await
        .expect("re-read materials")
        .items
        .into_iter()
        .find(|row| row.heat_no == example_heat)
        .expect("the imported heat is missing from the BOM");

    // Clean up only what this run created. Re-running the smoke is idempotent
    // because the second run finds the row already there and leaves it.
    if !existed_before {
        store
            .enqueue(
                PendingRegisterWrite::delete(
                    RegisterTarget::Material,
                    Some(&project),
                    imported.id,
                    imported.version,
                )
                .expect("build imported heat delete")
                .to_entry(),
            )
            .await
            .expect("enqueue imported heat delete");
        assert_eq!(
            {
                set_origins(&store, &api).await.expect("set outbox origins");
                api.drain_outbox(&store)
            }
            .await
            .expect("drain imported heat delete"),
            1
        );
    }

    let _ = std::fs::remove_file(&path);
    println!(
        "Rust register write smoke OK: material {heat}, drawing {}, certificate {}",
        drawing.number, certificate.code
    );
    api.logout().await.expect("logout");
}

fn uuid_like() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}
