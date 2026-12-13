use super::*;
use crate::migrations;
use std::collections::BTreeMap;
use std::path::Path;

/// The fixed stamps the seeds share. They carry microseconds on purpose:
/// the wire formatting and the cursor ticks must move neither of them.
const T1: &str = "2026-03-04T05:06:07.123456Z";
const T2: &str = "2026-03-04T05:06:08.123456Z";
const T3: &str = "2026-03-04T05:06:09.654321Z";
/// The drain starts strictly before the first seed stamp.
const START: &str = "2026-01-01T00:00:00Z";

fn stamp(text: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(text)
        .unwrap()
        .with_timezone(&Utc)
}

/// Swaps the database segment of either connection-string shape the dev
/// machine writes (`Host=…;Database=…;` or `postgres://…/db`). Only the
/// database name moves — everything else, credentials included, passes
/// through unchanged. A value containing `;` would not parse as a libpq
/// string anyway, so re-joining the parts loses nothing this test needs.
fn retarget_database(connection: &str, database: &str) -> Option<String> {
    let trimmed = connection.trim();
    if let Some((scheme, rest)) = trimmed.split_once("://") {
        let (authority_and_path, query) = match rest.split_once('?') {
            Some((head, query)) => (head, Some(query)),
            None => (rest, None),
        };
        let target = match authority_and_path.split_once('/') {
            Some((authority, _old_path)) => format!("{scheme}://{authority}/{database}"),
            None => format!("{scheme}://{authority_and_path}/{database}"),
        };
        return Some(match query {
            Some(query) => format!("{target}?{query}"),
            None => target,
        });
    }
    // The key=value form. `Database` is the libpq spelling; `DB` is
    // accepted too so both forms the .NET side might write re-target.
    let mut parts = Vec::new();
    let mut found = false;
    for part in trimmed.split(';') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let (key, _value) = match part.split_once('=') {
            Some((key, value)) => (key.trim(), value.trim()),
            None => (part, ""),
        };
        if key.eq_ignore_ascii_case("database") || key.eq_ignore_ascii_case("db") {
            found = true;
            parts.push(format!("Database={database}"));
        } else {
            parts.push(part.to_string());
        }
    }
    if !found {
        parts.push(format!("Database={database}"));
    }
    Some(parts.join(";"))
}

#[test]
fn the_connection_string_re_targets_to_a_scratch_database() {
    assert_eq!(
        retarget_database(
            "Host=127.0.0.1;Port=5433;Database=wms;Username=wms;Password=wms",
            "wms_changes_scratch_1",
        )
        .as_deref(),
        Some("Host=127.0.0.1;Port=5433;Database=wms_changes_scratch_1;Username=wms;Password=wms"),
    );
    assert_eq!(
        retarget_database("postgres://wms:wms@127.0.0.1:5433/wms", "scratch").as_deref(),
        Some("postgres://wms:wms@127.0.0.1:5433/scratch"),
    );
    // A query string belongs to the re-targeted database as well.
    assert_eq!(
        retarget_database(
            "postgres://wms:wms@127.0.0.1:5433/wms?sslmode=prefer",
            "scratch"
        )
        .as_deref(),
        Some("postgres://wms:wms@127.0.0.1:5433/scratch?sslmode=prefer"),
    );
    // A key=value string without a database name gains one.
    assert_eq!(
        retarget_database("Host=127.0.0.1;Port=5433;Username=wms", "scratch").as_deref(),
        Some("Host=127.0.0.1;Port=5433;Username=wms;Database=scratch"),
    );
}

/// The seeded scratch world, with the ids the drain expectations name.
struct Seed {
    org_id: i64,
    project_code: String,
    w1: i64,
    w2: i64,
    w3: i64,
    k1: i64,
    k2: i64,
    d1: i64,
    mi: i64,
    batch: i64,
    m1: i64,
}

