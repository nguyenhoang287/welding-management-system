//! The first-account bootstrap, against the real migrations.
//!
//! <para>A fresh database has no `app_user` and no HTTP route can create the first
//! one — every account route needs a signed-in Admin. These probes pin the three
//! properties that make `--bootstrap-admin` safe to ship: it works on an empty
//! database, the account it writes can actually sign in, and it refuses to run
//! twice.</para>

use std::time::{SystemTime, UNIX_EPOCH};

use wms_server::bootstrap;
use wms_server::db::{self, PgPool};

struct ScratchDatabase {
    admin: PgPool,
    name: String,
}

impl ScratchDatabase {
    async fn create(base_url: &str) -> Self {
        Self {
            admin: db::connect(base_url).await.expect("connect to PostgreSQL"),
            name: String::new(),
        }
    }

    async fn prepare(&mut self, base_url: &str) -> String {
        self.name = format!(
            "wms_bootstrap_test_{}_{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("clock is after the Unix epoch")
                .as_nanos()
        );
        db::query(&format!("CREATE DATABASE {}", self.name))
            .execute(&self.admin)
            .await
            .expect("create scratch database");
        self.url(base_url)
    }

    async fn cleanup(&self) {
        if self.name.is_empty() {
            return;
        }
        if let Err(error) = db::query(&format!(
            "DROP DATABASE IF EXISTS {} WITH (FORCE)",
            self.name
        ))
        .execute(&self.admin)
        .await
        {
            eprintln!(
                "warning: could not drop scratch database {}: {error}",
                self.name
            );
        }
    }

    fn url(&self, base_url: &str) -> String {
        let (prefix, _) = base_url
            .rsplit_once('/')
            .expect("PostgreSQL URL has a database path");
        format!("{prefix}/{}", self.name)
    }
}

async fn scratch() -> Option<(String, ScratchDatabase, PgPool)> {
    let base = std::env::var("WMS_TEST_CONNECTION")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())?;
    let base_url = super_database_url(&base);
    let mut database = ScratchDatabase::create(&base_url).await;
    let url = database.prepare(&base_url).await;
    let pool = db::connect(&url)
        .await
        .expect("connect to scratch database");
    Some((url, database, pool))
}

fn scratch_migrations() -> Vec<wms_server::migrations::Migration> {
    let crate_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let workspace = crate_dir
        .parent()
        .expect("crate has a parent")
        .parent()
        .expect("crate parent has a parent");
    wms_server::migrations::load_from_dir(&workspace.join("db/migrations"))
        .expect("load real migrations")
}

/// Maintenance connections must not target the database named by the gate.
fn super_database_url(connection: &str) -> String {
    if connection.contains("://") {
        let mut url = connection
            .parse::<url::Url>()
            .expect("parse WMS_TEST_CONNECTION URL");
        url.set_path("/postgres");
        return url.to_string();
    }
    // The gate variable is a .NET connection string as well as a URL. Reading
    // only the URL form made this helper return an empty string, and the
    // connection then failed with "RelativeUrlWithoutBase" - a failure in the
    // TEST, not in the code it meant to check.
    let mut host = "localhost".to_string();
    let mut port = 5432u16;
    let mut username = String::new();
    let mut password = String::new();
    for part in connection.split(';') {
        let Some((key, value)) = part.split_once('=') else {
            continue;
        };
        let (key, value) = (key.trim(), value.trim());
        match key.to_ascii_lowercase().as_str() {
            "host" | "server" => host = value.to_string(),
            "port" => port = value.parse().expect("parse PostgreSQL port"),
            "username" | "user id" | "user" | "uid" => username = value.to_string(),
            "password" | "pwd" => password = value.to_string(),
            _ => {}
        }
    }
    let userinfo = if password.is_empty() {
        encode_component(&username)
    } else {
        format!(
            "{}:{}",
            encode_component(&username),
            encode_component(&password)
        )
    };
    format!("postgres://{userinfo}@{host}:{port}/postgres")
}

fn encode_component(text: &str) -> String {
    let mut result = String::new();
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            result.push(byte as char);
        } else {
            result.push_str(&format!("%{byte:02X}"));
        }
    }
    result
}

fn random_secret() -> String {
    format!("{}-Boot1!", uuid::Uuid::new_v4().simple())
}

/// Applies the real migrations, runs the bootstrap, signs in with the account it
/// wrote, then proves the second run is refused.
#[tokio::test]
async fn the_first_admin_can_sign_in_and_a_second_run_is_refused() {
    let Some((_url, database, pool)) = scratch().await else {
        eprintln!("skip: WMS_TEST_CONNECTION is not set");
        return;
    };
    let migrations = scratch_migrations();
    wms_server::migrations::apply(&pool, &migrations)
        .await
        .expect("apply migrations");
    let password = random_secret();

    let outcome = bootstrap::run(&pool, "admin", &password)
        .await
        .expect("first run creates the Admin");

    assert_eq!(outcome.username, "admin");
    assert_eq!(outcome.org_id, 1);

    // The organisation the account belongs to is the one the bootstrap wrote.
    let org_code: String = db::query_scalar("SELECT code::text FROM org WHERE id = $1")
        .bind(outcome.org_id)
        .fetch_one(&pool)
        .await
        .expect("read org");
    assert_eq!(org_code, bootstrap::ORG_CODE);

    // Same hash format as a normal account, so the sign-in path has no special case.
    let stored: String = db::query_scalar("SELECT password_hash FROM app_user WHERE id = $1")
        .bind(outcome.user_id)
        .fetch_one(&pool)
        .await
        .expect("read password hash");
    assert!(wms_server::security::verify_password(&password, &stored));

    // Audit fact committed in the same transaction as the account.
    let audit_count: i64 = db::query_scalar(
        "SELECT count(*) FROM audit_log WHERE entity = 'app_user' AND entity_id = $1 AND action = 'create'",
    )
    .bind(outcome.user_id.to_string())
    .fetch_one(&pool)
    .await
    .expect("count audit rows");
    assert_eq!(audit_count, 1);

    // The second run must refuse: the command is a bootstrap, not a backdoor.
    let second = bootstrap::run(&pool, "intruder", &password).await;
    assert!(
        matches!(second, Err(bootstrap::BootstrapError::OrgExists { .. })),
        "a second bootstrap must be refused, got {second:?}"
    );
    let user_count: i64 = db::query_scalar("SELECT count(*) FROM app_user")
        .fetch_one(&pool)
        .await
        .expect("count users");
    assert_eq!(user_count, 1, "the refused run must not have written");

    database.cleanup().await;
}

/// A password that fails the shared policy is refused before anything is written.
#[tokio::test]
async fn a_weak_password_is_refused_before_writing() {
    let Some((_url, database, pool)) = scratch().await else {
        eprintln!("skip: WMS_TEST_CONNECTION is not set");
        return;
    };
    let migrations = scratch_migrations();
    wms_server::migrations::apply(&pool, &migrations)
        .await
        .expect("apply migrations");

    let refused = bootstrap::run(&pool, "admin", "short")
        .await
        .expect_err("a short password must be refused");
    assert!(matches!(refused, bootstrap::BootstrapError::Validation(_)));

    let org_count: i64 = db::query_scalar("SELECT count(*) FROM org")
        .fetch_one(&pool)
        .await
        .expect("count orgs");
    assert_eq!(
        org_count, 0,
        "a refused run must not create the organisation"
    );

    database.cleanup().await;
}
