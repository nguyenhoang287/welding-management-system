use super::super::{
    AdminDb, AdminUser, BackupRecord, Error, ManagerConfig, Session, SignInRequest, access,
    checksum_hex,
};
use super::helpers::{unwrap_json_detail, weakening_allowed};
use super::migrations::{
    MIGRATION_0001_ADMIN_SQL, MIGRATION_0002_MANAGER_BACKUP_HISTORY_SQL, PG_MIGRATION_FILES,
};
use super::{
    DotNetConnectionString, PgAdminStore, parse_dotnet_connection_string, postgres_options,
};
use crate::platform::ProcessState;
use chrono::Utc;
use sqlx_core::row::Row;

#[test]
fn dotnet_connection_strings_parse_like_the_rest_of_this_repository() {
    let parsed = parse_dotnet_connection_string(
        "Host=127.0.0.1;Port=5433;Database=wms;Username=wms;Password=wms",
    )
    .unwrap();
    assert_eq!(parsed.host, "127.0.0.1");
    assert_eq!(parsed.port, 5433);
    assert_eq!(parsed.database, "wms");
    assert_eq!(parsed.username, "wms");
    assert_eq!(parsed.password.as_deref(), Some("wms"));

    // Alternate .NET key names and unknown keys must survive.
    let parsed = parse_dotnet_connection_string(
        "Server=db;Database=wms;User Id=wms;Pwd=secret;Pooling=true;Timeout=15",
    )
    .unwrap();
    assert_eq!(parsed.host, "db");
    assert_eq!(parsed.database, "wms");
    assert_eq!(parsed.username, "wms");
    assert_eq!(parsed.password.as_deref(), Some("secret"));
    assert_eq!(parsed.port, 5432, "the Npgsql default port applies");

    assert!(parse_dotnet_connection_string("Database=wms").is_err());
    assert!(parse_dotnet_connection_string("Host=h;Database=wms").is_err());
    assert!(parse_dotnet_connection_string("Host=h;Port=abc;Database=wms;Username=u").is_err());
    assert!(parse_dotnet_connection_string("nonsense").is_err());
}

#[test]
fn both_url_forms_are_accepted_and_blank_is_refused() {
    assert!(postgres_options("postgres://wms:wms@127.0.0.1:5433/wms").is_ok());
    assert!(postgres_options("postgresql://wms:wms@127.0.0.1:5433/wms").is_ok());
    assert!(
        postgres_options("Host=127.0.0.1;Port=5433;Database=wms;Username=wms;Password=wms").is_ok()
    );
    assert!(postgres_options("").is_err());
    assert!(postgres_options("   ").is_err());
    assert!(postgres_options("not-a-url-or-connection-string").is_err());
    // sqlx parses URL forms even with an empty host (its own default applies).
    assert!(postgres_options("postgres:///wms").is_ok());
}

#[test]
fn json_detail_round_trips_between_the_two_processes() {
    // Manager writes a plain sentence -> panel reads `detail::text` ->
    // manager reads it back: the JSON string quoting disappears again.
    assert_eq!(
        unwrap_json_detail(Some("\"active=true,superadmin=false\"".to_string())),
        Some("active=true,superadmin=false".to_string())
    );
    // A JSON object written by the panel stays verbatim.
    assert_eq!(
        unwrap_json_detail(Some("{\"key\":\"value\"}".to_string())),
        Some("{\"key\":\"value\"}".to_string())
    );
    assert_eq!(unwrap_json_detail(None), None);
    // Non-JSON text (not producible by ::text, but defensive) passes through.
    assert_eq!(
        unwrap_json_detail(Some("plain".to_string())),
        Some("plain".to_string())
    );
}

#[test]
fn embedded_admin_migrations_match_what_the_dotnet_panel_records() {
    // The checksums below are the SHA-256 of the exact files in
    // db/migrations-admin as the .NET AdminMigrationRunner records them.
    // Any edit to those files, or a changed include_str! path, breaks this
    // test BEFORE a real panel database rejects the manager's checksum.
    assert_eq!(
        checksum_hex(MIGRATION_0001_ADMIN_SQL),
        "07452C24C74BF75F3764A76998E8534F1777AB49C5B65AB7165104093DA6A227"
    );
    assert_eq!(
        checksum_hex(MIGRATION_0002_MANAGER_BACKUP_HISTORY_SQL),
        "84CDCA7A867CABA02E4D92F3B82DED4EC4DD62251BF44E8DD7BD787B41F5E26A"
    );
}