/// Builds a fresh scratch database for an explicitly configured test run.
/// A broken setup is a test failure, not a passing but unexecuted probe.
async fn scratch_pool(tag: &str) -> Option<(PgPool, PgPool, String)> {
    let Ok(base) = std::env::var("WMS_TEST_CONNECTION") else {
        eprintln!("WMS_TEST_CONNECTION not set - the scratch drain probes are skipped");
        return None;
    };
    assert!(!base.trim().is_empty(), "WMS_TEST_CONNECTION is empty");
    let suffix = uuid::Uuid::new_v4().simple().to_string();
    let name = format!("wms_changes_scratch_{}_{tag}", &suffix[..12]);
    let base_url = super::tests::db_tests::connection_to_url(&base);
    let admin_url = retarget_database(&base_url, "postgres").expect("invalid test database URL");
    let scratch_url = retarget_database(&base_url, &name).expect("invalid test database URL");
    let admin = crate::db::connect(&admin_url)
        .await
        .expect("cannot connect to the configured test cluster");
    crate::db::query(&format!("CREATE DATABASE {name}"))
        .execute(&admin)
        .await
        .expect("cannot create the scratch database; the test user needs CREATEDB");
    match crate::db::connect(&scratch_url).await {
        Ok(pool) => match prepare(&pool).await {
            Ok(()) => Some((admin, pool, name)),
            Err(error) => {
                pool.close().await;
                drop_scratch(&admin, &name).await;
                panic!("{error}");
            }
        },
        Err(_) => {
            drop_scratch(&admin, &name).await;
            panic!("cannot reach the fresh scratch database");
        }
    }
}

/// Writes the schema the server boots with into the fresh scratch. The
/// probe must run against the REAL shapes — a hand-built schema would
/// drift from the migrations and prove nothing.
async fn prepare(pool: &PgPool) -> Result<(), String> {
    // Relative to the crate that compiles the tests, never to the CWD the
    // test binary happens to run from.
    let migrations_dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("db")
        .join("migrations");
    let migrations = migrations::load_from_dir(&migrations_dir)
        .map_err(|error| format!("cannot load db/migrations ({error})"))?;
    migrations::apply(pool, &migrations)
        .await
        .map(|_applied| ())
        .map_err(|error| format!("cannot apply migrations to the scratch ({error})"))
}

/// Drops the scratch database. Runs on every exit path — the probes
/// unwrap their result only after this has run.
async fn drop_scratch(admin: &PgPool, name: &str) {
    if let Err(error) = crate::db::query(&format!("DROP DATABASE IF EXISTS {name} WITH (FORCE)"))
        .execute(admin)
        .await
    {
        eprintln!(
            "WARNING: the scratch database '{name}' could not be dropped ({error}); \
             drop it by hand before the next run"
        );
    }
}

