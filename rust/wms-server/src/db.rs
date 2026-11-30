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

/// Opens a pool. `max_connections` is small on purpose: this server serves a workshop
/// LAN, and a pool big enough for a web farm would sit on connections PostgreSQL has
/// to keep alive for nothing.
pub async fn connect(database_url: &str) -> Result<PgPool, Error> {
    PgPoolOptions::new()
        .max_connections(10)
        .acquire_timeout(std::time::Duration::from_secs(10))
        .connect(database_url)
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
}
