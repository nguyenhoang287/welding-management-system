//! The same admin-store scenarios, run against BOTH backends.
//!
//! <para>The manager has a SQLite rollback store and a PostgreSQL production store.
//! They expose the same 64-method surface through `AdminDb`, but the two
//! implementations are separate SQL. The round-trip tests proved each one on its
//! own; this suite proves the SHARED contract, so a change made on one side cannot
//! silently skip the other.</para>

use super::*;

/// Exercises the methods that need no application schema (no `org`, `project` or
/// `app_user` rows), so it runs unchanged on a fresh SQLite file and on a fresh
/// PostgreSQL database.
pub(crate) fn admin_suite(db: &mut AdminDb) {
    let applied = db
        .migrate()
        .expect("the first migrate applies the admin schema");
    assert!(
        !applied.is_empty(),
        "a fresh database receives the whole embedded admin folder"
    );
    // The SQLite and PostgreSQL ledgers name their files differently
    // (`0001_admin_foundation` vs `0001_admin`), so the shared suite checks the
    // behaviour (a first apply and an idempotent second one), not the labels.
    assert!(
        db.migrate()
            .expect("the second migrate is idempotent")
            .is_empty(),
        "the ledger must not re-apply a migration"
    );
    assert_eq!(db.admin_count().expect("count admins"), 0);

    let id = db
        .create_first_superadmin("ConformanceAdmin", "Matkhau1@", "Conformance Admin")
        .expect("the first superadmin is created");
    assert_eq!(db.admin_count().expect("count admins"), 1);
    assert!(
        db.create_first_superadmin("ConformanceOther", "Matkhau1@", "Other")
            .is_err(),
        "setup stays locked once an admin exists"
    );

    assert!(
        db.authenticate(&SignInRequest {
            username: "conformanceadmin".into(),
            password: "wrong-password".into(),
            remember: false,
        })
        .is_err()
    );
    let authenticated = db
        .authenticate(&SignInRequest {
            // citext: casing must not change the account.
            username: "CONFORMANCEADMIN".into(),
            password: "Matkhau1@".into(),
            remember: false,
        })
        .expect("the right password signs in regardless of username casing");
    assert_eq!(authenticated.session.user_id, id);
    let session = authenticated.session.clone();
    assert_eq!(
        db.resume_session(session.id, &authenticated.token)
            .expect("a live session resumes")
            .id,
        session.id
    );
    assert_eq!(
        db.permissions(&session).expect("permissions").len(),
        access::ALL_PERMISSIONS.len(),
        "SuperAdmin receives the whole code catalogue"
    );

    let admins = db.list_admins(&session).expect("list admins");
    assert!(admins.iter().any(|admin| admin.id == id));

    let mut config = db.load_config().expect("load the default config");
    // The default config is intentionally incomplete (no executable yet), so a
    // save test must supply the same absolute paths the Settings form requires.
    let root = std::env::temp_dir().join("wms-manager-conformance");
    config.server.executable =
        std::env::current_exe().expect("the test binary has an absolute path");
    config.server.log_path = root.join("server.log");
    config.postgres.pg_dump_path = root.join("pg_dump.exe");
    config.postgres.pg_restore_path = root.join("pg_restore.exe");
    config.postgres.psql_path = root.join("psql.exe");
    config.backup.directory = root.join("backups");
    config.server.health_timeout_ms = 4_321;
    db.save_config(&session, &config).expect("save config");
    assert_eq!(
        db.load_config()
            .expect("reload config")
            .server
            .health_timeout_ms,
        4_321
    );

    let record = BackupRecord {
        id: 0,
        file_path: "C:/conformance/backup.dump".into(),
        sha256: "abc123".into(),
        size_bytes: 42,
        database_name: "wms_conformance".into(),
        created_at: Utc::now(),
        actor_id: Some(id),
    };
    db.record_backup(&session, &record)
        .expect("record a backup");
    let backups = db.backups(&session).expect("list backups");
    assert_eq!(backups.len(), 1);
    assert_eq!(backups[0].sha256, "abc123");

    let page = db
        .admin_audit_page(&session, None, None, 1, 20)
        .expect("page the admin audit");
    assert!(page.total >= 1);
    assert!(!page.items.is_empty());
    assert!(!db.audit(&session, 20).expect("read audit").is_empty());

    db.logout(&session).expect("logout revokes the session");
    assert!(
        db.resume_session(session.id, &authenticated.token).is_err(),
        "a revoked session must not resume"
    );
}