/// Seeds the scratch with the fixed world. Stamps are literals in the SQL
/// so every run sees the same instants, and rows of different tables sit
/// on ONE microsecond — the page edge a wrong boundary gets wrong.
async fn seed(pool: &PgPool) -> Result<Seed, String> {
    let org_id: i64 = crate::db::query_scalar(
        "INSERT INTO org (code, name) \
         VALUES ('chgtest', 'Change Feed Scratch Org') RETURNING id",
    )
    .fetch_one(pool)
    .await
    .map_err(|error| format!("{error:?}"))?;
    let project_id: i64 = crate::db::query_scalar(
        "INSERT INTO project (org_id, code, name) \
         VALUES ($1, 'CHGT-P1', 'Change Feed Scratch Project') RETURNING id",
    )
    .bind(org_id)
    .fetch_one(pool)
    .await
    .map_err(|error| format!("{error:?}"))?;

    // Company feed (catalogue: welder 0 … task 5). W1 and K1 share T1 —
    // the tie the first page edge cuts through; W2/W3/K2 share T2, and W3
    // is soft-deleted, which the feed must still announce with deleted.
    let w1: i64 = crate::db::query_scalar(&format!(
        "INSERT INTO welder (org_id, name, created_at, updated_at) \
         VALUES ({org_id}, 'W1', TIMESTAMPTZ '{T1}', TIMESTAMPTZ '{T1}') RETURNING id"
    ))
    .fetch_one(pool)
    .await
    .map_err(|error| format!("{error:?}"))?;
    let w2: i64 = crate::db::query_scalar(&format!(
        "INSERT INTO welder (org_id, name, created_at, updated_at) \
         VALUES ({org_id}, 'W2', TIMESTAMPTZ '{T2}', TIMESTAMPTZ '{T2}') RETURNING id"
    ))
    .fetch_one(pool)
    .await
    .map_err(|error| format!("{error:?}"))?;
    let w3: i64 = crate::db::query_scalar(&format!(
        "INSERT INTO welder (org_id, name, created_at, updated_at, deleted_at) \
         VALUES ({org_id}, 'W3', TIMESTAMPTZ '{T2}', TIMESTAMPTZ '{T2}', TIMESTAMPTZ '{T2}') \
         RETURNING id"
    ))
    .fetch_one(pool)
    .await
    .map_err(|error| format!("{error:?}"))?;
    let k1: i64 = crate::db::query_scalar(&format!(
        "INSERT INTO task (org_id, title, created_at, updated_at) \
         VALUES ({org_id}, 'K1', TIMESTAMPTZ '{T1}', TIMESTAMPTZ '{T1}') RETURNING id"
    ))
    .fetch_one(pool)
    .await
    .map_err(|error| format!("{error:?}"))?;
    let k2: i64 = crate::db::query_scalar(&format!(
        "INSERT INTO task (org_id, title, created_at, updated_at) \
         VALUES ({org_id}, 'K2', TIMESTAMPTZ '{T2}', TIMESTAMPTZ '{T2}') RETURNING id"
    ))
    .fetch_one(pool)
    .await
    .map_err(|error| format!("{error:?}"))?;

    // Project feed (catalogue: drawing 0, material_item 1, qac_import_batch
    // 2, weld_map_row 3) — four entities on ONE stamp, so the drain's page
    // edges must respect the catalogue order inside a single instant.
    let d1: i64 = crate::db::query_scalar(&format!(
        "INSERT INTO drawing (project_id, number, created_at, updated_at) \
         VALUES ({project_id}, 'D-1', TIMESTAMPTZ '{T3}', TIMESTAMPTZ '{T3}') RETURNING id"
    ))
    .fetch_one(pool)
    .await
    .map_err(|error| format!("{error:?}"))?;
    let mi: i64 = crate::db::query_scalar(&format!(
        "INSERT INTO material_item (project_id, heat_no, created_at, updated_at) \
         VALUES ({project_id}, 'H-1', TIMESTAMPTZ '{T3}', TIMESTAMPTZ '{T3}') RETURNING id"
    ))
    .fetch_one(pool)
    .await
    .map_err(|error| format!("{error:?}"))?;
    let batch: i64 = crate::db::query_scalar(&format!(
        "INSERT INTO qac_import_batch \
         (project_id, dataset_kind, source_name, source_sha256, source_sheet, project_code, \
          row_count, mapping_revision, imported_at, created_at, updated_at) \
         VALUES ({project_id}, 'WeldMap', 'scratch.xlsx', '{}', 'Sheet1', 'CHGT-P1', \
                 1, 'r1', TIMESTAMPTZ '{T3}', TIMESTAMPTZ '{T3}', TIMESTAMPTZ '{T3}') \
         RETURNING id",
        "0".repeat(64)
    ))
    .fetch_one(pool)
    .await
    .map_err(|error| format!("{error:?}"))?;
    let m1: i64 = crate::db::query_scalar(&format!(
        "INSERT INTO weld_map_row (project_id, weld_map_drawing_no, joint_no, batch_id, \
         created_at, updated_at) \
         VALUES ({project_id}, 'WM-1', 'J1', {batch}, \
                 TIMESTAMPTZ '{T3}', TIMESTAMPTZ '{T3}') RETURNING id"
    ))
    .fetch_one(pool)
    .await
    .map_err(|error| format!("{error:?}"))?;

    Ok(Seed {
        org_id,
        project_code: "CHGT-P1".into(),
        w1,
        w2,
        w3,
        k1,
        k2,
        d1,
        mi,
        batch,
        m1,
    })
}

fn grant_map(code: &str, keys: &[&str]) -> PermissionMap {
    PermissionMap(BTreeMap::from([(
        code.to_string(),
        keys.iter().map(|key| (*key).to_string()).collect(),
    )]))
}

/// Drains one feed at one row per page and returns the (entity, id,
/// deleted) sequence. A drain that does not end inside the guard is a
/// failure, not a hang.
async fn drain(
    mut run: impl AsyncFnMut(Option<&str>) -> Result<ChangesResultWire, String>,
) -> Result<Vec<(String, i64, bool)>, String> {
    let mut cursor: Option<String> = None;
    let mut seen = Vec::new();
    for _ in 0..25 {
        let result = run(cursor.as_deref()).await?;
        for entry in &result.changes {
            seen.push((entry.entity.clone(), entry.id, entry.deleted));
        }
        cursor = result.next_cursor;
        if !result.has_more {
            return Ok(seen);
        }
    }
    Err("the drain did not end within the page guard".into())
}

