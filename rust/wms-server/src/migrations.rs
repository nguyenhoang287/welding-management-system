//! The migration runner, compatible with the .NET one.
//!
//! <para>Compatibility is the whole point. Both servers point at the same
//! PostgreSQL database during the strangler period, so they share ONE ledger
//! (`schema_migration`) and ONE checksum format (SHA-256, upper-case hex of the
//! file's UTF-8 bytes). If Rust wrote lower-case hex or a different table, the .NET
//! server would read "never applied" and re-run every migration — the exact
//! failure the ledger exists to prevent.</para>
//!
//! <para>Two rules are enforced before anything touches the database, both ported
//! from `MigrationFile`: an id must start with a number (so string order is run
//! order), and the file must not contain its own `BEGIN;`/`COMMIT;` — the runner
//! already wraps each migration in one transaction, and a keyword inside the file
//! would end it early, leaving the schema applied and the ledger row missing.</para>

use std::path::{Path, PathBuf};

use crate::db::PgPool;
use sha2::{Digest, Sha256};

/// The ledger table. Created by the runner itself, not by a migration: it has to be
/// readable before the first migration can be chosen.
pub const LEDGER_TABLE: &str = "schema_migration";

/// One migration file on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Migration {
    /// The file stem, e.g. `0018_qc_link_null_safe_guard`.
    pub id: String,
    pub sql: String,
    /// Upper-case SHA-256 hex of the file's UTF-8 bytes — the same value `Convert
    /// .ToHexString(SHA256.HashData(...))` produces on the .NET side.
    pub checksum: String,
}

impl Migration {
    pub fn from_sql(id: impl Into<String>, sql: impl Into<String>) -> Self {
        let sql = sql.into();
        let checksum = checksum_of(&sql);
        Self {
            id: id.into(),
            sql,
            checksum,
        }
    }
}

/// Upper-case hex on purpose: the .NET runner writes and compares with
/// `Convert.ToHexString`, and a lower-case value here would be a mismatch that
/// reads as "the file changed after it ran".
pub fn checksum_of(sql: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(sql.as_bytes());
    hex::encode_upper(hasher.finalize())
}

#[derive(Debug, thiserror::Error)]
pub enum MigrationError {
    #[error("{0}")]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Database(#[from] crate::db::Error),
    #[error("migration '{id}' breaks the file rules: {reason}")]
    Invalid { id: String, reason: String },
    #[error(
        "migration '{id}' was already applied but its file has changed \
         (recorded checksum {recorded}, file checksum {actual}). A migration that has run is a \
         historical record — write a new one instead."
    )]
    ChecksumChanged {
        id: String,
        recorded: String,
        actual: String,
    },
    #[error(
        "migration '{id}' already exists in the ledger but is missing from the release. Restore the original file before starting the server."
    )]
    MissingAppliedFile { id: String },
    #[error(
        "migration 0042 blocked: legacy records or NDT links still exist. Back up and reconcile \
         that data on an isolated copy before upgrading. No legacy data was dropped."
    )]
    LegacyDataPresent,
}

/// Reads every `*.sql` file in a directory, ordered by id.
pub fn load_from_dir(dir: &Path) -> Result<Vec<Migration>, MigrationError> {
    let mut paths: Vec<PathBuf> = std::fs::read_dir(dir)?
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .filter(|path| path.extension().is_some_and(|ext| ext == "sql"))
        .collect();
    // File names are zero-padded, so string order is run order.
    paths.sort();

    let mut migrations = Vec::with_capacity(paths.len());
    for path in paths {
        let id = path
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_default();
        ensure_ordered_id(&id)?;
        let sql = std::fs::read_to_string(&path)?;
        ensure_no_transaction_control(&id, &sql)?;
        migrations.push(Migration::from_sql(id, sql));
    }
    Ok(migrations)
}

/// The id must start with digits, so `0007_` sorts before `0010_`.
pub fn ensure_ordered_id(id: &str) -> Result<(), MigrationError> {
    let digits: String = id.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        return Err(MigrationError::Invalid {
            id: id.to_string(),
            reason: "a migration id must start with a number, e.g. '0002_add_itp_tables'".into(),
        });
    }
    Ok(())
}