#[test]
fn embedded_admin_migrations_follow_the_runner_file_rules() {
    for migration in PG_MIGRATION_FILES {
        let digits = migration.id.split('_').next().unwrap_or_default();
        assert!(
            !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()),
            "migration id '{}' must start with a number",
            migration.id
        );
        for line in migration.sql.lines() {
            let trimmed = line.trim();
            assert!(
                !matches!(
                    trimmed.to_ascii_uppercase().as_str(),
                    "BEGIN;" | "COMMIT;" | "ROLLBACK;"
                ),
                "migration '{}' contains its own transaction control: {trimmed}",
                migration.id
            );
        }
    }
    let ids: Vec<&str> = PG_MIGRATION_FILES.iter().map(|m| m.id).collect();
    let mut sorted = ids.clone();
    sorted.sort_unstable();
    assert_eq!(ids, sorted, "migration ids must be listed in sort order");
}

#[test]
fn shared_admin_migrations_folder_is_fully_embedded() {
    // The manager must apply EVERY file of db/migrations-admin, not only
    // the SQLite DDL. When the .NET side adds a migration there, this test
    // fails until the manager's list gains the same file.
    let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../db/migrations-admin");
    let Ok(entries) = std::fs::read_dir(&folder) else {
        eprintln!("skip: db/migrations-admin not found next to the crate (packaged build)");
        return;
    };
    let mut files: Vec<String> = entries
        .filter_map(|entry| entry.ok())
        .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "sql"))
        .filter_map(|entry| {
            entry
                .path()
                .file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
        })
        .collect();
    files.sort();
    let mut embedded: Vec<&str> = PG_MIGRATION_FILES.iter().map(|m| m.id).collect();
    embedded.sort_unstable();
    assert_eq!(
        files, embedded,
        "db/migrations-admin and PG_MIGRATION_FILES disagree"
    );
}

#[test]
fn weakening_guard_matches_the_sqlite_backend_expression() {
    let target = AdminUser {
        id: 7,
        username: "target".into(),
        display_name: String::new(),
        password_hash: String::new(),
        is_active: true,
        is_superadmin: true,
        failed_attempts: 0,
        locked_until: None,
        last_login_at: None,
        created_at: Utc::now(),
    };
    let actor = Session {
        id: 0,
        user_id: 9,
        username: "actor".into(),
        is_superadmin: true,
        expires_at: Utc::now() + chrono::Duration::hours(1),
    };
    // The last active SuperAdmin cannot be weakened by someone else...
    assert!(!weakening_allowed(&target, &actor, true, 1));
    assert!(weakening_allowed(&target, &actor, true, 2));
    // ...and nobody weakens their own account.
    let mut self_actor = actor.clone();
    self_actor.user_id = 7;
    assert!(!weakening_allowed(&target, &self_actor, true, 2));
}

// ------------------------------------------------------- integration ---
// Gated by WMS_TEST_CONNECTION (.NET connection-string form), the same
// variable WMS.Server.Tests uses. The test creates a scratch database
// (the `wms` role has CREATEDB), runs the whole backend against it and
// drops the database afterwards — real data is never touched.

/// Scratch database guard owned by tests outside this module (`main.rs`).
pub(crate) struct OwnedScratchDb {
    server: PgAdminStore,
    name: String,
    pub(crate) url: String,
    pub(crate) db: AdminDb,
}

impl Drop for OwnedScratchDb {
    fn drop(&mut self) {
        let mut connection = self.server.lock();
        let _ = self.server.ensure_connected(&mut connection);
        let _ = self.server.block_on(async {
            sqlx_core::raw_sql::raw_sql(&format!(
                "DROP DATABASE IF EXISTS {} WITH (FORCE)",
                self.name
            ))
            .execute(&mut *connection)
            .await?;
            Ok::<_, Error>(())
        });
    }
}