/// The heart of the probe: welder and task share T1 and T2, the page
/// width is 1, so every boundary shape gets exercised at a cut edge:
/// same-table strict (W1 must not come back), earlier-table strict
/// (nothing may re-appear), later-table inclusive (K1 must not be lost).
async fn run_company_probe(pool: &PgPool) -> Result<(), String> {
    let seed = seed(pool).await?;
    let user = CurrentUser {
        id: 0,
        org_id: seed.org_id,
        username: "drain".into(),
        display_name: "Drain".into(),
        // The company feed carries no permission gate; the role is shape.
        role: "Admin".into(),
        project_codes: vec![],
    };
    let since = stamp(START);
    let mut first_page = true;
    let seen = drain(async |cursor| {
        let result = global_read(pool, since, cursor, Some(1), &user)
            .await
            .map_err(|error| format!("{error:?}"))?;
        if first_page {
            first_page = false;
            // Page one's boundary is the row it sent, exactly: (T1,
            // welder, w1). Nothing about it may be rounded.
            let parsed = ChangeCursor::parse(result.next_cursor.as_deref().unwrap_or(""))
                .ok_or("page one's cursor does not decode")?;
            if parsed.stamp != stamp(T1) || parsed.table_order != 0 || parsed.id != seed.w1 {
                return Err(format!(
                    "page one's boundary is {parsed:?}, expected (T1, welder, {})",
                    seed.w1
                ));
            }
        }
        Ok(result)
    })
    .await?;
    let expected = vec![
        ("welder".to_string(), seed.w1, false),
        ("task".to_string(), seed.k1, false),
        ("welder".to_string(), seed.w2, false),
        ("welder".to_string(), seed.w3, true),
        ("task".to_string(), seed.k2, false),
    ];
    if seen != expected {
        return Err(format!(
            "the company drain visited {seen:?}, expected {expected:?}"
        ));
    }
    // The stamp travels the wire in the .NET shape: six fractional digits,
    // exactly the microseconds PostgreSQL stores — the seventh digit a
    // .NET DateTime could carry never appears for a database row.
    let page_one = global_read(pool, since, None, Some(1), &user)
        .await
        .map_err(|error| format!("{error:?}"))?;
    let stamp_on_wire = page_one.changes[0]
        .updated_at
        .as_str()
        .ok_or("updatedAt is text")?;
    if stamp_on_wire != T1 {
        return Err(format!("the wire stamp is {stamp_on_wire}, expected {T1}"));
    }
    Ok(())
}

