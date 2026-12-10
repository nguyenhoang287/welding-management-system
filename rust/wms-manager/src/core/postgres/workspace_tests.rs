use super::super::workspace::{AppRoleRecord, AppUserUpdateOutcome};
use super::super::{Error, Session, SignInRequest};
use super::{DotNetConnectionString, PgAdminStore, parse_dotnet_connection_string};
use chrono::Utc;
use sqlx_core::row::Row;
use wms_core::security::AppRole;

// ------------------------------------------------------- integration ---
// Gated by WMS_TEST_CONNECTION, the same variable every other PostgreSQL
// test in this repository uses. The scratch database gets BOTH halves of
// the schema: the panel tables via `migrate()` (embedded
// db/migrations-admin) and the operating app's tables via the REAL server
// migrations below — not a hand-written miniature that would drift from
// what WMS.Server actually runs. Everything is dropped again on the way
// out, success or assertion failure alike.

const SERVER_MIGRATION_0001: &str = include_str!("../../../../../db/migrations/0001_initial.sql");
const SERVER_MIGRATION_0002: &str = include_str!("../../../../../db/migrations/0002_auth.sql");
const SERVER_MIGRATION_0006: &str =
    include_str!("../../../../../db/migrations/0006_project_roles.sql");
const SERVER_MIGRATION_0021: &str =
    include_str!("../../../../../db/migrations/0021_org_boundary.sql");

/// A test password that satisfies every validator on the path (8-256
/// chars). Hashes are produced by the PRODUCTION methods (600k
/// iterations); only the panel-side fixture accounts reuse the parent
/// file's test-iteration shortcut.
const PASSWORD_A: &str = "Matkhau1@";
const PASSWORD_B: &str = "Matkhau2@";
const PASSWORD_C: &str = "Matkhau3@x";

