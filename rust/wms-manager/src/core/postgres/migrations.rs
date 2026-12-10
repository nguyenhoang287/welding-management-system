use sqlx_core::connection::Connection;
use sqlx_core::row::Row;

use super::super::{Error, MIGRATION_LOCK_KEY, Result, checksum_hex};
use super::{MIGRATION_ADVISORY_KEY, PgAdminStore};

const ENSURE_LEDGER_SQL: &str = "CREATE TABLE IF NOT EXISTS admin_schema_migration (
    id         TEXT PRIMARY KEY,
    applied_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    checksum   TEXT NOT NULL
);";

/// The shared `db/migrations-admin` folder, embedded at compile time.
pub(super) struct PgMigrationFile {
    pub(super) id: &'static str,
    pub(super) sql: &'static str,
}

pub(super) const MIGRATION_0001_ADMIN_SQL: &str =
    include_str!("../../../../../db/migrations-admin/0001_admin.sql");
pub(super) const MIGRATION_0002_MANAGER_BACKUP_HISTORY_SQL: &str =
    include_str!("../../../../../db/migrations-admin/0002_manager_backup_history.sql");

pub(super) const PG_MIGRATION_FILES: &[PgMigrationFile] = &[
    PgMigrationFile {
        id: "0001_admin",
        sql: MIGRATION_0001_ADMIN_SQL,
    },
    PgMigrationFile {
        id: "0002_manager_backup_history",
        sql: MIGRATION_0002_MANAGER_BACKUP_HISTORY_SQL,
    },
];

#[allow(clippy::explicit_auto_deref)]
impl PgAdminStore {
    pub(crate) fn migrate(&self) -> Result<Vec<String>> {
        let mut connection = self.lock();
        self.ensure_connected(&mut connection)?;
        self.block_on(async {
            let mut tx = connection.begin().await?;
            // Serialize two manager processes migrating at once (two boots, a
            // UI and a CLI racing): the transaction-scoped advisory lock is
            // held until commit and needs no table row to exist. The .NET
            // panel takes no advisory lock — for that pair, the ledger INSERT
            // below with ON CONFLICT DO NOTHING is the safety net, and every
            // DDL file is idempotent so a re-run is harmless.
            sqlx_core::query::query("SELECT pg_advisory_xact_lock($1)")
                .bind(MIGRATION_ADVISORY_KEY)
                .fetch_one(&mut *tx)
                .await?;
            sqlx_core::raw_sql::raw_sql(ENSURE_LEDGER_SQL)
                .execute(&mut *tx)
                .await?;
            let mut recorded: Vec<(String, String)> = Vec::new();
            let rows = sqlx_core::query::query(
                "SELECT id, checksum FROM admin_schema_migration ORDER BY id",
            )
            .fetch_all(&mut *tx)
            .await?;
            for row in &rows {
                recorded.push((row.try_get(0)?, row.try_get(1)?));
            }
            let mut applied = Vec::new();
            for migration in PG_MIGRATION_FILES {
                if let Some((_, checksum)) = recorded.iter().find(|(id, _)| id == migration.id) {
                    if !checksum.eq_ignore_ascii_case(&checksum_hex(migration.sql)) {
                        return Err(Error::Message(format!(
                            "Migration '{}' has changed after it was applied; add a new migration.",
                            migration.id
                        )));
                    }
                    continue;
                }
                // The file may hold many statements (the panel's 0001 creates a
                // dozen tables), so it runs through the simple-query protocol.
                // Same bytes as the panel embeds — the ledger checksum matches
                // whichever of the two processes applied the file first.
                sqlx_core::raw_sql::raw_sql(migration.sql)
                    .execute(&mut *tx)
                    .await?;
                // ON CONFLICT: a concurrent process may have committed this
                // ledger row between our DDL and our INSERT; skip instead of
                // failing, and only report the file as applied when WE
                // inserted it.
                let inserted = sqlx_core::query::query(
                    "INSERT INTO admin_schema_migration(id, applied_at, checksum)
                     VALUES ($1, now(), $2) ON CONFLICT (id) DO NOTHING RETURNING id",
                )
                .bind(migration.id)
                .bind(checksum_hex(migration.sql))
                .fetch_optional(&mut *tx)
                .await?;
                if inserted.is_some() {
                    applied.push(migration.id.to_string());
                }
            }
            // The manager migration lock mirrors the SQLite backend: first
            // writer owns it, a second manager process on the same database
            // refuses instead of racing the first one's schema work.
            sqlx_core::query::query(
                "INSERT INTO admin_state(key, value) VALUES ($1, $2::jsonb)
                 ON CONFLICT(key) DO NOTHING",
            )
            .bind(MIGRATION_LOCK_KEY)
            .bind("{\"owner\":\"wms-manager\"}")
            .execute(&mut *tx)
            .await?;
            let owner =
                sqlx_core::query::query("SELECT value->>'owner' FROM admin_state WHERE key = $1")
                    .bind(MIGRATION_LOCK_KEY)
                    .fetch_optional(&mut *tx)
                    .await?
                    .map(|row| row.try_get::<Option<String>, _>(0))
                    .transpose()?
                    .flatten();
            if owner.as_deref() != Some("wms-manager") {
                return Err(Error::Message(
                    "The manager migration lock belongs to another process.".into(),
                ));
            }
            tx.commit().await?;
            Ok::<_, Error>(applied)
        })
    }
}
