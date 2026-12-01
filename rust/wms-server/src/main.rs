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
                std::process::exit(3);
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

    let state = AppState::new(pool, config);
    let app = routes::router(state);

    let listener = tokio::net::TcpListener::bind(address).await?;
    tracing::info!("listening on http://{address}");
    axum::serve(listener, app).await?;
    Ok(())
}
