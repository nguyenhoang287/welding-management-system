//! The PostgreSQL backend: the admin panel's own tables plus the operating app's
//! workspace tables, sharing one PostgreSQL connection.

use std::future::Future;
use std::sync::{Mutex, MutexGuard};

use sqlx_core::connection::Connection;
use sqlx_postgres::{PgConnectOptions, PgConnection};

use super::{Error, Result};

mod accounts;
mod admins;
mod auth;
mod helpers;
mod members;
mod migrations;
mod ops;
mod roles;
#[cfg(test)]
pub(crate) mod tests;
#[cfg(test)]
mod workspace_tests;

/// Advisory-lock keys for `pg_advisory_xact_lock`, fixed numbers chosen once.
const MIGRATION_ADVISORY_KEY: i64 = 0x574D_5347_0000_0001; // "WMSG" 0001
const SETUP_ADVISORY_KEY: i64 = 0x574D_5347_0000_0002; // "WMSG" 0002
const ADMIN_UPDATE_ADVISORY_KEY: i64 = 0x574D_5347_0000_0003; // "WMSG" 0003

pub(crate) struct PgAdminStore {
    /// Tokio may run blocking resources (DNS and file I/O) on its blocking pool.
    /// Dropping the runtime from inside one of those tasks panics, so the last
    /// store is closed on a dedicated thread outside every runtime context.
    runtime: Mutex<Option<tokio::runtime::Runtime>>,
    connection: Mutex<PgConnection>,
    /// Kept verbatim for reconnection after PostgreSQL restarts (the panel
    /// itself can stop and start the service this connection points at).
    url: String,
}

/// Establish one connection on the given runtime from ANY sync context.
///
/// <para>Mirrors [`PgAdminStore::block_on`]'s context rules: inside a
/// multi-thread runtime the worker thread is handed back first, plain threads
/// block directly, and a current-thread async context cannot legally block —
/// that case is an error, never a panic.</para>
fn drive_connection(
    runtime: &tokio::runtime::Runtime,
    options: &PgConnectOptions,
) -> Result<PgConnection> {
    let connect = || {
        runtime
            .block_on(PgConnection::connect_with(options))
            .map_err(|error| Error::Message(format!("Could not connect to PostgreSQL: {error}")))
    };
    match tokio::runtime::Handle::try_current() {
        Ok(handle) if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
            tokio::task::block_in_place(connect)
        }
        Ok(_) => Err(Error::Message(
            "The admin store was created from inside a current-thread async context; \
             call connect_postgres from tokio::task::spawn_blocking or a plain thread."
                .into(),
        )),
        Err(_) => connect(),
    }
}

// sqlx implements `Executor` for the connection and transaction, not their
// MutexGuard wrappers. Explicitly dereferencing those wrappers is intentional.
#[allow(clippy::explicit_auto_deref)]
impl PgAdminStore {
    pub(crate) fn connect(url: &str) -> Result<Self> {
        let normalized = url.trim();
        if normalized.is_empty() {
            return Err(Error::Message("The PostgreSQL URL is empty.".into()));
        }
        // Resolve and validate the URL before touching the network so a
        // malformed connection string fails here, not on the first UI click.
        let options = postgres_options(normalized)?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let connection = drive_connection(&runtime, &options)?;
        Ok(Self {
            runtime: Mutex::new(Some(runtime)),
            connection: Mutex::new(connection),
            url: normalized.to_string(),
        })
    }