#[test]
fn postgres_workspace_round_trip() {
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
        "wms_manager_test_w{}",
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
    let db = PgAdminStore::connect(&scratch_url).expect("connect to scratch database");
    let reader = PgAdminStore::connect(&scratch_url).expect("connect for raw reads");

    // -- schema: panel tables, then the operating app's real migrations --
    db.migrate().expect("panel migrations apply");
    run_raw(&reader, SERVER_MIGRATION_0001);
    run_raw(&reader, SERVER_MIGRATION_0002);
    run_raw(&reader, SERVER_MIGRATION_0006);
    run_raw(&reader, SERVER_MIGRATION_0021);

    // -- fixtures: two orgs to prove the fence, projects, role ids -------
    let org = scratch_scalar(
        &reader,
        "INSERT INTO org (code, name) VALUES ('wmstest-org', 'Workspace Test Org') RETURNING id",
    );
    let org_foreign = scratch_scalar(
        &reader,
        "INSERT INTO org (code, name) VALUES ('wmstest-other', 'Foreign Org') RETURNING id",
    );
    let project_a = scratch_scalar_bound(
        &reader,
        "INSERT INTO project (org_id, code, name) VALUES ($1, 'WMST-A', 'Project A') RETURNING id",
        org,
    );
    let project_b = scratch_scalar_bound(
        &reader,
        "INSERT INTO project (org_id, code, name) VALUES ($1, 'WMST-B', 'Project B') RETURNING id",
        org,
    );
    let project_foreign = scratch_scalar_bound(
        &reader,
        "INSERT INTO project (org_id, code, name)
         VALUES ($1, 'WMST-FOREIGN', 'Foreign Project') RETURNING id",
        org_foreign,
    );
    let foreign_user = scratch_scalar_bound(
        &reader,
        "INSERT INTO app_user (org_id, username, display_name, role)
         VALUES ($1, 'wmsmgr_foreign_user', 'Foreign User', 'Operator') RETURNING id",
        org_foreign,
    );
    // An active Admin of ANOTHER org: the last-admin guard must NOT count
    // it, or one foreign row would unlock demotion of the org's last one.
    let _foreign_admin = scratch_scalar_bound(
        &reader,
        "INSERT INTO app_user (org_id, username, display_name, role)
         VALUES ($1, 'wmsmgr_foreign_admin', 'Foreign Admin', 'Admin') RETURNING id",
        org_foreign,
    );
    let viewer_role = role_id_by_key(&reader, "viewer");
    let engineer_role = role_id_by_key(&reader, "engineer");

    // -- admin actor ------------------------------------------------------
    db.create_first_superadmin("WmsMgrWsAdmin", PASSWORD_A, "Workspace Admin")
        .expect("first superadmin");
    let authenticated = db
        .authenticate(&SignInRequest {
            username: "WmsMgrWsAdmin".into(),
            password: PASSWORD_A.into(),
            remember: false,
        })
        .expect("sign in");
    let session = authenticated.session.clone();
    let first_token = authenticated.token;

    // -- members: lists start empty of the manager's org ------------------
    let projects = db.list_projects(&session).unwrap();
    assert_eq!(
        projects.iter().map(|p| p.code.as_str()).collect::<Vec<_>>(),
        ["WMST-A", "WMST-B"],
        "only the manager's org, ordered by code"
    );
    assert!(projects.iter().all(|p| p.member_count == 0));
    assert!(db.assignable_users(&session).unwrap().is_empty());
    let roles_lite = db.assignable_roles(&session).unwrap();
    assert_eq!(roles_lite.len(), 6, "the six seeded system roles");
    assert!(roles_lite.iter().all(|role| role.is_active));

    // -- accounts ---------------------------------------------------------
    let user_a = db
        .create_app_user(
            &session,
            "wmsmgr_user_a",
            "User A",
            AppRole::Operator,
            PASSWORD_A,
        )
        .unwrap();
    let admin1 = db
        .create_app_user(
            &session,
            "wmsmgr_admin_one",
            "Admin One",
            AppRole::Admin,
            PASSWORD_A,
        )
        .unwrap();
    let admin2 = db
        .create_app_user(
            &session,
            "wmsmgr_admin_two",
            "Admin Two",
            AppRole::Admin,
            PASSWORD_A,
        )
        .unwrap();
    let operator_user = db
        .create_app_user(
            &session,
            "wmsmgr_user_op",
            "Operator User",
            AppRole::Operator,
            PASSWORD_A,
        )
        .unwrap();
    assert!(
        db.create_app_user(
            &session,
            "wmsmgr_foreign_user",
            "Foreign Impersonator",
            AppRole::Operator,
            PASSWORD_A
        )
        .is_err(),
        "a username is unique system-wide, even across orgs"
    );
    let duplicate = db
        .create_app_user(
            &session,
            "WMSMGR_USER_A",
            "Dup",
            AppRole::Operator,
            PASSWORD_A,
        )
        .expect_err("citext duplicate must be refused");
    assert!(
        duplicate.to_string().contains("already exists"),
        "duplicate username maps to a clear message: {duplicate}"
    );
    assert!(
        db.create_app_user(
            &session,
            "wmsmgr_short",
            "Short",
            AppRole::Operator,
            "short"
        )
        .is_err(),
        "password policy applies to app accounts too"
    );

    let users = db.list_app_users(&session).unwrap();
    assert_eq!(users.len(), 4, "the foreign org's accounts stay invisible");
    assert!(
        users
            .iter()
            .all(|user| user.username != "wmsmgr_foreign_user"
                && user.username != "wmsmgr_foreign_admin")
    );
    assert!(users.iter().all(|user| user.project_codes.is_empty()));
    let pickers = db.assignable_users(&session).unwrap();
    assert_eq!(pickers.len(), 4, "picker sees the same org scope");

    // -- memberships: assign, MOVE (not duplicate), remove ----------------
    db.upsert_membership(&session, user_a, project_a, viewer_role)
        .unwrap();
    let members = db.members_of(&session, project_a).unwrap();
    assert_eq!(members.len(), 1);
    assert_eq!(members[0].user_id, user_a);
    assert_eq!(members[0].role_id, viewer_role);
    assert_eq!(members[0].role_name, "Người xem", "citext name decodes");
    let projects = db.list_projects(&session).unwrap();
    assert_eq!(
        projects
            .iter()
            .find(|p| p.id == project_a)
            .expect("project A listed")
            .member_count,
        1
    );
    // Moving to another role REPLACES the row: one person, one role, one
    // project.
    db.upsert_membership(&session, user_a, project_a, engineer_role)
        .unwrap();
    let members = db.members_of(&session, project_a).unwrap();
    assert_eq!(members.len(), 1, "the move did not duplicate the row");
    assert_eq!(members[0].role_id, engineer_role);
    let user_projects = db.projects_of_user(&session, user_a).unwrap();
    assert_eq!(user_projects.len(), 1);
    assert_eq!(user_projects[0].project_id, project_a);
    assert_eq!(user_projects[0].code, "WMST-A");
    let users = db.list_app_users(&session).unwrap();
    assert_eq!(
        users
            .iter()
            .find(|user| user.id == user_a)
            .expect("user A listed")
            .project_codes,
        ["WMST-A"],
        "the account row aggregates its project codes"
    );

    db.remove_membership(&session, user_a, project_a).unwrap();
    assert!(db.members_of(&session, project_a).unwrap().is_empty());
    db.remove_membership(&session, user_a, project_a)
        .expect("removing an absent membership stays idempotent");

    // -- org fence on every membership target -----------------------------
    let fence_user = db
        .upsert_membership(&session, foreign_user, project_a, viewer_role)
        .expect_err("a foreign account cannot join a local project");
    assert!(
        fence_user.to_string().contains("Account not found"),
        "{fence_user}"
    );
    let fence_project = db
        .upsert_membership(&session, user_a, project_foreign, viewer_role)
        .expect_err("a local account cannot join a foreign project");
    assert!(
        fence_project.to_string().contains("Project not found"),
        "{fence_project}"
    );
    let fence_missing_role = db
        .upsert_membership(&session, user_a, project_a, 99_999_999)
        .expect_err("an unknown role is refused");
    assert!(
        fence_missing_role.to_string().contains("Role not found"),
        "{fence_missing_role}"
    );
    let fence_members = db
        .members_of(&session, project_foreign)
        .expect_err("a foreign project's members are not readable");
    assert!(
        fence_members.to_string().contains("Project not found"),
        "{fence_members}"
    );
    let fence_projects = db
        .projects_of_user(&session, foreign_user)
        .expect_err("a foreign account's projects are not readable");
    assert!(
        fence_projects.to_string().contains("Account not found"),
        "{fence_projects}"
    );

    // -- roles: slug, unknown keys, duplicate names -----------------------
    let custom = db
        .create_app_role(
            &session,
            "Kỹ thuật NDE",
            "QC engineers",
            &[
                "quality.view".into(),
                "invented.key".into(),
                "quality.view".into(),
            ],
        )
        .unwrap();
    let record = find_role_record(&db.list_app_roles(&session, true).unwrap(), custom);
    assert_eq!(
        record.key, "ky-thuat-nde",
        "Vietnamese slug folds like the panel's"
    );
    assert_eq!(
        record.permissions,
        ["quality.view"],
        "unknown keys are filtered, duplicates removed"
    );
    assert!(!record.is_system);
    assert_eq!(record.member_count, 0);

    // The dev cluster uses C collation: citext folds ASCII case but does
    // not promise Unicode case folding for Vietnamese diacritics. Keep the
    // Vietnamese letters identical and vary only ASCII case.
    let duplicate = db
        .create_app_role(&session, "kỹ thuật nde", "", &[])
        .expect_err("the name check is case-insensitive");
    assert!(
        duplicate.to_string().contains("already exists"),
        "{duplicate}"
    );
    // Same slug, different name: the KEY gets the -2 suffix, the name
    // stands.
    let custom2 = db
        .create_app_role(&session, "Kỹ thuật  NDE", "", &[])
        .unwrap();
    let record2 = find_role_record(&db.list_app_roles(&session, true).unwrap(), custom2);
    assert_eq!(
        record2.key, "ky-thuat-nde-2",
        "key collisions get a numeric suffix"
    );

    // -- roles: atomic update + permission delta --------------------------
    db.update_app_role(
        &session,
        custom,
        "Kỹ thuật QC",
        "revised",
        false,
        &[
            "quality.approve".into(),
            "quality.view".into(),
            "invented.x".into(),
        ],
    )
    .unwrap();
    let record = find_role_record(&db.list_app_roles(&session, true).unwrap(), custom);
    assert_eq!(record.name, "Kỹ thuật QC");
    assert_eq!(record.description, "revised");
    assert!(!record.is_active);
    assert_eq!(
        record.permissions,
        ["quality.approve", "quality.view"],
        "sorted, deduplicated, unknown filtered"
    );
    assert!(
        !db.assignable_roles(&session)
            .unwrap()
            .iter()
            .any(|role| role.id == custom),
        "a deactivated role leaves the picker"
    );
    assert!(
        !db.list_app_roles(&session, false)
            .unwrap()
            .iter()
            .any(|role| role.id == custom),
        "include_inactive=false hides it"
    );
    assert!(
        db.list_app_roles(&session, true)
            .unwrap()
            .iter()
            .any(|role| role.id == custom)
    );

    // -- roles: delete guards ---------------------------------------------
    let system_delete = db
        .delete_app_role(&session, viewer_role)
        .expect_err("a seeded system role is not deletable");
    assert!(
        system_delete
            .to_string()
            .contains("System roles cannot be deleted"),
        "{system_delete}"
    );
    // An INACTIVE role cannot be assigned — the fence the picker implies.
    let inactive_assign = db
        .upsert_membership(&session, user_a, project_b, custom)
        .expect_err("assigning a deactivated role is refused");
    assert!(
        inactive_assign.to_string().contains("inactive"),
        "{inactive_assign}"
    );
    db.update_app_role(
        &session,
        custom,
        "Kỹ thuật QC",
        "revised",
        true,
        &["quality.view".into()],
    )
    .unwrap();
    db.upsert_membership(&session, user_a, project_b, custom)
        .unwrap();
    let in_use = db
        .delete_app_role(&session, custom)
        .expect_err("a held role is not deletable");
    assert!(in_use.to_string().contains("held by 1 member"), "{in_use}");
    db.remove_membership(&session, user_a, project_b).unwrap();
    db.delete_app_role(&session, custom).unwrap();
    assert!(
        !db.list_app_roles(&session, true)
            .unwrap()
            .iter()
            .any(|role| role.id == custom)
    );
    // A clean deletion of the never-used second role.
    db.delete_app_role(&session, custom2).unwrap();

    // -- permission fence: members.manage only ----------------------------
    let helper = db
        .create_admin(&session, "WmsMgrWsHelper", PASSWORD_A, "Helper", false)
        .unwrap();
    let helper_role = scratch_scalar(
        &reader,
        "INSERT INTO admin_role (name, description) VALUES ('WsMembersOnly', '') RETURNING id",
    );
    run_raw(
        &reader,
        &format!(
            "INSERT INTO admin_role_permission (role_id, permission_key)
             VALUES ({helper_role}, 'members.manage')"
        ),
    );
    run_raw(
        &reader,
        &format!("INSERT INTO admin_user_role (user_id, role_id) VALUES ({helper}, {helper_role})"),
    );
    let helper_session = db
        .authenticate(&SignInRequest {
            username: "WmsMgrWsHelper".into(),
            password: PASSWORD_A.into(),
            remember: false,
        })
        .expect("helper signs in")
        .session;
    assert!(db.list_projects(&helper_session).is_ok());
    db.upsert_membership(&helper_session, operator_user, project_a, viewer_role)
        .expect("members.manage covers the assignment");
    db.remove_membership(&helper_session, operator_user, project_a)
        .unwrap();
    let missing = db
        .list_app_roles(&helper_session, true)
        .expect_err("roles.manage was never granted");
    assert!(
        missing
            .to_string()
            .contains("Missing permission: roles.manage"),
        "{missing}"
    );
    let missing = db
        .create_app_user(
            &helper_session,
            "wmsmgr_ghost",
            "Ghost",
            AppRole::Operator,
            PASSWORD_A,
        )
        .expect_err("users.manage was never granted");
    assert!(
        missing
            .to_string()
            .contains("Missing permission: users.manage"),
        "{missing}"
    );
    let missing = db
        .live_app_sessions(&helper_session, None)
        .expect_err("live sessions sit behind users.manage");
    assert!(
        missing
            .to_string()
            .contains("Missing permission: users.manage"),
        "{missing}"
    );
    let missing = db
        .revoke_app_session(&helper_session, 1)
        .expect_err("single-session revoke sits behind sessions.view");
    assert!(
        missing
            .to_string()
            .contains("Missing permission: sessions.view"),
        "{missing}"
    );
    let missing = db
        .workspace_audit(&helper_session, None, None, 1, 10)
        .expect_err("the app audit sits behind audit.view");
    assert!(
        missing
            .to_string()
            .contains("Missing permission: audit.view"),
        "{missing}"
    );
    let missing = db
        .set_app_user_password(&helper_session, user_a, PASSWORD_B)
        .expect_err("password reset sits behind users.manage");
    assert!(
        missing
            .to_string()
            .contains("Missing permission: users.manage"),
        "{missing}"
    );
    // No permission needed — but a wrong current password is refused, and
    // a forged session never even reaches the hash comparison.
    let wrong = db
        .change_own_password(&helper_session, "definitely-wrong", PASSWORD_B)
        .expect_err("the current password must match");
    assert!(
        wrong.to_string().contains("current password is incorrect"),
        "{wrong}"
    );
    let forged = Session {
        id: 987_654,
        user_id: helper,
        username: "WmsMgrWsHelper".into(),
        is_superadmin: false,
        expires_at: Utc::now() + chrono::Duration::hours(1),
    };
    assert!(
        db.list_projects(&forged).is_err(),
        "a forged session is refused"
    );

    // -- last active Admin guard (org-scoped) ------------------------------
    assert_eq!(
        db.update_app_user(&session, admin1, "Admin One", AppRole::Operator, true)
            .unwrap(),
        AppUserUpdateOutcome::Updated,
        "two active Admins: one may step down"
    );
    assert_eq!(
        db.update_app_user(&session, admin2, "Admin Two", AppRole::Operator, true)
            .unwrap(),
        AppUserUpdateOutcome::WouldLockOutAdmins,
        "the foreign org's Admin does NOT count toward the guard"
    );
    assert_eq!(
        db.update_app_user(&session, admin2, "Admin Two", AppRole::Admin, false)
            .unwrap(),
        AppUserUpdateOutcome::WouldLockOutAdmins,
        "deactivating the last active Admin is a weakening too"
    );
    assert_eq!(
        db.update_app_user(&session, admin2, "Admin Two", AppRole::Admin, true)
            .unwrap(),
        AppUserUpdateOutcome::Updated,
        "a pure profile edit never trips the guard"
    );
    assert_eq!(
        db.update_app_user(&session, admin1, "Admin One", AppRole::Admin, true)
            .unwrap(),
        AppUserUpdateOutcome::Updated,
        "promoting back restores the second Admin"
    );
    assert_eq!(
        db.update_app_user(&session, 99_999_999, "Ghost", AppRole::Operator, true)
            .unwrap(),
        AppUserUpdateOutcome::NotFound
    );
    assert_eq!(
        db.update_app_user(
            &session,
            foreign_user,
            "Foreign User",
            AppRole::Operator,
            true
        )
        .unwrap(),
        AppUserUpdateOutcome::NotFound,
        "a foreign account reads as NotFound, never as 'Updated'"
    );

    // -- password reset clears lockout and revokes sessions ----------------
    insert_app_session(&reader, org, user_a, "a1");
    insert_app_session(&reader, org, user_a, "a2");
    assert_eq!(
        db.live_app_sessions(&session, Some(user_a)).unwrap().len(),
        2
    );
    assert_eq!(
        db.live_app_sessions(&session, None).unwrap().len(),
        2,
        "the unfiltered listing covers the org's live sessions"
    );
    assert!(
        db.live_app_sessions(&session, Some(foreign_user)).is_err(),
        "a foreign account's sessions are not listable"
    );
    db.set_app_user_password(&session, user_a, PASSWORD_B)
        .unwrap();
    assert!(
        db.live_app_sessions(&session, Some(user_a))
            .unwrap()
            .is_empty(),
        "a password reset revokes every live session"
    );
    assert_eq!(
        scratch_scalar(
            &reader,
            &format!("SELECT failed_attempts::bigint FROM app_user WHERE id = {user_a}")
        ),
        0
    );
    assert_eq!(
        scratch_scalar(
            &reader,
            &format!("SELECT count(*) FROM app_user WHERE id = {user_a} AND locked_until IS NULL")
        ),
        1,
        "the reset clears the lockout stamp"
    );
    let not_found = db
        .set_app_user_password(&session, foreign_user, PASSWORD_B)
        .expect_err("a foreign account cannot be reset");
    assert!(
        not_found.to_string().contains("Account not found"),
        "{not_found}"
    );
    assert!(
        db.set_app_user_password(&session, user_a, "short").is_err(),
        "the password policy applies to resets"
    );

    // -- unlock touches ONLY the counter/stamp ------------------------------
    run_raw(
        &reader,
        &format!(
            "UPDATE app_user SET failed_attempts = 3,
                    locked_until = now() + interval '15 minutes'
             WHERE id = {user_a}"
        ),
    );
    db.unlock_app_user(&session, user_a).unwrap();
    assert_eq!(
        scratch_scalar(
            &reader,
            &format!("SELECT failed_attempts::bigint FROM app_user WHERE id = {user_a}")
        ),
        0
    );
    assert_eq!(
        scratch_scalar(
            &reader,
            &format!("SELECT count(*) FROM app_user WHERE id = {user_a} AND locked_until IS NULL")
        ),
        1
    );

    // -- deactivation revokes sessions; the guard returns are distinct -----
    insert_app_session(&reader, org, user_a, "a3");
    assert_eq!(
        db.update_app_user(&session, user_a, "User A", AppRole::Operator, false)
            .unwrap(),
        AppUserUpdateOutcome::Updated
    );
    assert!(
        db.live_app_sessions(&session, Some(user_a))
            .unwrap()
            .is_empty(),
        "a deactivated account loses its live sessions"
    );
    assert_eq!(
        db.update_app_user(&session, user_a, "User A", AppRole::Operator, true)
            .unwrap(),
        AppUserUpdateOutcome::Updated,
        "reactivating an Operator is never a weakening"
    );

    // -- single-session revoke is idempotent -------------------------------
    let sid_a4 = insert_app_session(&reader, org, user_a, "a4");
    db.revoke_app_session(&session, sid_a4).unwrap();
    db.revoke_app_session(&session, sid_a4)
        .expect("revoking twice stays a no-op, not an error");
    assert!(
        db.live_app_sessions(&session, Some(user_a))
            .unwrap()
            .is_empty()
    );
    let missing = db
        .revoke_app_session(&session, 99_999_999)
        .expect_err("an unknown session is a clear NotFound");
    assert!(
        missing.to_string().contains("Session not found"),
        "{missing}"
    );

    // -- revoke-all ---------------------------------------------------------
    insert_app_session(&reader, org, user_a, "a5");
    insert_app_session(&reader, org, user_a, "a6");
    db.revoke_all_app_sessions(&session, user_a).unwrap();
    assert!(
        db.live_app_sessions(&session, Some(user_a))
            .unwrap()
            .is_empty()
    );
    let not_found = db
        .revoke_all_app_sessions(&session, foreign_user)
        .expect_err("a foreign account's sessions cannot be revoked");
    assert!(
        not_found.to_string().contains("Account not found"),
        "{not_found}"
    );

    // -- my account: verify, hash, revoke OWN manager sessions --------------
    let second = db
        .authenticate(&SignInRequest {
            username: "WmsMgrWsAdmin".into(),
            password: PASSWORD_A.into(),
            remember: false,
        })
        .expect("a second manager session for the same admin");
    let wrong = db
        .change_own_password(&session, "not-my-password", PASSWORD_C)
        .expect_err("the current password must verify");
    assert!(
        wrong.to_string().contains("current password is incorrect"),
        "{wrong}"
    );
    assert!(
        db.change_own_password(&session, PASSWORD_A, "short")
            .is_err(),
        "the new password follows the same policy"
    );
    db.change_own_password(&session, PASSWORD_A, PASSWORD_C)
        .unwrap();
    assert!(
        db.resume_session(session.id, &first_token).is_err(),
        "the old manager session is revoked"
    );
    assert!(
        db.resume_session(second.session.id, &second.token).is_err(),
        "ALL manager sessions of the account are revoked"
    );
    let reauthenticated = db
        .authenticate(&SignInRequest {
            username: "WmsMgrWsAdmin".into(),
            password: PASSWORD_C.into(),
            remember: false,
        })
        .expect("the new password signs in");
    let fresh_session = reauthenticated.session.clone();

    // -- audit trails -------------------------------------------------------
    assert_eq!(
        scratch_scalar(
            &reader,
            "SELECT count(*) FROM audit_log WHERE actor_id IS NOT NULL"
        ),
        0,
        "every app-side audit row has actor_id NULL — the column references app_user"
    );
    assert!(
        scratch_scalar(
            &reader,
            "SELECT count(*) FROM admin_audit_log WHERE action = 'member.assign'"
        ) >= 1
    );
    assert!(
        scratch_scalar(
            &reader,
            "SELECT count(*) FROM admin_audit_log WHERE action = 'operator.reset-password'"
        ) >= 1
    );
    assert!(
        scratch_scalar(
            &reader,
            "SELECT count(*) FROM admin_audit_log WHERE action = 'password-changed'"
        ) >= 1
    );
    assert_eq!(
        scratch_scalar(
            &reader,
            "SELECT count(*) FROM admin_audit_log WHERE action = 'member.assign' AND actor_id IS NULL"
        ),
        0,
        "the panel trail attributes its rows to the admin user"
    );
    // No secret ever lands in a trail: password hashes and token hashes do
    // not appear in the detail of any row this test produced.
    assert_eq!(
        scratch_scalar(
            &reader,
            "SELECT count(*) FROM audit_log WHERE action ILIKE '%password%' AND diff_json::text ILIKE '%pbkdf2%'"
        ),
        0
    );

    let page1 = db
        .workspace_audit(&fresh_session, None, None, 1, 5)
        .unwrap();
    assert_eq!(page1.items.len(), 5, "the requested page size is honored");
    assert!(page1.total >= 10, "the workspace writes left a real trail");
    assert!(
        page1.items.iter().all(|item| item.actor_name.is_none()),
        "actor_id NULL means no app_user name to join"
    );
    let page2 = db
        .workspace_audit(&fresh_session, None, None, 2, 5)
        .unwrap();
    assert!(!page2.items.is_empty(), "a second page exists");
    assert!(
        page1
            .items
            .iter()
            .all(|first| page2.items.iter().all(|second| first.id != second.id)),
        "pages do not overlap"
    );
    let filtered = db
        .workspace_audit(&fresh_session, Some("app_user"), None, 1, 50)
        .unwrap();
    assert!(filtered.total >= 1);
    assert!(filtered.items.iter().all(|item| item.entity == "app_user"));
    let searched = db
        .workspace_audit(&fresh_session, None, Some("password-reset"), 1, 50)
        .unwrap();
    assert!(searched.total >= 1, "the action search finds the reset");
    assert!(
        searched
            .items
            .iter()
            .all(|item| item.action.contains("password-reset"))
    );
    let entity_search = db
        .workspace_audit(
            &fresh_session,
            Some("project_member"),
            Some(&format!("{project_a}:")),
            1,
            50,
        )
        .unwrap();
    assert!(
        entity_search.total >= 1,
        "entity_id matches too — the assign rows carry project:user ids"
    );
    let empty = db
        .workspace_audit(&fresh_session, None, Some("zzz-no-match"), 1, 50)
        .unwrap();
    assert_eq!(empty.total, 0);
    assert!(empty.items.is_empty());
    // Page 0 and an oversized page size are clamped, not rejected — a
    // caller sending 0 must not crash on the OFFSET arithmetic.
    let clamped = db
        .workspace_audit(&fresh_session, None, None, 0, 100_000)
        .unwrap();
    assert_eq!(clamped.page, 1);
    assert_eq!(clamped.page_size, 200);
    assert!(clamped.items.len() <= 200);

    drop(reader);
    drop(db);
    drop(guard); // drops the scratch database
}

