//! The Rust server binary.
//!
//! <para>Three startup steps, in this order and for a reason: read the
//! configuration (a missing connection string is a refusal, never a guess), apply the
//! migrations (the schema must exist before a request arrives), then bind. A server
//! that binds first and migrates in the background answers requests against a schema
//! that may not be there yet.</para>
//!
//! <para>`--migrate` applies the migrations and exits, so a deployment can run the
//! schema step on its own — and so the dev workflow matches `dotnet run -- --migrate`
//! on the other server.</para>

use std::future::IntoFuture;
use std::net::SocketAddr;
use std::time::Duration;

use wms_server::{AppState, bootstrap, config::Config, db, migrations, routes};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "wms_server=info,tower_http=info".into()),
        )
        .init();

    // Read the raw argv once: --migrate is a switch, --bootstrap-admin carries a
    // value, and both are decided before the config is even parsed so a malformed
    // invocation fails without touching the database.
    let raw_args: Vec<String> = std::env::args().collect();
    let migrate_only = raw_args.iter().any(|arg| arg == "--migrate");
    let bootstrap_admin = match bootstrap::username_from_args(&raw_args) {
        Some(Ok(username)) => Some(username),
        Some(Err(error)) => {
            eprintln!("{error}");
            std::process::exit(2);
        }
        None => None,
    };

    let config = match Config::from_env() {
        Ok(config) => config,
        Err(error) => {
            // Loudly, and with the example in the message: this is the failure that
            // otherwise reads as "the server starts but every request fails".
            eprintln!("{error}");
            std::process::exit(2);
        }
    };
    if config.looks_like_the_stale_dev_port() {
        tracing::warn!(
            "the connection string names port 5432, which on the dev machine is a STALE copy; \
             the real cluster is on 5433"
        );
    }

    let timeouts = db::DbTimeouts::from_env();
    tracing::info!(
        statement_timeout_ms = timeouts.statement_timeout_ms,
        lock_timeout_ms = timeouts.lock_timeout_ms,
        idle_in_transaction_timeout_ms = timeouts.idle_in_transaction_timeout_ms,
        "database guardrails"
    );
    let pool = db::connect_with_timeouts(&config.database_url, timeouts).await?;

    let loaded = migrations::load_from_dir(std::path::Path::new(&config.migrations_dir))?;
    // A wrong working directory used to look healthy: zero files loaded, an empty
    // ledger, and "the schema is already up to date". Every later request then hit
    // missing tables, so refuse to boot on an empty folder instead.
    if loaded.is_empty() {
        return Err(format!(
            "no .sql migrations in {} — set WMS_MIGRATIONS_DIR to the folder beside the server executable",
            config.migrations_dir
        )
        .into());
    }
    tracing::info!(
        dir = %config.migrations_dir,
        count = loaded.len(),
        "loaded migrations"
    );
    let applied = migrations::apply(&pool, &loaded).await?;
    if applied.is_empty() {
        tracing::info!("the schema is already up to date");
    } else {
        tracing::info!(count = applied.len(), ids = ?applied, "applied migrations");
    }

    // The bootstrap is a one-shot command like --migrate: it never binds. The
    // migrations above have run, so the tables it writes exist on a fresh install.
    let bootstrap_requested = bootstrap_admin.is_some();
    if let Some(username) = bootstrap_admin {
        let password = match std::env::var("WMS_BOOTSTRAP_PASSWORD") {
            Ok(value) if !value.trim().is_empty() => value,
            _ => {
                eprintln!("{}", bootstrap::BootstrapError::MissingPassword);
                std::process::exit(2);
            }
        };
        match bootstrap::run(&pool, &username, &password).await {
            Ok(outcome) => tracing::info!(
                username = %outcome.username,
                user_id = outcome.user_id,
                org_id = outcome.org_id,
                "--bootstrap-admin: first Admin created"
            ),
            Err(error) => {
                eprintln!("{error}");
                let already_initialized = matches!(
                    error,
                    bootstrap::BootstrapError::OrgExists { .. }
                        | bootstrap::BootstrapError::UsersExist { .. }
                ) && db::query_scalar::<_, bool>(
                    "SELECT EXISTS (SELECT 1 FROM app_user WHERE role = 'Admin' AND is_active)",
                )
                .fetch_one(&pool)
                .await?;
                // The PowerShell launcher treats exactly 3 as a safe no-op.
                std::process::exit(if already_initialized { 3 } else { 1 });
            }
        }
    }

    if migrate_only || bootstrap_requested {
        tracing::info!("--migrate/--bootstrap-admin: done, not binding");
        return Ok(());
    }

    let address: SocketAddr = config.bind.parse().map_err(|error| {
        format!(
            "WMS_BIND '{}' is not a socket address: {error}",
            config.bind
        )
    })?;

    // The idempotency ledger keeps a completed answer for 24 hours (contract
    // §1.7). Prune it on a timer; without this the table only ever grows.
    wms_server::idempotency::spawn_prune_task(pool.clone());

    let state = AppState::new(pool.clone(), config);
    let app = routes::router(state.clone());

    let listener = tokio::net::TcpListener::bind(address).await?;
    tracing::info!("listening on http://{address}");
    // The drain deadline starts when a shutdown is REQUESTED, not when the server
    // boots. Wrapping the whole serve future in `timeout` made every healthy
    // instance exit after ten seconds, which looked like a manager stop that
    // nobody sent.
    let drain_state = state.clone();
    let server = axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal(state))
        .into_future();
    tokio::pin!(server);
    tokio::select! {
        result = &mut server => result?,
        _ = async move {
            while !drain_state.is_shutting_down() {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            tokio::time::sleep(Duration::from_secs(10)).await;
        } => tracing::warn!("graceful shutdown exceeded 10 seconds; exiting"),
    }
    // Closing the pool waits for every checked-out connection to return, so a
    // stop leaves PostgreSQL with clean session ends instead of reset sockets.
    // Bound it too: a handler that outlived the drain must not turn the exit
    // into a second indefinite wait.
    if tokio::time::timeout(Duration::from_secs(5), pool.close())
        .await
        .is_err()
    {
        tracing::warn!("pool close exceeded 5 seconds; exiting");
    }
    tracing::info!("server stopped");
    Ok(())
}

/// Resolves when the operator asks the server to stop.
///
/// <para>Two sources, because the two deployments are different. A console run
/// gets Ctrl+C. The manager starts the server hidden, where a console event is
/// not available, so it writes an empty file named by `WMS_SHUTDOWN_FILE`; the
/// poll is deliberately small and only runs while the server is up.</para>
async fn shutdown_signal(state: AppState) {
    let shutdown_file = std::env::var_os("WMS_SHUTDOWN_FILE").map(std::path::PathBuf::from);
    let ctrl_c = async {
        match tokio::signal::ctrl_c().await {
            Ok(()) => {}
            Err(error) => {
                // A hidden process may have no console to register against.
                // Pending forever keeps that failure from looking like a
                // shutdown request; the file path still works.
                tracing::warn!(%error, "Ctrl+C listener unavailable; waiting for the manager signal");
                std::future::pending::<()>().await;
            }
        }
    };
    let file_signal = async {
        let Some(path) = shutdown_file else {
            std::future::pending::<()>().await;
            return;
        };
        loop {
            if tokio::fs::metadata(&path).await.is_ok() {
                tracing::info!(path = %path.display(), "shutdown file observed");
                return;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    };
    tokio::select! {
        _ = ctrl_c => tracing::info!("Ctrl+C received"),
        _ = file_signal => {}
    }
    state.begin_shutdown();
    tracing::info!("shutdown requested; draining in-flight requests");
}