    fn runtime(&self) -> Result<MutexGuard<'_, Option<tokio::runtime::Runtime>>> {
        let guard = self
            .runtime
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.is_none() {
            return Err(Error::Message("The admin database is closed.".into()));
        }
        Ok(guard)
    }

    fn lock(&self) -> MutexGuard<'_, PgConnection> {
        self.connection
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Drive an async sqlx operation to completion on the store's runtime.
    ///
    /// <para>If the caller happens to sit inside another MULTI-thread Tokio
    /// runtime (the CLI's `#[tokio::main]`), parking its worker thread is
    /// forbidden — `block_in_place` hands the thread back first. Inside a
    /// current-thread runtime's async context there is no legal way to block,
    /// so instead of Tokio's panic the operation fails with a message saying
    /// where to run it (`spawn_blocking`, as the UI already does). Plain
    /// threads — the CLI subcommands and tests — block directly.</para>
    fn block_on<F, T>(&self, future: F) -> Result<T>
    where
        F: Future<Output = Result<T>>,
    {
        let runtime = self.runtime()?;
        let runtime = runtime.as_ref().expect("runtime() refuses a closed store");
        match tokio::runtime::Handle::try_current() {
            Ok(handle) if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
                tokio::task::block_in_place(|| runtime.block_on(future))
            }
            Ok(_) => Err(Error::Message(
                "The admin store was used from inside a current-thread async context; \
                 call it from tokio::task::spawn_blocking or a plain thread."
                    .into(),
            )),
            Err(_) => runtime.block_on(future),
        }
    }

    fn connect_connection(&self) -> Result<PgConnection> {
        let options = postgres_options(&self.url)?;
        let runtime = self.runtime()?;
        let runtime = runtime.as_ref().expect("runtime() refuses a closed store");
        drive_connection(runtime, &options)
    }

    /// Re-establish the connection when PostgreSQL has gone away.
    ///
    /// <para>`PgConnection` exposes no public `is_closed`; `ping()` is the
    /// supported health check. The extra round trip per call is the price for
    /// the manager surviving a PostgreSQL restart that the admin panel itself
    /// can trigger, instead of bricking every following action. A failed
    /// reconnect leaves the (dead) connection in place, so the next call
    /// simply retries instead of caching a half-built failure.</para>
    fn ensure_connected(&self, connection: &mut MutexGuard<'_, PgConnection>) -> Result<()> {
        let healthy = self.block_on(async { Ok::<_, Error>((**connection).ping().await?) });
        if healthy.is_err() {
            **connection = self.connect_connection()?;
        }
        Ok(())
    }
}

#[allow(clippy::explicit_auto_deref)]
impl Drop for PgAdminStore {
    fn drop(&mut self) {
        // DNS resolution can finish on Tokio's blocking pool after the caller's
        // future has returned. Destroying the runtime there is forbidden, so the
        // final close happens on a detached plain thread instead.
        let runtime = self
            .runtime
            .get_mut()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        if let Some(runtime) = runtime {
            std::thread::spawn(move || drop(runtime));
        }
    }
}

/// Accepts the sqlx form (`postgres://…`) or the .NET/Npgsql
/// `Host=…;Port=…;Database=…;Username=…;Password=…` form this repository uses
/// everywhere else (`WMS_TEST_CONNECTION`, the panel's appsettings), so one
/// variable drives both the .NET tests and this manager's tests.
pub(crate) fn postgres_options(url: &str) -> Result<PgConnectOptions> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return Err(Error::Message("The PostgreSQL URL is empty.".into()));
    }
    if trimmed.starts_with("postgres://") || trimmed.starts_with("postgresql://") {
        return trimmed.parse::<PgConnectOptions>().map_err(|error| {
            Error::Message(format!("Could not parse the PostgreSQL URL: {error}"))
        });
    }
    let parsed = parse_dotnet_connection_string(trimmed)?;
    let mut options = PgConnectOptions::new()
        .host(&parsed.host)
        .port(parsed.port)
        .database(&parsed.database)
        .username(&parsed.username);
    if let Some(ref password) = parsed.password {
        options = options.password(password);
    }
    Ok(options)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DotNetConnectionString {
    pub host: String,
    pub port: u16,
    pub database: String,
    pub username: String,
    pub password: Option<String>,
}

pub(crate) fn parse_dotnet_connection_string(input: &str) -> Result<DotNetConnectionString> {
    let mut host = None;
    let mut port = 5432u16;
    let mut database = None;
    let mut username = None;
    let mut password = None;
    for segment in input.split(';') {
        let segment = segment.trim();
        if segment.is_empty() {
            continue;
        }
        let Some((key, value)) = segment.split_once('=') else {
            return Err(Error::Message(format!(
                "Malformed PostgreSQL connection string segment: {segment:?}"
            )));
        };
        match key.trim().to_ascii_lowercase().as_str() {
            "host" | "server" => host = Some(value.trim().to_string()),
            "port" => {
                port = value.trim().parse().map_err(|_| {
                    Error::Message(format!("PostgreSQL port is not a number: {value:?}"))
                })?;
            }
            "database" => database = Some(value.trim().to_string()),
            "username" | "user id" | "user" | "uid" => username = Some(value.trim().to_string()),
            "password" | "pwd" => password = Some(value.trim().to_string()),
            // Unknown keys (Pooling, Timeout, SSL Mode, ...) are tolerated —
            // the same connection strings must keep working as .NET's.
            _ => {}
        }
    }
    Ok(DotNetConnectionString {
        host: host
            .ok_or_else(|| Error::Message("PostgreSQL connection string lacks Host.".into()))?,
        port,
        database: database
            .ok_or_else(|| Error::Message("PostgreSQL connection string lacks Database.".into()))?,
        username: username
            .ok_or_else(|| Error::Message("PostgreSQL connection string lacks Username.".into()))?,
        password,
    })
}