/// A migration file must not carry its own transaction control.
pub fn ensure_no_transaction_control(id: &str, sql: &str) -> Result<(), MigrationError> {
    for line in sql.lines() {
        let trimmed = line.trim();
        // A `DO $$ ... $$` block may legitimately contain the words, so only a line
        // that is nothing but the keyword counts.
        if trimmed.eq_ignore_ascii_case("BEGIN;")
            || trimmed.eq_ignore_ascii_case("COMMIT;")
            || trimmed.eq_ignore_ascii_case("ROLLBACK;")
        {
            return Err(MigrationError::Invalid {
                id: id.to_string(),
                reason: format!(
                    "the file contains its own '{trimmed}'. The runner already wraps each migration \
                     in one transaction; a transaction keyword inside the file would end it early. \
                     Split the migration instead, or run it by hand with psql -1."
                ),
            });
        }
    }
    Ok(())
}

/// Applies every migration that has not run yet, returning the ids that ran.
///
/// <para>One transaction per migration, covering BOTH the DDL and its ledger row.
/// PostgreSQL DDL is transactional, so the wrap costs nothing and buys the one
/// property that matters: a crash between the DDL and the ledger write cannot leave
/// a schema the next boot re-applies.</para>
///
/// <para>A session-scoped advisory lock serialises two servers booting at once. Both
/// .NET and Rust use the same key, so a Rust boot and a .NET boot cannot race —
/// without it, both would read "not applied" and both would try to create the same
/// table.</para>
pub async fn apply(pool: &PgPool, migrations: &[Migration]) -> Result<Vec<String>, MigrationError> {
    let mut applied = Vec::new();

    // Arbitrary but stable, and shared with the .NET runner. The value itself does
    // not matter; that both sides use the SAME one does.
    const MIGRATION_LOCK: i64 = 0x574D_5300_0000_0001;

    let mut connection = pool.acquire().await?;
    crate::db::query(&format!(
        "CREATE TABLE IF NOT EXISTS {LEDGER_TABLE} (
             id         TEXT PRIMARY KEY,
             applied_at TIMESTAMPTZ NOT NULL DEFAULT now(),
             checksum   TEXT NOT NULL
         );"
    ))
    .execute(&mut *connection)
    .await?;
    crate::db::query("SELECT pg_advisory_lock($1)")
        .bind(MIGRATION_LOCK)
        .execute(&mut *connection)
        .await?;

    // Release even when a migration fails: a poisoned lock would make the next boot
    // hang instead of reporting the bad file.
    let result = apply_locked(pool, migrations, &mut applied).await;

    let _ = crate::db::query("SELECT pg_advisory_unlock($1)")
        .bind(MIGRATION_LOCK)
        .execute(&mut *connection)
        .await;

    result?;
    Ok(applied)
}

const DROP_LEGACY_MIGRATION: &str = "0042_drop_deprecated_tables";

// Run in the same transaction as 0042. The locks prevent a legacy writer
// from inserting rows after the check and before the unchanged DROP statements.
const LEGACY_DATA_PREFLIGHT: &str = "
    LOCK TABLE item, item_activity, weld_event, ndt_result, quality_event, punch_item
        IN ACCESS EXCLUSIVE MODE;
    SELECT EXISTS (SELECT 1 FROM item)
        OR EXISTS (SELECT 1 FROM item_activity)
        OR EXISTS (SELECT 1 FROM weld_event)
        OR EXISTS (SELECT 1 FROM ndt_result)
        OR EXISTS (SELECT 1 FROM quality_event)
        OR EXISTS (SELECT 1 FROM punch_item WHERE ndt_result_id IS NOT NULL);
";

async fn ensure_no_legacy_data(tx: &mut crate::db::PgConnection) -> Result<(), MigrationError> {
    // SQLx prepared statements accept one statement at a time.
    let (lock, probe) = LEGACY_DATA_PREFLIGHT
        .split_once(';')
        .expect("preflight contains a lock and a probe");
    crate::db::query(lock).execute(&mut *tx).await?;
    let has_legacy_data: bool = crate::db::query_scalar(probe).fetch_one(tx).await?;
    if has_legacy_data {
        return Err(MigrationError::LegacyDataPresent);
    }
    Ok(())
}

