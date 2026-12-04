//! The first application account, created from the server's own command line.
//!
//! <para>Nothing in the database seeds an `app_user`, and the HTTP route that creates
//! one needs a signed-in Admin. A fresh installation therefore had no way in except a
//! hand-written INSERT with a correctly hashed password. This is that way in: it runs
//! once, on an empty database, and refuses afterwards.</para>
//!
//! <para>The organisation is created here too. `app_user.org_id` is NOT NULL and no
//! migration inserts an `org` row; the manager's "first app account bootstraps LOCAL"
//! rule is the precedent. Both rows, and the audit fact, commit in one transaction.</para>
//!
//! <para>Rules that are not negotiable here:</para>
//! <list type="bullet">
//!   <item><b>Password by environment only.</b> `WMS_BOOTSTRAP_PASSWORD`, never an
//!   argument: argv is readable by every local process and lands in shell history.</item>
//!   <item><b>Empty database only.</b> Any existing `app_user` or `org` row refuses the
//!   run. The command is a bootstrap, not a backdoor that recreates an Admin.</item>
//!   <item><b>Same hash as a normal account.</b> `security::hash_password` at
//!   `DEFAULT_ITERATIONS`, so the sign-in path needs no special case.</item>
//! </list>

use crate::db::{self, PgPool};
use crate::security;
use wms_core::security::{AppRole, validate_password};

/// The organisation every first account belongs to. The name matches the manager's
/// SQLite bootstrap so the two paths agree on what a fresh install looks like.
pub const ORG_CODE: &str = "LOCAL";
pub const ORG_NAME: &str = "Local";

#[derive(Debug, thiserror::Error)]
pub enum BootstrapError {
    #[error(
        "WMS_BOOTSTRAP_PASSWORD is not set. Pass the password through the environment, not the command line."
    )]
    MissingPassword,
    #[error(
        "the database already has an organisation ({count} row(s)); --bootstrap-admin only runs on an empty database."
    )]
    OrgExists { count: i64 },
    #[error(
        "the database already has {count} application account(s); --bootstrap-admin only runs on an empty database. Ask an existing Admin to create the next one."
    )]
    UsersExist { count: i64 },
    #[error("{0}")]
    Validation(String),
    #[error(transparent)]
    Database(#[from] crate::db::Error),
}

/// Outcome of a successful run, for the log line and the process exit code.
#[derive(Debug)]
pub struct BootstrapOutcome {
    pub org_id: i64,
    pub user_id: i64,
    pub username: String,
}

/// Create the first Admin. The caller has already applied the migrations.
pub async fn run(
    pool: &PgPool,
    username: &str,
    password: &str,
) -> Result<BootstrapOutcome, BootstrapError> {
    let username = username.trim();
    if username.is_empty() {
        return Err(BootstrapError::Validation("Enter a username.".into()));
    }
    validate_password(password).map_err(BootstrapError::Validation)?;
    if username.len() > 100 {
        return Err(BootstrapError::Validation(
            "Use 100 characters or fewer for the username.".into(),
        ));
    }

    // Both counts are read inside the transaction so a concurrent run cannot slip
    // between the check and the insert. The unique index on org.code and on
    // app_user.username back this up, but a clear refusal beats a constraint error.
    let mut tx = pool.begin().await?;
    let org_count: i64 = db::query_scalar("SELECT count(*) FROM org")
        .fetch_one(&mut *tx)
        .await?;
    if org_count != 0 {
        return Err(BootstrapError::OrgExists { count: org_count });
        // The transaction is rolled back on drop: nothing has been written.
    }
    let user_count: i64 = db::query_scalar("SELECT count(*) FROM app_user")
        .fetch_one(&mut *tx)
        .await?;
    if user_count != 0 {
        return Err(BootstrapError::UsersExist { count: user_count });
    }

    // PBKDF2 is deliberately slow. Hash before any lock is held.
    let password_hash = security::hash_password(password, security::DEFAULT_ITERATIONS);

    let org_id: i64 = db::query_scalar("INSERT INTO org (code, name) VALUES ($1, $2) RETURNING id")
        .bind(ORG_CODE)
        .bind(ORG_NAME)
        .fetch_one(&mut *tx)
        .await?;

    let user_id: i64 = db::query_scalar(
        "INSERT INTO app_user
             (org_id, username, display_name, role, password_hash, is_active)
         VALUES ($1, $2, $3, $4, $5, TRUE)
         RETURNING id",
    )
    .bind(org_id)
    .bind(username)
    .bind(username)
    .bind(AppRole::Admin.as_str())
    .bind(&password_hash)
    .fetch_one(&mut *tx)
    .await?;

    // No actor: the account being created IS the first actor. The audit fact still
    // records who was created, which is what a reviewer needs.
    crate::audit::record(
        &mut tx,
        crate::audit::AuditRecord {
            org_id,
            project_id: None,
            operation_id: None,
            entity: "app_user",
            entity_id: Some(&user_id.to_string()),
            action: "create",
            before: None,
            after: Some(serde_json::json!({
                "orgId": org_id,
                "username": username,
                "displayName": username,
                "role": AppRole::Admin.as_str(),
                "isActive": true,
            })),
            diff: serde_json::json!({}),
            actor_id: None,
        },
    )
    .await
    .map_err(|error| BootstrapError::Validation(error.message))?;

    tx.commit().await?;
    Ok(BootstrapOutcome {
        org_id,
        user_id,
        username: username.to_string(),
    })
}

/// Read `--bootstrap-admin <username>` out of the raw arguments. Returns `None`
/// when the flag is absent, `Some(Err)` when it is present but malformed, and
/// `Some(Ok(name))` when a username follows it.
pub fn username_from_args(args: &[String]) -> Option<Result<String, BootstrapError>> {
    // The flag and its value are two separate arguments, so the scan is an
    // enumerate and not a pair iterator: `--bootstrap-admin admin` has the
    // name in the NEXT slot, and a flag with no name is a mistake worth
    // naming rather than ignoring.
    for (index, arg) in args.iter().enumerate() {
        if arg != "--bootstrap-admin" {
            continue;
        }
        return Some(match args.get(index + 1) {
            Some(name) if !name.starts_with("--") => Ok(name.clone()),
            _ => Err(BootstrapError::Validation(
                "--bootstrap-admin needs a username: --bootstrap-admin <name>".into(),
            )),
        });
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_flag_is_absent() {
        let args = ["wms-server".to_string()];
        assert!(username_from_args(&args).is_none());
    }

    #[test]
    fn the_flag_reads_its_username() {
        let args = [
            "wms-server".to_string(),
            "--bootstrap-admin".to_string(),
            "admin".to_string(),
        ];
        assert_eq!(username_from_args(&args).unwrap().unwrap(), "admin");
    }

    #[test]
    fn a_flag_without_a_username_is_an_error_not_a_silent_run() {
        let args = ["wms-server".to_string(), "--bootstrap-admin".to_string()];
        assert!(username_from_args(&args).unwrap().is_err());
        let args = [
            "wms-server".to_string(),
            "--bootstrap-admin".to_string(),
            "--migrate".to_string(),
        ];
        assert!(username_from_args(&args).unwrap().is_err());
    }
}