// ------------------------------------------------------------ fixtures --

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

/// Same, with one bound parameter — fixture rows that need an org id.
fn scratch_scalar_bound(store: &PgAdminStore, sql: &str, org: i64) -> i64 {
    let mut connection = store.lock();
    store.ensure_connected(&mut connection).unwrap();
    store
        .block_on(async {
            let row = sqlx_core::query::query(sql)
                .bind(org)
                .fetch_one(&mut *connection)
                .await?;
            Ok::<_, Error>(row.try_get::<i64, _>(0)?)
        })
        .unwrap()
}

fn role_id_by_key(store: &PgAdminStore, key: &str) -> i64 {
    let mut connection = store.lock();
    store.ensure_connected(&mut connection).unwrap();
    store
        .block_on(async {
            let row = sqlx_core::query::query("SELECT id FROM app_role WHERE key = $1")
                .bind(key)
                .fetch_one(&mut *connection)
                .await?;
            Ok::<_, Error>(row.try_get::<i64, _>(0)?)
        })
        .unwrap()
}

/// A live auth_session row with throwaway hash strings — the manager's
/// session listing and revocation only read columns and stamps, never the
/// token values themselves.
fn insert_app_session(store: &PgAdminStore, org: i64, user_id: i64, tag: &str) -> i64 {
    let mut connection = store.lock();
    store.ensure_connected(&mut connection).unwrap();
    store
        .block_on(async {
            let row = sqlx_core::query::query(
                "INSERT INTO auth_session
                     (org_id, user_id, access_token_hash, refresh_token_hash,
                      issued_at, access_expires_at, refresh_expires_at)
                 VALUES ($1, $2, $3, $4, now(), now() + interval '1 hour', now() + interval '2 days')
                 RETURNING id",
            )
            .bind(org)
            .bind(user_id)
            .bind(format!("access-{tag}"))
            .bind(format!("refresh-{tag}"))
            .fetch_one(&mut *connection)
            .await?;
            Ok::<_, Error>(row.try_get::<i64, _>(0)?)
        })
        .unwrap()
}

fn find_role_record(records: &[AppRoleRecord], id: i64) -> AppRoleRecord {
    records
        .iter()
        .find(|record| record.id == id)
        .expect("the role is in the listing")
        .clone()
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