async fn apply_locked(
    pool: &PgPool,
    migrations: &[Migration],
    applied: &mut Vec<String>,
) -> Result<(), MigrationError> {
    let available: Vec<&str> = migrations
        .iter()
        .map(|migration| migration.id.as_str())
        .collect();
    let missing: Option<String> = crate::db::query_scalar(&format!(
        "SELECT id FROM {LEDGER_TABLE} WHERE NOT (id = ANY($1::text[])) ORDER BY id LIMIT 1"
    ))
    .bind(&available)
    .fetch_optional(pool)
    .await?;
    if let Some(id) = missing {
        return Err(MigrationError::MissingAppliedFile { id });
    }

    for migration in migrations {
        let existing: Option<String> = crate::db::query_scalar(&format!(
            "SELECT checksum FROM {LEDGER_TABLE} WHERE id = $1"
        ))
        .bind(&migration.id)
        .fetch_optional(pool)
        .await?;

        if let Some(recorded) = existing {
            if !recorded.eq_ignore_ascii_case(&migration.checksum) {
                return Err(MigrationError::ChecksumChanged {
                    id: migration.id.clone(),
                    recorded,
                    actual: migration.checksum.clone(),
                });
            }
            continue;
        }

        let mut tx = pool.begin().await?;
        if migration.id == DROP_LEGACY_MIGRATION {
            ensure_no_legacy_data(&mut tx).await?;
        }
        crate::db::raw_sql(&migration.sql).execute(&mut *tx).await?;
        crate::db::query(&format!(
            "INSERT INTO {LEDGER_TABLE} (id, applied_at, checksum) VALUES ($1, now(), $2)"
        ))
        .bind(&migration.id)
        .bind(&migration.checksum)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;

        tracing::info!(migration = %migration.id, "applied a migration");
        applied.push(migration.id.clone());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_checksum_matches_the_net_runner() {
        // The exact value is not the point — that it is UPPER-CASE hex of the UTF-8
        // bytes is. A lower-case value would make the .NET server read "the file
        // changed" on every boot, and the difference is invisible in a diff.
        let checksum = checksum_of("SELECT 1;");
        assert_eq!(checksum, checksum.to_uppercase());
        assert_eq!(checksum.len(), 64);
        // Same input, same answer: the ledger compares saved values.
        assert_eq!(checksum, checksum_of("SELECT 1;"));
        assert_ne!(checksum, checksum_of("SELECT  1;"));
    }

    #[test]
    fn an_id_must_sort_by_number() {
        assert!(ensure_ordered_id("0002_auth").is_ok());
        assert!(ensure_ordered_id("0018_qc_link_null_safe_guard").is_ok());
        assert!(ensure_ordered_id("auth").is_err());
        assert!(ensure_ordered_id("_0002").is_err());
    }

    #[test]
    fn a_migration_may_not_open_its_own_transaction() {
        // The runner wraps each file; a COMMIT inside would end that transaction and
        // leave the schema applied with no ledger row.
        let error = ensure_no_transaction_control("0001", "CREATE TABLE t (a int);\nCOMMIT;\n")
            .expect_err("a bare COMMIT must be refused");
        assert!(error.to_string().contains("COMMIT"));
    }

    #[test]
    fn a_dollar_quoted_block_may_contain_the_words() {
        // A trigger body legitimately says BEGIN/END; only a line that is nothing but
        // the keyword counts.
        let sql = "CREATE FUNCTION f() RETURNS trigger AS $$\nBEGIN\n  RETURN NEW;\nEND;\n$$ LANGUAGE plpgsql;";
        assert!(ensure_no_transaction_control("0001", sql).is_ok());
    }

    #[test]
    fn files_are_ordered_by_id_not_by_directory_order() {
        let dir = std::env::temp_dir().join(format!("wms-migrations-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // Written out of order on purpose: a directory listing is not sorted.
        for (name, sql) in [
            ("0010_second.sql", "SELECT 10;"),
            ("0002_first.sql", "SELECT 2;"),
        ] {
            std::fs::write(dir.join(name), sql).unwrap();
        }
        let loaded = load_from_dir(&dir).expect("load");
        assert_eq!(
            loaded.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            vec!["0002_first", "0010_second"]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