/// The project drain: catalogue order inside one stamp (drawing 0,
/// material_item 1, qac_import_batch 2, weld_map_row 3) and the
/// permission fence — an entity without its view key is skipped, never
/// refused, and the surviving entities still arrive in catalogue order.
async fn run_project_probe(pool: &PgPool) -> Result<(), String> {
    let seed = seed(pool).await?;
    let member = CurrentUser {
        id: 0,
        org_id: seed.org_id,
        username: "member".into(),
        display_name: "Member".into(),
        role: "Operator".into(),
        project_codes: vec![seed.project_code.clone()],
    };
    let since = stamp(START);
    let code = seed.project_code.as_str();

    let all_views = grant_map(
        code,
        &[
            permissions::DRAWING_VIEW,
            permissions::MATERIAL_VIEW,
            permissions::WELDMAP_VIEW,
            permissions::PRODUCTION_VIEW,
            permissions::QUALITY_VIEW,
        ],
    );
    let seen = drain(async |cursor| {
        project_read(pool, code, since, cursor, Some(1), &member, &all_views)
            .await
            .map_err(|error| format!("{error:?}"))
    })
    .await?;
    // The weld-map seed also projects its canonical joint and the seven
    // numeric requirements (migration 0039). Those rows are stamped by the
    // trigger's transaction clock, so they arrive after the four seeded
    // entities — in catalogue order (joint 16, joint_ndt_requirement 18).
    let project_id: i64 = crate::db::query_scalar("SELECT id FROM project WHERE code = $1")
        .bind(code)
        .fetch_one(pool)
        .await
        .map_err(|error| format!("{error:?}"))?;
    let joint_id: i64 = crate::db::query_scalar(
        "SELECT id FROM joint WHERE project_id = $1
           AND weld_map_drawing_no = 'WM-1' AND joint_no = 'J1'",
    )
    .bind(project_id)
    .fetch_one(pool)
    .await
    .map_err(|error| format!("{error:?}"))?;
    let requirement_ids: Vec<i64> = crate::db::query(
        "SELECT id FROM joint_ndt_requirement
         WHERE project_id = $1 AND joint_id = $2 ORDER BY id",
    )
    .bind(project_id)
    .bind(joint_id)
    .fetch_all(pool)
    .await
    .map_err(|error| format!("{error:?}"))?
    .iter()
    .map(|row| row.get("id"))
    .collect();
    let mut expected = vec![
        ("drawing".to_string(), seed.d1, false),
        ("material_item".to_string(), seed.mi, false),
        ("qac_import_batch".to_string(), seed.batch, false),
        ("weld_map_row".to_string(), seed.m1, false),
        ("joint".to_string(), joint_id, false),
    ];
    expected.extend(
        requirement_ids
            .into_iter()
            .map(|id| ("joint_ndt_requirement".to_string(), id, false)),
    );
    if seen != expected {
        return Err(format!(
            "the full-permission drain visited {seen:?}, expected {expected:?}"
        ));
    }

    // A member with only weldmap.view: drawing and material_item are
    // skipped — the fence is per entity, and refusing the whole request
    // would make the feed useless to the people it is most useful for.
    let weldmap_only = grant_map(code, &[permissions::WELDMAP_VIEW]);
    let seen = drain(async |cursor| {
        project_read(pool, code, since, cursor, Some(1), &member, &weldmap_only)
            .await
            .map_err(|error| format!("{error:?}"))
    })
    .await?;
    let expected = vec![
        ("qac_import_batch".to_string(), seed.batch, false),
        ("weld_map_row".to_string(), seed.m1, false),
    ];
    if seen != expected {
        return Err(format!(
            "the weldmap-only drain visited {seen:?}, expected {expected:?}"
        ));
    }
    Ok(())
}

#[tokio::test]
async fn the_company_drain_visits_every_row_exactly_once() {
    let Some((admin, pool, name)) = scratch_pool("company").await else {
        return;
    };
    let result = run_company_probe(&pool).await;
    drop(pool);
    drop_scratch(&admin, &name).await;
    result.expect("the company drain probe");
}

#[tokio::test]
async fn the_project_drain_respects_the_permission_fence() {
    let Some((admin, pool, name)) = scratch_pool("project").await else {
        return;
    };
    let result = run_project_probe(&pool).await;
    drop(pool);
    drop_scratch(&admin, &name).await;
    result.expect("the project drain probe");
}

