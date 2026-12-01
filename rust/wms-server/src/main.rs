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

use std::net::SocketAddr;

use wms_server::{AppState, config::Config, db, migrations, routes};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "wms_server=info,tower_http=info".into()),
        )
        .init();

    let migrate_only = std::env::args().any(|arg| arg == "--migrate");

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

    let pool = db::connect(&config.database_url).await?;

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

    if migrate_only {
        tracing::info!("--migrate: done, not binding");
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

    let state = AppState::new(pool, config);
    let app = routes::router(state);

    let listener = tokio::net::TcpListener::bind(address).await?;
    tracing::info!("listening on http://{address}");
    axum::serve(listener, app).await?;
    Ok(())
}
