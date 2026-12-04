//! A thin PostgreSQL-only face over `sqlx-core` + `sqlx-postgres`.
//!
//! <para>Why not the `sqlx` facade: its type-mapping features (`chrono`, `uuid`,
//! `json`) are declared for EVERY backend, so enabling them pulls `sqlx-sqlite` in —
//! and `sqlx-sqlite` links the native `sqlite3` library, which collides with
//! `rusqlite` in this same workspace (the desktop's local store). Cargo refuses two
//! crates linking one native library, so the whole workspace would stop building. The
//! server never talks to SQLite, so the fix is to depend on the half it uses.</para>
//!
//! <para>This module exists so the rest of the server reads like ordinary sqlx code:
//! `db::PgPool`, `db::query`, `db::query_as`, `db::FromRow`. Nothing here adds
//! behaviour — it only renames, which is the point: a wrapper that decided something
//! would be a second place to look when a query misbehaves.</para>

pub use sqlx_core::acquire::Acquire;
pub use sqlx_core::connection::Connection;
pub use sqlx_core::error::DatabaseError;
pub use sqlx_core::error::Error;
pub use sqlx_core::executor::Executor;
pub use sqlx_core::from_row::FromRow;
pub use sqlx_core::pool::Pool;
pub use sqlx_core::row::Row;
pub use sqlx_core::transaction::Transaction;
// `query`/`query_as`/`query_scalar` are MODULES in sqlx-core, and the functions live
// inside them. Re-exported as functions so callers can write the sqlx they know.
pub use sqlx_core::query::query;
pub use sqlx_core::query_as::query_as;
pub use sqlx_core::query_scalar::query_scalar;
pub use sqlx_core::raw_sql::raw_sql;

pub use sqlx_postgres::{PgConnectOptions, PgConnection, PgPoolOptions, PgRow, Postgres};

/// The pool type every handler shares.
pub type PgPool = Pool<Postgres>;

/// Server-side limits that turn a stuck query into a failed request instead of a
/// connection held for ever. Ten connections is deliberate (a workshop LAN, not a
/// web farm); one query waiting on a lock must not take a tenth of the capacity with
/// it. A value of zero disables that limit, which is useful for a one-off migration
/// or a deliberately unbounded maintenance query.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DbTimeouts {
    pub statement_timeout_ms: u64,
    pub lock_timeout_ms: u64,
    pub idle_in_transaction_timeout_ms: u64,
}

impl Default for DbTimeouts {
    fn default() -> Self {
        Self {
            statement_timeout_ms: 60_000,
            lock_timeout_ms: 5_000,
            idle_in_transaction_timeout_ms: 60_000,
        }
    }
}

impl DbTimeouts {
    /// Read the three limits from the environment. A missing or unparseable value
    /// keeps the safe default; an explicit `0` is the only way to remove a limit.
    pub fn from_env() -> Self {
        Self {
            statement_timeout_ms: timeout_from_env("WMS_DB_STATEMENT_TIMEOUT_MS", 60_000),
            lock_timeout_ms: timeout_from_env("WMS_DB_LOCK_TIMEOUT_MS", 5_000),
            idle_in_transaction_timeout_ms: timeout_from_env(
                "WMS_DB_IDLE_IN_TRANSACTION_TIMEOUT_MS",
                60_000,
            ),
        }
    }

    /// The PostgreSQL startup options, in the form libpq expects. Zero means
    /// "leave the server default alone" rather than "set it to zero".
    fn options(self) -> Vec<(&'static str, String)> {
        let mut options = Vec::new();
        if self.statement_timeout_ms > 0 {
            options.push(("statement_timeout", self.statement_timeout_ms.to_string()));
        }
        if self.lock_timeout_ms > 0 {
            options.push(("lock_timeout", self.lock_timeout_ms.to_string()));
        }
        if self.idle_in_transaction_timeout_ms > 0 {
            options.push((
                "idle_in_transaction_session_timeout",
                self.idle_in_transaction_timeout_ms.to_string(),
            ));
        }
        options
    }
}

fn timeout_from_env(name: &str, default_ms: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .unwrap_or(default_ms)
}

/// Opens a pool. `max_connections` is small on purpose: this server serves a workshop
/// LAN, and a pool big enough for a web farm would sit on connections PostgreSQL has
/// to keep alive for nothing.
pub async fn connect(database_url: &str) -> Result<PgPool, Error> {
    connect_with_timeouts(database_url, DbTimeouts::from_env()).await
}

/// The same pool with explicit limits. Kept separate so a test (or a maintenance
/// command) can prove the timeout path without mutating process-wide environment
/// variables while other tests run in parallel.
pub async fn connect_with_timeouts(
    database_url: &str,
    timeouts: DbTimeouts,
) -> Result<PgPool, Error> {
    use std::str::FromStr;

    let mut options = PgConnectOptions::from_str(database_url)?;
    let startup = timeouts.options();
    if !startup.is_empty() {
        options = options.options(startup);
    }
    PgPoolOptions::new()
        .max_connections(10)
        .acquire_timeout(std::time::Duration::from_secs(10))
        .connect_with(options)
        .await
}

/// A pool that connects on first use, for routing and contract tests that must
/// prove a route exists without touching a real database.
pub fn connect_lazy(database_url: &str) -> Result<PgPool, Error> {
    PgPoolOptions::new()
        .max_connections(2)
        .connect_lazy(database_url)
}

/// Re-exported for the few places that spell the error type out.
pub use sqlx_core::Error as DbError;

#[cfg(test)]
mod tests {
    use super::*;

    /// The reason this module exists, asserted so a future "just use `sqlx`" change
    /// fails here instead of at the linker.
    #[test]
    fn the_server_does_not_depend_on_the_sqlite_backend() {
        let manifest = include_str!("../Cargo.toml");
        assert!(
            !manifest.contains("package = \"sqlx\""),
            "depending on the `sqlx` facade re-introduces sqlx-sqlite, which collides \
             with rusqlite's native sqlite3 link in this workspace"
        );
    }

    #[test]
    fn zero_disables_one_limit_without_disabling_the_others() {
        let timeouts = DbTimeouts {
            statement_timeout_ms: 0,
            lock_timeout_ms: 5_000,
            idle_in_transaction_timeout_ms: 0,
        };
        assert_eq!(
            timeouts.options(),
            vec![("lock_timeout", "5000".to_string())]
        );
    }

    #[test]
    fn the_defaults_are_bounded() {
        let defaults = DbTimeouts::default();
        assert!(defaults.statement_timeout_ms > 0);
        assert!(defaults.lock_timeout_ms > 0);
        assert!(defaults.idle_in_transaction_timeout_ms > 0);
        assert_eq!(defaults.options().len(), 3);
    }
}