async fn verify_data_control_changes(pool: &PgPool) -> Result<(), String> {
    use wms_contract::data_control::DataControlPatch;
    let seed = seed(pool).await?;
    let code = seed.project_code.as_str();
    let user_id: i64 = crate::db::query_scalar(
        "INSERT INTO app_user(org_id, username, display_name, role, password_hash)
         VALUES ($1, 'change-editor', 'Editor', 'Admin', 'fixture') RETURNING id",
    )
    .bind(seed.org_id)
    .fetch_one(pool)
    .await
    .map_err(|e| format!("{e:?}"))?;
    let user = CurrentUser {
        id: user_id,
        org_id: seed.org_id,
        username: "change-editor".into(),
        display_name: "Editor".into(),
        role: "Admin".into(),
        project_codes: vec![code.into()],
    };
    let map = PermissionMap::default();
    let project = crate::materials::find_project_by_code(pool, code, seed.org_id)
        .await
        .map_err(|e| format!("{e:?}"))?;
    let since = stamp(START);
    let old = project_read(pool, code, since, None, None, &user, &map)
        .await
        .map_err(|e| format!("{e:?}"))?;
    let patch = |version, field: &str, value: Option<&str>| DataControlPatch {
        report_versions: Default::default(),
        drawing_no: "wm-1".into(),
        joint_no: "j1".into(),
        version,
        values: BTreeMap::from([(field.into(), value.map(str::to_owned))]),
    };
    let edited = crate::data_control::update_batch(
        pool,
        &project,
        &user,
        &map,
        &[
            patch(1, "location", Some("Zone B")),
            patch(2, "summaryReportNo", Some("SR-9")),
        ],
    )
    .await
    .map_err(|e| format!("edit: {e:?}"))?;
    if edited.len() != 2
        || edited[1].values.get("summaryReportNo").map(String::as_str) != Some("SR-9")
    {
        return Err(
            "accepting alternative letter case did not preserve the canonical report link".into(),
        );
    }
    let changes = project_read(
        pool,
        code,
        since,
        old.next_cursor.as_deref(),
        None,
        &user,
        &map,
    )
    .await
    .map_err(|e| format!("{e:?}"))?;
    if !changes
        .changes
        .iter()
        .any(|c| c.entity == "weld_map_row" && c.id == seed.m1)
    {
        return Err("the remote client missed the edited weld-map row".into());
    }
    let report = changes
        .changes
        .iter()
        .find(|c| c.entity == "report_document")
        .ok_or("the client missed the new report")?;
    let ids: Vec<String> = crate::db::query_scalar(
        "SELECT operation_id FROM audit_log WHERE project_id = $1 AND entity = 'data_control' ORDER BY id",
    ).bind(project.id).fetch_all(pool).await.map_err(|e| format!("{e:?}"))?;
    if ids.len() != 2 || ids[0] != ids[1] {
        return Err(format!("one paste should be one audit operation: {ids:?}"));
    }
    crate::data_control::update(
        pool,
        &project,
        &user,
        &map,
        &patch(2, "summaryReportNo", None),
    )
    .await
    .map_err(|e| format!("unlink: {e:?}"))?;
    let after = project_read(
        pool,
        code,
        since,
        changes.next_cursor.as_deref(),
        None,
        &user,
        &map,
    )
    .await
    .map_err(|e| format!("{e:?}"))?;
    if !after
        .changes
        .iter()
        .any(|c| c.entity == "report_document" && c.id == report.id)
    {
        return Err("unlink did not wake remote QC caches".into());
    }
    let report_diff: serde_json::Value = crate::db::query_scalar(
        "SELECT diff_json FROM audit_log WHERE project_id = $1 AND entity = 'data_control'
         ORDER BY id DESC LIMIT 1",
    )
    .bind(project.id)
    .fetch_one(pool)
    .await
    .map_err(|e| format!("{e:?}"))?;
    let report_field = &report_diff["fields"]["summaryReportNo"];
    if report_field["before"] != "SR-9" || !report_field["after"].is_null() {
        return Err(format!(
            "unlink audit does not contain the true edit: {report_diff}"
        ));
    }
    if crate::data_control::update(
        pool,
        &project,
        &user,
        &map,
        &patch(2, "summaryReportDate", Some("12/12/2026")),
    )
    .await
    .is_ok()
    {
        return Err("a date without a linked report was silently discarded".into());
    }
    let links: i64 =
        crate::db::query_scalar("SELECT count(*) FROM report_document_joint WHERE report_id = $1")
            .bind(report.id)
            .fetch_one(pool)
            .await
            .map_err(|e| format!("{e:?}"))?;
    if links != 0 {
        return Err("unlink did not remove the joint link".into());
    }
    crate::data_control::update_batch(
        pool,
        &project,
        &user,
        &map,
        &[
            patch(2, "summaryReportNo", None),
            patch(2, "location", Some("Zone B")),
        ],
    )
    .await
    .map_err(|e| format!("no-op: {e:?}"))?;
    let count: i64 = crate::db::query_scalar(
        "SELECT count(*) FROM audit_log WHERE project_id = $1 AND entity = 'data_control'",
    )
    .bind(project.id)
    .fetch_one(pool)
    .await
    .map_err(|e| format!("{e:?}"))?;
    let version: i32 = crate::db::query_scalar("SELECT version FROM weld_map_row WHERE id = $1")
        .bind(seed.m1)
        .fetch_one(pool)
        .await
        .map_err(|e| format!("{e:?}"))?;
    if count != 3 || version != 2 {
        return Err(format!(
            "no-op changed audit or row version: audit={count}, version={version}"
        ));
    }
    Ok(())
}

#[tokio::test]
async fn data_control_edits_and_unlinks_reach_the_feed() {
    let Some((admin, pool, name)) = scratch_pool("data_control").await else {
        return;
    };
    let result = verify_data_control_changes(&pool).await;
    drop(pool);
    drop_scratch(&admin, &name).await;
    result.expect("Data Control sync and audit regression");
}