pub(crate) fn open_scratch_db(prefix: &str) -> Option<OwnedScratchDb> {
    let Ok(base_url) = std::env::var("WMS_TEST_CONNECTION") else {
        eprintln!("skip: WMS_TEST_CONNECTION is not set");
        return None;
    };
    let base_url = base_url.trim().to_string();
    if base_url.is_empty() {
        eprintln!("skip: WMS_TEST_CONNECTION is empty");
        return None;
    }
    let base = parse_dotnet_connection_string(&base_url)
        .expect("WMS_TEST_CONNECTION must be a connection string");
    let server = PgAdminStore::connect(&base_url).expect("connect to PostgreSQL");
    let scratch = format!(
        "{prefix}_{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    run_raw(&server, &format!("CREATE DATABASE {scratch}"));
    let url = dotnet_string_with_database(&base, &scratch);
    let db = AdminDb::connect_postgres(&url).expect("connect to scratch database");
    Some(OwnedScratchDb {
        server,
        name: scratch,
        url,
        db,
    })
}

#[test]
fn postgres_matches_the_shared_admin_conformance_suite() {
    let Ok(base_url) = std::env::var("WMS_TEST_CONNECTION") else {
        eprintln!("skip: WMS_TEST_CONNECTION is not set");
        return;
    };
    let base_url = base_url.trim().to_string();
    if base_url.is_empty() {
        eprintln!("skip: WMS_TEST_CONNECTION is empty");
        return;
    }
    let base = parse_dotnet_connection_string(&base_url)
        .expect("WMS_TEST_CONNECTION must be a .NET connection string");
    let server = PgAdminStore::connect(&base_url).expect("connect to PostgreSQL");
    let scratch = format!(
        "wms_manager_conf_{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis()
    );
    run_raw(&server, &format!("CREATE DATABASE {scratch}"));
    let _guard = ScratchDatabase {
        server: &server,
        name: scratch.clone(),
    };
    let scratch_url = dotnet_string_with_database(&base, &scratch);
    let mut db = AdminDb::connect_postgres(&scratch_url).expect("connect to the scratch database");
    crate::core::conformance::admin_suite(&mut db);
}

#[test]
fn postgres_backend_round_trip() {
    let Ok(base_url) = std::env::var("WMS_TEST_CONNECTION") else {
        eprintln!("skip: WMS_TEST_CONNECTION is not set");
        return;
    };
    let base_url = base_url.trim().to_string();
    if base_url.is_empty() {
        eprintln!("skip: WMS_TEST_CONNECTION is empty");
        return;
    }
    let base = parse_dotnet_connection_string(&base_url)
        .expect("WMS_TEST_CONNECTION must be a .NET connection string");
    let server = PgAdminStore::connect(&base_url).expect("connect to PostgreSQL");
    let scratch = format!(
        "wms_manager_test_{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis()
    );
    run_raw(&server, &format!("CREATE DATABASE {scratch}"));
    let guard = ScratchDatabase {
        server: &server,
        name: scratch.clone(),
    };
    let scratch_url = dotnet_string_with_database(&base, &scratch);
    let mut db = AdminDb::connect_postgres(&scratch_url).expect("connect to scratch database");
    let reader = PgAdminStore::connect(&scratch_url).expect("connect for raw reads");

    // -- migrations ------------------------------------------------------
    let applied = db.migrate().unwrap();
    assert_eq!(
        applied,
        vec!["0001_admin", "0002_manager_backup_history"],
        "a fresh database receives the whole shared folder"
    );
    assert!(db.migrate().unwrap().is_empty(), "migrate is idempotent");
    assert_eq!(db.admin_count().unwrap(), 0);

    // -- setup lock ------------------------------------------------------
    let id = db
        .create_first_superadmin("WmsMgrTestAdmin", "Matkhau1@", "Test Administrator")
        .unwrap();
    assert!(
        db.create_first_superadmin("WmsMgrTestOther", "Matkhau1@", "Other")
            .is_err()
    );
    assert_eq!(
        scratch_scalar(&reader, "SELECT count(*) FROM admin_role"),
        1,
        "the SuperAdmin role is seeded with the code catalogue"
    );
    assert_eq!(
        scratch_scalar(&reader, "SELECT count(*) FROM admin_role_permission"),
        access::ALL_PERMISSIONS.len() as i64
    );

    // -- sessions --------------------------------------------------------
    assert!(
        db.authenticate(&SignInRequest {
            username: "WmsMgrTestAdmin".into(),
            password: "wrong-password".into(),
            remember: false,
        })
        .is_err()
    );
    assert_eq!(
        scratch_scalar(
            &reader,
            &format!("SELECT failed_attempts::bigint FROM admin_user WHERE id = {id}")
        ),
        1,
        "a failed sign-in counts the attempt"
    );
    assert_eq!(
        scratch_text(
            &reader,
            "SELECT action FROM admin_audit_log ORDER BY id DESC LIMIT 1"
        ),
        "sign-in-failed:wrong_password",
        "the dashboard's RecentFailedSignIns filters on this prefix"
    );
    assert!(
        db.authenticate(&SignInRequest {
            username: "no-such-admin".into(),
            password: "irrelevant".into(),
            remember: false,
        })
        .is_err()
    );
    assert_eq!(
        scratch_text(
            &reader,
            "SELECT action FROM admin_audit_log ORDER BY id DESC LIMIT 1"
        ),
        "sign-in-failed:unknown_user"
    );
    let authenticated = db
        .authenticate(&SignInRequest {
            username: "wmsmgrtestadmin".into(), // citext: any casing signs in
            password: "Matkhau1@".into(),
            remember: false,
        })
        .expect("correct password signs in");
    assert_eq!(authenticated.session.user_id, id);
    assert_eq!(
        scratch_scalar(
            &reader,
            &format!("SELECT failed_attempts::bigint FROM admin_user WHERE id = {id}")
        ),
        0,
        "a successful sign-in resets the counter"
    );
    let session = authenticated.session.clone();
    assert_eq!(
        db.resume_session(session.id, &authenticated.token)
            .unwrap()
            .id,
        session.id
    );
    assert!(db.resume_session(session.id, "wrong-token").is_err());
    assert_eq!(
        db.permissions(&session).unwrap(),
        access::ALL_PERMISSIONS
            .iter()
            .map(|key| (*key).to_string())
            .collect()
    );

    // -- admin management ------------------------------------------------
    let helper = db
        .create_admin(&session, "WmsMgrTestHelper", "Matkhau1@", "Helper", false)
        .unwrap();
    let admins = db.list_admins(&session).unwrap();
    assert_eq!(admins.len(), 2);
    assert!(admins.iter().all(|user| user.password_hash.is_empty()));
    assert!(
        db.update_admin(&session, session.user_id, "B", false, false)
            .is_err()
    );
    db.update_admin(&session, helper, "B", false, false)
        .unwrap();
    let helper_row = db.find_user(helper).unwrap().unwrap();
    assert!(!helper_row.is_active);
    assert!(
        db.authenticate(&SignInRequest {
            username: "WmsMgrTestHelper".into(),
            password: "Matkhau1@".into(),
            remember: false,
        })
        .is_err(),
        "a disabled account refuses to sign in"
    );

    // -- process state, config, backups ----------------------------------
    let state = ProcessState {
        pid: 4242,
        executable: std::path::PathBuf::from(r"D:\deploy\WMS.Server.exe"),
        started_at_unix: 1_700_000_000,
        started_at: None,
    };
    db.record_process(&state).unwrap();
    assert_eq!(db.process_state().unwrap(), Some(state.clone()));
    db.clear_process_state().unwrap();
    assert_eq!(db.process_state().unwrap(), None);

    let mut config = ManagerConfig::default();
    config.server.executable = std::path::PathBuf::from(r"D:\deploy\WMS.Server.exe");
    config.server.log_path = std::path::PathBuf::from(r"D:\deploy\logs\server.log");
    config.backup.directory = std::path::PathBuf::from(r"D:\deploy\backups");
    config.server.health_timeout_ms = 3_000;
    db.save_config(&session, &config).unwrap();
    assert_eq!(db.load_config().unwrap().server.health_timeout_ms, 3_000);

    let record = BackupRecord {
        id: 0,
        file_path: r"D:\backups\wms_test.dump".into(),
        sha256: "abc123".into(),
        size_bytes: 1024,
        database_name: "wms_test".into(),
        created_at: Utc::now(),
        actor_id: Some(session.user_id),
    };
    db.record_backup(&session, &record).unwrap();
    let backups = db.backups(&session).unwrap();
    assert_eq!(backups.len(), 1);
    assert_eq!(backups[0].sha256, "abc123");
    assert_eq!(backups[0].database_name, "wms_test");
    assert_eq!(backups[0].actor_id, Some(session.user_id));

    // -- audit -----------------------------------------------------------
    db.write_audit(&session, "server.start", Some("WMS.Server.exe"), None)
        .unwrap();
    let entries = db.audit(&session, 100).unwrap();
    let actions: Vec<&str> = entries.iter().map(|entry| entry.action.as_str()).collect();
    assert!(actions.contains(&"admin.create"));
    assert!(actions.contains(&"sign-in"));
    assert!(actions.contains(&"server.start"));
    assert!(
        actions.first() == Some(&"server.start"),
        "audit reads newest first"
    );
    let detail = entries
        .iter()
        .find(|entry| entry.action == "admin.update")
        .map(|entry| entry.detail.clone().unwrap_or_default())
        .unwrap_or_default();
    assert!(
        detail.contains("active=false"),
        "the manager's plain-sentence detail survives JSONB: {detail:?}"
    );

    // -- session verification --------------------------------------------
    // A struct whose session the database has revoked (account_changed
    // when the account is deactivated) must be refused everywhere a
    // Session is trusted — not just on resume. The admin session in
    // `session` stays live through this block; the logout test happens
    // at the very end of this test.
    let revoked_id = db
        .create_admin(&session, "WmsMgrTestRevoked", "Matkhau1@", "Revoked", false)
        .unwrap();
    let session_revoked = db
        .authenticate(&SignInRequest {
            username: "WmsMgrTestRevoked".into(),
            password: "Matkhau1@".into(),
            remember: false,
        })
        .unwrap()
        .session;
    assert!(
        db.permissions(&session_revoked).is_ok(),
        "the fresh helper session verifies live (its catalogue set is empty - non-superadmin)"
    );
    db.update_admin(&session, revoked_id, "B", false, false)
        .unwrap();
    assert!(
        db.permissions(&session_revoked).is_err(),
        "revoked session loses permissions"
    );
    assert!(db.list_admins(&session_revoked).is_err());
    assert!(db.audit(&session_revoked, 10).is_err());
    assert!(
        db.write_audit(&session_revoked, "smuggled", None, None)
            .is_err()
    );
    assert!(db.save_config(&session_revoked, &config).is_err());
    assert!(db.backups(&session_revoked).is_err());
    // logout stays permissive on the revoked struct (cleanup path).
    assert!(db.logout(&session_revoked).is_ok());

    // A struct that never existed in the database is refused too.
    let forged = Session {
        id: 987_654,
        user_id: id,
        username: "WmsMgrTestAdmin".into(),
        is_superadmin: true,
        expires_at: Utc::now() + chrono::Duration::hours(1),
    };
    assert!(db.permissions(&forged).is_err());
    assert!(
        db.create_admin(&forged, "WmsMgrGhost", "Matkhau1@", "Ghost", false)
            .is_err()
    );
    assert!(db.record_backup(&forged, &record).is_err());

    // A demoted SuperAdmin's stale struct must NOT keep the catalogue:
    // the helper account is recreated as SuperAdmin, demoted in the
    // database, and its old struct (still claiming the flag) rejected.
    let demoted_id = db
        .create_admin(&session, "WmsMgrTestDemoted", "Matkhau1@", "Demoted", true)
        .unwrap();
    let demoted = db
        .authenticate(&SignInRequest {
            username: "WmsMgrTestDemoted".into(),
            password: "Matkhau1@".into(),
            remember: false,
        })
        .unwrap();
    assert!(
        db.permissions(&demoted.session)
            .unwrap()
            .contains(access::ADMINS_MANAGE)
    );
    db.update_admin(&session, demoted_id, "B", true, false)
        .unwrap();
    let error = db
        .permissions(&demoted.session)
        .expect_err("a demoted admin's stale struct must lose the catalogue");
    assert!(
        error.to_string().contains("expired or was revoked"),
        "the flag mismatch reads as a session error: {error}"
    );

    // A duplicate username (citext, case-insensitive) is a clear message,
    // never a bare 23505.
    let duplicate = db
        .create_admin(&session, "wmsmgrtestADMIN", "Matkhau1@", "Dup", false)
        .expect_err("case-insensitive duplicate must be refused");
    assert!(
        duplicate.to_string().contains("already exists"),
        "duplicate username maps to a clear message: {duplicate}"
    );

    // -- logout (last: it ends the session the steps above rely on) ------
    db.logout(&session).unwrap();
    assert!(db.resume_session(session.id, &authenticated.token).is_err());
    // A session the database has already revoked must still be able to
    // log itself out — the revoke UPDATE simply matches nothing.
    db.logout(&session).unwrap();

    drop(db);
    drop(reader);
    drop(guard); // drops the scratch database
}

/// Two manager processes against ONE scratch database: concurrent
/// migrations, a concurrent first-setup race, and a concurrent weakening
/// of the last two SuperAdmins. Each thread drives its own connection —
/// clones of one AdminDb share a single connection and would prove
/// nothing about advisory or row locks.
#[test]
fn postgres_backend_concurrency() {
    let Ok(base_url) = std::env::var("WMS_TEST_CONNECTION") else {
        eprintln!("skip: WMS_TEST_CONNECTION is not set");
        return;
    };
    let base_url = base_url.trim().to_string();
    if base_url.is_empty() {
        eprintln!("skip: WMS_TEST_CONNECTION is empty");
        return;
    }
    let base = parse_dotnet_connection_string(&base_url)
        .expect("WMS_TEST_CONNECTION must be a .NET connection string");
    let server = PgAdminStore::connect(&base_url).expect("connect to PostgreSQL");
    let scratch = format!(
        "wms_manager_test_c{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis()
    );
    run_raw(&server, &format!("CREATE DATABASE {scratch}"));
    let guard = ScratchDatabase {
        server: &server,
        name: scratch.clone(),
    };
    let scratch_url = dotnet_string_with_database(&base, &scratch);
    let mut db_a = AdminDb::connect_postgres(&scratch_url).expect("connect A");
    let db_b = AdminDb::connect_postgres(&scratch_url).expect("connect B");
    let reader = PgAdminStore::connect(&scratch_url).expect("connect for raw reads");

    // -- concurrent migrations -------------------------------------------
    let mut a = db_a.clone();
    let mut b = db_b.clone();
    let (m1, m2) = std::thread::scope(|scope| {
        let first = scope.spawn(move || a.migrate());
        let second = scope.spawn(move || b.migrate());
        (first.join().unwrap(), second.join().unwrap())
    });
    for result in [&m1, &m2] {
        assert!(result.is_ok(), "concurrent migrate failed: {result:?}");
    }
    assert_eq!(
        m1.unwrap().len() + m2.unwrap().len(),
        2,
        "each migration file is applied exactly once across the race"
    );

    // -- concurrent first-setup race --------------------------------------
    let mut a = db_a.clone();
    let mut b = db_b.clone();
    let (s1, s2) = std::thread::scope(|scope| {
        let first = scope.spawn(move || a.create_first_superadmin("WmsMgrRaceA", "Matkhau1@", "A"));
        let second =
            scope.spawn(move || b.create_first_superadmin("WmsMgrRaceB", "Matkhau1@", "B"));
        (first.join().unwrap(), second.join().unwrap())
    });
    let outcomes = [s1.as_ref().ok(), s2.as_ref().ok()];
    assert_eq!(
        outcomes.iter().filter(|ok| ok.is_some()).count(),
        1,
        "exactly one first-setup wins: {s1:?} vs {s2:?}"
    );
    let loser = if let Err(error) = &s1 {
        error.to_string()
    } else {
        s2.as_ref().unwrap_err().to_string()
    };
    assert!(
        loser.contains("concurrently")
            || loser.contains("locked")
            || loser.contains("already exists"),
        "the losing setup fails with an actionable message: {loser}"
    );
    assert_eq!(
        scratch_scalar(&reader, "SELECT count(*) FROM admin_user"),
        1
    );
    let winner_name = if s1.is_ok() {
        "WmsMgrRaceA"
    } else {
        "WmsMgrRaceB"
    };

    // -- concurrent weakening of the last two SuperAdmins -----------------
    let authenticated = db_a
        .authenticate(&SignInRequest {
            username: winner_name.into(),
            password: "Matkhau1@".into(),
            remember: false,
        })
        .expect("the setup winner signs in");
    let session_w = authenticated.session.clone();
    // Exactly TWO active SuperAdmins: the race must not be allowed to
    // leave ZERO, which is what unserialized count-then-act would do.
    let helper1 = db_a
        .create_admin(&session_w, "WmsMgrRaceH1", "Matkhau1@", "H1", true)
        .unwrap();
    let session_h1 = db_a
        .authenticate(&SignInRequest {
            username: "WmsMgrRaceH1".into(),
            password: "Matkhau1@".into(),
            remember: false,
        })
        .unwrap()
        .session;

    // A deactivates H1 (actor W); B deactivates W (actor H1). Without
    // serialization both pre-transaction counts read 2 and BOTH commits
    // would land, leaving zero active SuperAdmins — the guard's whole
    // reason to exist. The advisory lock makes one of them re-count a
    // real 1 and refuse.
    let winner_id = session_w.user_id;
    // The scoped threads borrow the two sessions; the stores move in.
    let (u1, u2) = {
        let winner_ref = &session_w;
        let helper_ref = &session_h1;
        let mut sa = db_a.clone();
        let mut sb = db_b.clone();
        std::thread::scope(|scope| {
            let first =
                scope.spawn(move || sa.update_admin(winner_ref, helper1, "B", false, false));
            let second =
                scope.spawn(move || sb.update_admin(helper_ref, winner_id, "B", false, false));
            (first.join().unwrap(), second.join().unwrap())
        })
    };
    let outcomes = [u1.as_ref().ok(), u2.as_ref().ok()];
    assert_eq!(
        outcomes.iter().filter(|ok| ok.is_some()).count(),
        1,
        "exactly one weakening survives the race: {u1:?} vs {u2:?}"
    );
    assert_eq!(
        scratch_scalar(
            &reader,
            "SELECT count(*) FROM admin_user WHERE is_active AND is_superadmin"
        ),
        1,
        "one active SuperAdmin survives"
    );
    // Either actor's account may lose the race; keep asserting with a
    // session the database still honors.
    let session_survivor = if u1.is_ok() { session_w } else { session_h1 };
    db_a.write_audit(&session_survivor, "race.done", None, None)
        .expect("the surviving actor's session verifies live");
    assert_eq!(
        scratch_scalar(&reader, "SELECT count(*) FROM backup_history"),
        0
    );

    drop(reader);
    drop(db_a);
    drop(db_b);
    drop(guard);
}

fn run_raw(store: &PgAdminStore, sql: &str) {
    let mut connection = store.lock();
    store.ensure_connected(&mut connection).unwrap();
    store
        .block_on(async {
            sqlx_core::raw_sql::raw_sql(sql)
                .execute(&mut *connection)
                .await?;
            Ok::<_, Error>(())
        })
        .unwrap();
}

fn scratch_text(store: &PgAdminStore, sql: &str) -> String {
    let mut connection = store.lock();
    store.ensure_connected(&mut connection).unwrap();
    store
        .block_on(async {
            let row = sqlx_core::query::query(sql)
                .fetch_one(&mut *connection)
                .await?;
            Ok::<_, Error>(row.try_get::<String, _>(0)?)
        })
        .unwrap()
}
fn scratch_scalar(store: &PgAdminStore, sql: &str) -> i64 {
    let mut connection = store.lock();
    store.ensure_connected(&mut connection).unwrap();
    store
        .block_on(async {
            let row = sqlx_core::query::query(sql)
                .fetch_one(&mut *connection)
                .await?;
            Ok::<_, Error>(row.try_get::<i64, _>(0)?)
        })
        .unwrap()
}

fn dotnet_string_with_database(base: &DotNetConnectionString, database: &str) -> String {
    let mut text = format!(
        "Host={};Port={};Database={};Username={}",
        base.host, base.port, database, base.username
    );
    if let Some(ref password) = base.password {
        text.push_str(&format!(";Password={password}"));
    }
    text
}

/// Drops the scratch database when the test ends — on success AND through
/// the unwind of a failed assertion, so a red test does not leave a
/// `wms_manager_test_*` database behind on the shared dev server.
struct ScratchDatabase<'a> {
    server: &'a PgAdminStore,
    name: String,
}

impl Drop for ScratchDatabase<'_> {
    fn drop(&mut self) {
        let mut connection = self.server.lock();
        let _ = self.server.ensure_connected(&mut connection);
        let result = self.server.block_on(async {
            sqlx_core::raw_sql::raw_sql(&format!(
                "DROP DATABASE IF EXISTS {} WITH (FORCE)",
                self.name
            ))
            .execute(&mut *connection)
            .await?;
            Ok::<_, Error>(())
        });
        if let Err(error) = result {
            eprintln!(
                "warning: could not drop scratch database {}: {error}",
                self.name
            );
        }
    }
}
