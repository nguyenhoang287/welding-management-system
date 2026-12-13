pub mod core;
pub mod error;
pub mod platform;
mod service;
mod ui;

use crate::error::{Error, Result};
pub use error::{Error as ManagerError, Result as ManagerResult};
use std::path::{Path, PathBuf};

use clap::{Args, Parser, Subcommand};
use core::{AdminDb, AuthenticatedSession, ProcessState, ServiceSnapshot, Session, SignInRequest};
use serde::Serialize;
use service::ManagerService;
use sha2::Digest;
use wms_core::manager::access;
use wms_core::manager::config::{ManagerConfig, default_data_dir, validate_config};
use wms_core::manager::{self as manager_rules};

#[derive(Debug, Parser)]
#[command(
    name = "wms-manager",
    version,
    about = "Independent WMS server manager"
)]
struct Cli {
    /// Data directory containing manager state and local logs.
    #[arg(long, global = true)]
    data_dir: Option<PathBuf>,
    /// PostgreSQL URL (`postgres://...` or `Host=...;Port=...`) for the shared
    /// `admin_*` and `app_*` tables. Reads `WMS_MANAGER_DATABASE_URL` when omitted.
    #[arg(long, global = true, env = "WMS_MANAGER_DATABASE_URL")]
    postgres_url: Option<String>,
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    Ui,
    Migrate,
    Setup(SetupArgs),
    Status,
    Start,
    Stop,
    Restart,
    Config(Box<ConfigArgs>),
    Service(ServiceArgs),
    Backup(BackupArgs),
    Backups,
    /// Re-hash a backup from history and compare it with the recorded SHA-256.
    Verify(VerifyArgs),
    Restore(RestoreArgs),
    Audit(AuditArgs),
    Admins(AdminArgs),
    Login(LoginArgs),
    Logout,
    Session,
}

#[derive(Debug, Args)]
struct SetupArgs {
    #[arg(long)]
    username: String,
    // Prefer the env var: an argv password is visible in the process list and
    // in shell history. `hide_env_values` keeps it out of `--help` output.
    #[arg(long, env = "WMS_MANAGER_PASSWORD", hide_env_values = true)]
    password: String,
    #[arg(long, default_value = "Administrator")]
    display_name: String,
}

#[derive(Debug, Args)]
struct ConfigArgs {
    #[arg(long)]
    show: bool,
    #[arg(long)]
    executable: Option<PathBuf>,
    #[arg(long)]
    api_url: Option<String>,
    #[arg(long)]
    working_directory: Option<PathBuf>,
    /// Extra server argument. Use `--extra-arg=--urls` so a leading dash is kept.
    #[arg(long, allow_hyphen_values = true)]
    extra_arg: Vec<String>,
    #[arg(long)]
    log_path: Option<PathBuf>,
    #[arg(long)]
    service_name: Option<String>,
    /// PostgreSQL host used by pg_dump/pg_restore/psql.
    #[arg(long)]
    db_host: Option<String>,
    #[arg(long)]
    db_port: Option<u16>,
    #[arg(long)]
    db_username: Option<String>,
    #[arg(long)]
    db_name: Option<String>,
    /// PGDATA of the cluster, e.g. `D:\pgdata-wms`. The backup guard refuses a
    /// target inside it, so leaving it empty means that guard cannot fire.
    #[arg(long)]
    pgdata: Option<PathBuf>,
    #[arg(long)]
    backup_directory: Option<PathBuf>,
    #[arg(long)]
    allow_production_backup: Option<bool>,
    #[arg(long)]
    health_timeout_ms: Option<u64>,
    #[arg(long)]
    bind_address: Option<String>,
    #[arg(long)]
    admin_port: Option<u16>,
}
impl ConfigArgs {
    fn has_changes(&self) -> bool {
        !self.show
            && (self.executable.is_some()
                || self.api_url.is_some()
                || self.working_directory.is_some()
                || !self.extra_arg.is_empty()
                || self.log_path.is_some()
                || self.service_name.is_some()
                || self.db_host.is_some()
                || self.db_port.is_some()
                || self.db_username.is_some()
                || self.db_name.is_some()
                || self.pgdata.is_some()
                || self.backup_directory.is_some()
                || self.allow_production_backup.is_some()
                || self.health_timeout_ms.is_some()
                || self.bind_address.is_some()
                || self.admin_port.is_some())
    }
}

#[derive(Debug, Args)]
struct ServiceArgs {
    #[command(subcommand)]
    action: ServiceAction,
}
#[derive(Debug, Subcommand)]
enum ServiceAction {
    Status,
    Start,
    Stop,
}

#[derive(Debug, Args)]
struct BackupArgs {
    #[arg(long, default_value = "wms_test")]
    database: String,
    #[arg(long)]
    confirm_production: bool,
}

#[derive(Debug, Args)]
struct VerifyArgs {
    /// Backup file recorded by this manager. Its hash is recomputed now.
    #[arg(long)]
    backup: PathBuf,
}

#[derive(Debug, Args)]
struct RestoreArgs {
    /// Backup file from this manager's history; SHA-256 is verified first.
    #[arg(long)]
    backup: PathBuf,
    /// Must be a wms_restore_* clone database. Production `wms` is refused.
    #[arg(long)]
    target_database: String,
}

#[derive(Debug, Args)]
struct AuditArgs {
    #[arg(long, default_value_t = 100)]
    limit: u32,
}

#[derive(Debug, Args)]
struct AdminArgs {
    #[command(subcommand)]
    action: AdminAction,
}
#[derive(Debug, Subcommand)]
enum AdminAction {
    List,
    Create {
        #[arg(long)]
        username: String,
        #[arg(long, env = "WMS_MANAGER_PASSWORD", hide_env_values = true)]
        password: String,
        #[arg(long)]
        display_name: Option<String>,
        #[arg(long)]
        superadmin: bool,
    },
    Update {
        #[arg(long)]
        id: i64,
        #[arg(long)]
        active: Option<bool>,
        #[arg(long)]
        superadmin: Option<bool>,
    },
    /// List the panel role catalogue with its keys and holder counts.
    Roles,
    /// Show one admin's role ids and direct permission keys.
    Grants {
        #[arg(long)]
        id: i64,
    },
    /// Replace one admin's grants. Unknown permission keys are ignored, as in
    /// the .NET panel: a stale row can never grant a key the code does not know.
    SetGrants {
        #[arg(long)]
        id: i64,
        #[arg(long)]
        role: Vec<i64>,
        #[arg(long)]
        permission: Vec<String>,
    },
}

#[derive(Debug, Args)]
struct LoginArgs {
    #[arg(long)]
    username: String,
    /// Read from the WMS_MANAGER_PASSWORD environment variable when omitted, so
    /// an interactive terminal never has to put the password in argv/history.
    #[arg(long, env = "WMS_MANAGER_PASSWORD")]
    password: Option<String>,
    #[arg(long)]
    remember: bool,
    /// Print the access token for a headless client. By default the CLI stores it
    /// in Windows Credential Manager, never in a plaintext session file.
    #[arg(long)]
    print_token: bool,
    /// Compatibility alias for older scripts; sessions always use Credential Manager.
    #[arg(long, hide = true)]
    #[allow(dead_code)]
    session_file: Option<PathBuf>,
}

#[derive(Debug, Serialize)]
struct StatusOutput {
    config: ManagerConfig,
    config_valid: bool,
    config_error: Option<String>,
    process: Option<ProcessState>,
    process_alive: bool,
    process_owned: bool,
    api_up: bool,
    api_latency_ms: Option<u128>,
    postgres: ServiceSnapshot,
    admin_count: i64,
    data_dir: PathBuf,
}

fn main() {
    // Keep the synchronous CLI and the nested PostgreSQL store outside an outer
    // async runtime. Dropping a Tokio runtime while an async context is still
    // entered panics on shutdown, which used to turn every successful CLI result
    // into exit code 101.
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .expect("build the manager runtime");
    let result = runtime.block_on(async move { run().await });
    drop(runtime);
    if let Err(error) = result {
        eprintln!("ERROR: {error}");
        std::process::exit(1);
    }
}

async fn run() -> core::Result<()> {
    let cli = Cli::parse();
    let data_dir = cli
        .data_dir
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(default_data_dir);
    let output = Output { json: cli.json };
    let database_url = cli.postgres_url.filter(|url| !url.trim().is_empty());
    match cli.command {
        Command::Ui => launch_ui(data_dir, database_url),
        Command::Migrate => {
            let mut db = open_admin_db(&data_dir, database_url.as_deref())?;
            let applied = db.migrate()?;
            output.success(
                "migrate",
                serde_json::json!({ "applied": applied, "adminCount": db.admin_count()? }),
            )
        }
        Command::Setup(args) => {
            let mut db = open_admin_db(&data_dir, database_url.as_deref())?;
            db.migrate()?;
            let id =
                db.create_first_superadmin(&args.username, &args.password, &args.display_name)?;
            output.success(
                "setup",
                serde_json::json!({ "id": id, "username": args.username.trim() }),
            )
        }
        Command::Status => {
            let db = open_admin_db(&data_dir, database_url.as_deref())?;
            let config = db.load_config()?;
            let state = db.process_state()?;
            let observation = core::process_observation(state.as_ref(), &config);
            let owned = matches!(
                core::start_decision(state.as_ref(), &config),
                manager_rules::StartDecision::AlreadyManaged(_)
            );
            let (api_up, api_latency_ms) = ManagerService::probe_health(&config).await;
            let config_error =
                validate_config(&config, core::postgres_data_directory(&config).as_deref())
                    .err()
                    .map(|error| error.to_string());
            // Resolve the service name while `config` is still ours: it moves
            // into the output document below.
            let postgres = core::service_status_with(&config.postgres.service_name);
            output.success(
                "status",
                serde_json::to_value(StatusOutput {
                    config_valid: config_error.is_none(),
                    config_error,
                    config,
                    process_alive: observation.alive,
                    process_owned: owned,
                    process: state,
                    api_up,
                    api_latency_ms,
                    // Follow the configured service, like `wms-manager service
                    // status` and the UI already do. Hard-coding 17 reported a
                    // different cluster whenever the operator configured 16.
                    postgres,
                    admin_count: db.admin_count()?,
                    data_dir,
                })?,
            )
        }
        Command::Start | Command::Stop | Command::Restart => {
            let session = load_session(&data_dir, database_url.as_deref())?;
            let mut db = open_admin_db(&data_dir, database_url.as_deref())?;
            db.migrate()?;
            let mut service = ManagerService::new(db, data_dir.clone(), session)?;
            let subcommand = match cli.command {
                Command::Start => service::CliServerCommand::Start,
                Command::Stop => service::CliServerCommand::Stop,
                Command::Restart => service::CliServerCommand::Restart,
                _ => unreachable!(),
            };
            let message = service::run_cli_command(&mut service, subcommand)?;
            output.success("server", serde_json::json!({ "message": message }))
        }
        Command::Config(args) => {
            let mut db = open_admin_db(&data_dir, database_url.as_deref())?;
            db.migrate()?;
            let mut config = db.load_config()?;
            let has_changes = args.has_changes();
            apply_config_arguments(&mut config, *args);
            if has_changes {
                let session = load_session(&data_dir, database_url.as_deref())?;
                db.save_config(&session, &config)?;
            }
            output.success("config", config)
        }
        Command::Service(args) => {
            let session = load_session(&data_dir, database_url.as_deref())?;
            let db = open_admin_db(&data_dir, database_url.as_deref())?;
            let config = db.load_config()?;
            match args.action {
                ServiceAction::Status => output.success(
                    "service",
                    core::service_status_with(&config.postgres.service_name),
                ),
                ServiceAction::Start | ServiceAction::Stop => {
                    db.ensure_permission(&session, access::SERVERS_CONTROL)?;
                    let command = if matches!(args.action, ServiceAction::Start) {
                        core::ServiceCommand::Start
                    } else {
                        core::ServiceCommand::Stop
                    };
                    let result =
                        platform::service_command_with(&config.postgres.service_name, command)?;
                    db.write_audit(
                        &session,
                        "service.control",
                        Some(&config.postgres.service_name),
                        Some(&result.message),
                    )?;
                    output.success("service", result)
                }
            }
        }
        Command::Backup(args) => {
            let session = load_session(&data_dir, database_url.as_deref())?;
            let mut db = open_admin_db(&data_dir, database_url.as_deref())?;
            db.migrate()?;
            let mut service = ManagerService::new(db, data_dir, session)?;
            let record = service.create_backup(&core::BackupOptions {
                database_name: args.database,
                production_confirmed: args.confirm_production,
            })?;
            output.success("backup", record)
        }
        Command::Restore(args) => {
            let session = load_session(&data_dir, database_url.as_deref())?;
            let mut db = open_admin_db(&data_dir, database_url.as_deref())?;
            db.migrate()?;
            let mut service = ManagerService::new(db, data_dir, session)?;
            let message = service.restore_to_clone(&args.target_database, &args.backup)?;
            output.success("restore", serde_json::json!({ "message": message }))
        }
        Command::Verify(args) => {
            let session = load_session(&data_dir, database_url.as_deref())?;
            let mut db = open_admin_db(&data_dir, database_url.as_deref())?;
            db.migrate()?;
            let service = ManagerService::new(db, data_dir, session)?;
            let matches = service.verify_backup(&args.backup)?;
            output.backup_verification(matches)
        }
        Command::Backups | Command::Audit(_) | Command::Admins(_) => {
            let session = load_session(&data_dir, database_url.as_deref())?;
            let mut db = open_admin_db(&data_dir, database_url.as_deref())?;
            db.migrate()?;
            match cli.command {
                Command::Backups => output.success("backups", db.backups(&session)?),
                Command::Audit(args) => output.success("audit", db.audit(&session, args.limit)?),
                Command::Admins(args) => match args.action {
                    AdminAction::List => output.success("admins", db.list_admins(&session)?),
                    AdminAction::Create {
                        username,
                        password,
                        display_name,
                        superadmin,
                    } => {
                        let id = db.create_admin(
                            &session,
                            &username,
                            &password,
                            &display_name.unwrap_or_else(|| username.clone()),
                            superadmin,
                        )?;
                        output.success("admin.create", serde_json::json!({ "id": id }))
                    }
                    AdminAction::Update {
                        id,
                        active,
                        superadmin,
                    } => {
                        let current = db
                            .list_admins(&session)?
                            .into_iter()
                            .find(|user| user.id == id)
                            .ok_or_else(|| core::Error::Message("Admin not found.".into()))?;
                        db.update_admin(
                            &session,
                            id,
                            &current.display_name,
                            active.unwrap_or(current.is_active),
                            superadmin.unwrap_or(current.is_superadmin),
                        )?;
                        output.success("admin.update", serde_json::json!({ "id": id }))
                    }
                    AdminAction::Roles => output.success("admin.roles", db.admin_roles(&session)?),
                    AdminAction::Grants { id } => {
                        output.success("admin.grants", db.admin_grants(&session, id)?)
                    }
                    AdminAction::SetGrants {
                        id,
                        role,
                        permission,
                    } => {
                        db.set_admin_grants(&session, id, &role, &permission)?;
                        output.success("admin.grants.set", serde_json::json!({ "id": id }))
                    }
                },
                _ => unreachable!(),
            }
        }
        Command::Login(args) => {
            let mut db = open_admin_db(&data_dir, database_url.as_deref())?;
            db.migrate()?;
            let authenticated = db.authenticate(&SignInRequest {
                username: args.username,
                password: args.password.ok_or_else(|| {
                    core::Error::Message(
                        "A password is required: use WMS_MANAGER_PASSWORD or --password.".into(),
                    )
                })?,
                remember: args.remember && !args.print_token,
            })?;
            write_session(&data_dir, &authenticated, database_url.as_deref())?;
            if args.print_token {
                println!("{}", authenticated.token);
                Ok(())
            } else {
                output.success("login", authenticated.session)
            }
        }
        Command::Logout => {
            let session = load_session(&data_dir, database_url.as_deref())?;
            let db = open_admin_db(&data_dir, database_url.as_deref())?;
            db.logout(&session)?;
            clear_session(&data_dir, database_url.as_deref())?;
            output.success("logout", serde_json::json!({ "id": session.id }))
        }
        Command::Session => {
            let session = load_session(&data_dir, database_url.as_deref())?;
            output.success("session", session)
        }
    }
}

fn apply_config_arguments(config: &mut ManagerConfig, args: ConfigArgs) {
    if let Some(value) = args.executable {
        config.server.executable = value;
    }
    if let Some(value) = args.api_url {
        config.server.api_url = value;
    }
    if let Some(value) = args.working_directory {
        config.server.working_directory = Some(value);
    }
    if !args.extra_arg.is_empty() {
        config.server.extra_args = args.extra_arg;
    }
    if let Some(value) = args.log_path {
        config.server.log_path = value;
    }
    if let Some(value) = args.service_name {
        config.postgres.service_name = value;
    }
    if let Some(value) = args.db_host {
        config.postgres.host = value;
    }
    if let Some(value) = args.db_port {
        config.postgres.port = value;
    }
    if let Some(value) = args.db_username {
        config.postgres.username = value;
    }
    if let Some(value) = args.db_name {
        config.postgres.database = value;
    }
    if let Some(value) = args.pgdata {
        config.postgres.data_directory = Some(value);
    }
    if let Some(value) = args.backup_directory {
        config.backup.directory = value;
    }
    if let Some(value) = args.allow_production_backup {
        config.backup.allow_production_backup = value;
    }
    if let Some(value) = args.health_timeout_ms {
        config.server.health_timeout_ms = value;
    }
    if let Some(value) = args.bind_address {
        config.security.bind_address = value;
    }
    if let Some(value) = args.admin_port {
        config.security.admin_port = value;
    }
}

struct Output {
    json: bool,
}
impl Output {
    fn backup_verification(&self, matches: bool) -> Result<()> {
        if matches {
            return self.success("verify", serde_json::json!({ "matches": true }));
        }
        let message = "Backup checksum does not match.";
        if self.json {
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "ok": false,
                    "action": "verify",
                    "data": {"matches": false},
                    "error": message
                }))?
            );
        }
        Err(message.into())
    }

    fn success<T: Serialize>(&self, action: &str, value: T) -> Result<()> {
        let value = serde_json::to_value(value)?;
        if self.json {
            println!(
                "{}",
                serde_json::to_string_pretty(
                    &serde_json::json!({ "ok": true, "action": action, "data": value })
                )?
            );
        } else {
            println!("{action}: OK\n{}", serde_json::to_string_pretty(&value)?);
        }
        Ok(())
    }
}

fn open_admin_db(data_dir: &Path, database_url: Option<&str>) -> core::Result<AdminDb> {
    AdminDb::open_for(data_dir, database_url)
}

#[derive(Debug, Serialize, serde::Deserialize)]
pub(crate) struct StoredSession {
    data_dir: PathBuf,
    session: Session,
    token: String,
}

const SESSION_CREDENTIAL_PREFIX: &str = "WMS.Manager.Session.";

/// The Credential Manager target is scoped to the selected PostgreSQL URL and
/// data directory so two manager installations on one Windows profile never
/// resume each other's session.
fn session_credential_target(data_dir: &Path, database_url: Option<&str>) -> String {
    let backend = database_url.unwrap_or("postgres");
    let identity = format!("{}\0{backend}", data_dir.to_string_lossy());
    let digest = sha2::Sha256::digest(identity.as_bytes());
    format!("{SESSION_CREDENTIAL_PREFIX}{}", hex::encode(digest))
}

fn clear_session(data_dir: &Path, database_url: Option<&str>) -> core::Result<()> {
    platform::delete_credential(&session_credential_target(data_dir, database_url))
}

pub(crate) fn session_storage_key(data_dir: &Path, database_url: Option<&str>) -> String {
    session_credential_target(data_dir, database_url)
}

fn write_session(
    data_dir: &Path,
    authenticated: &core::AuthenticatedSession,
    database_url: Option<&str>,
) -> core::Result<()> {
    let stored = StoredSession {
        data_dir: data_dir.to_path_buf(),
        session: authenticated.session.clone(),
        token: authenticated.token.clone(),
    };
    let payload = serde_json::to_vec(&stored)?;
    platform::write_credential(&session_credential_target(data_dir, database_url), &payload)
}

fn load_session(data_dir: &Path, database_url: Option<&str>) -> core::Result<Session> {
    let payload = platform::read_credential(&session_credential_target(data_dir, database_url))?;
    let stored: StoredSession = serde_json::from_slice(&payload)?;
    if stored.data_dir != *data_dir {
        return Err(core::Error::Message(
            "Session belongs to another manager data directory.".into(),
        ));
    }
    match open_admin_db(data_dir, database_url)?.resume_session(stored.session.id, &stored.token) {
        Ok(session) => Ok(session),
        Err(core::Error::SessionInvalid) => {
            // An expired, revoked or disabled account must not leave a credential
            // behind that makes every later launch fail in the same way.
            clear_session(data_dir, database_url)?;
            Err(core::Error::Message(
                "The remembered session has expired or was revoked; sign in again.".into(),
            ))
        }
        // A database outage must NOT erase a perfectly valid remembered session.
        Err(error) => Err(error),
    }
}

pub(crate) fn resume_ui_session(
    db: AdminDb,
    data_dir: &Path,
    credential_target: &str,
) -> core::Result<AuthenticatedSession> {
    let payload = platform::read_credential(credential_target)?;
    let stored: StoredSession = serde_json::from_slice(&payload)?;
    if stored.data_dir != data_dir {
        platform::delete_credential(credential_target)?;
        return Err(core::Error::Message(
            "The remembered session belongs to another manager data directory.".into(),
        ));
    }
    match db.resume_session(stored.session.id, &stored.token) {
        Ok(session) => Ok(AuthenticatedSession {
            session,
            token: stored.token,
        }),
        Err(core::Error::SessionInvalid) => {
            platform::delete_credential(credential_target)?;
            Err(core::Error::Message(
                "The remembered session has expired or was revoked; sign in again.".into(),
            ))
        }
        // A database outage must NOT erase a perfectly valid remembered session.
        Err(error) => Err(error),
    }
}

pub(crate) fn remember_ui_session(
    data_dir: &Path,
    authenticated: &AuthenticatedSession,
    credential_target: &str,
) -> core::Result<()> {
    let stored = StoredSession {
        data_dir: data_dir.to_path_buf(),
        session: authenticated.session.clone(),
        token: authenticated.token.clone(),
    };
    platform::write_credential(credential_target, &serde_json::to_vec(&stored)?)
}

pub(crate) fn forget_ui_session(credential_target: &str) -> core::Result<()> {
    platform::delete_credential(credential_target)
}

fn launch_ui(data_dir: PathBuf, database_url: Option<String>) -> core::Result<()> {
    let db = open_admin_db(&data_dir, database_url.as_deref())?;
    let session_key = session_storage_key(&data_dir, database_url.as_deref());
    dioxus::LaunchBuilder::desktop()
        .with_context(db)
        .with_context(data_dir.clone())
        .with_context(database_url)
        .with_context(session_key)
        .with_cfg(
            dioxus::desktop::Config::new().with_window(
                dioxus::desktop::WindowBuilder::new()
                    .with_title("WMS Server Manager — Quản trị hệ thống")
                    .with_inner_size(dioxus::desktop::LogicalSize::new(1280.0, 800.0))
                    .with_min_inner_size(dioxus::desktop::LogicalSize::new(360.0, 480.0)),
            ),
        )
        .launch(ui::App);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remembered_session_round_trips_and_sign_out_forgets_the_token() {
        let Some(mut scratch) = core::postgres::tests::open_scratch_db("wms_mgr_rem") else {
            return;
        };
        let directory = tempfile::tempdir().unwrap();
        let data_dir = directory.path().to_path_buf();
        scratch.db.migrate().unwrap();
        scratch
            .db
            .create_first_superadmin("remember-test", "Matkhau1@", "Remember Test")
            .unwrap();
        let authenticated = scratch
            .db
            .authenticate(&SignInRequest {
                username: "remember-test".into(),
                password: "Matkhau1@".into(),
                remember: true,
            })
            .unwrap();
        let key = session_storage_key(&data_dir, Some(&scratch.url));
        remember_ui_session(&data_dir, &authenticated, &key).unwrap();

        // Reopen both the store and the credential, as a new Manager process does.
        let reopened = open_admin_db(&data_dir, Some(&scratch.url)).unwrap();
        let resumed = resume_ui_session(reopened.clone(), &data_dir, &key).unwrap();
        assert_eq!(resumed.session.id, authenticated.session.id);
        assert_eq!(resumed.session.user_id, authenticated.session.user_id);
        assert_eq!(resumed.session.username, authenticated.session.username);
        assert_eq!(
            resumed.session.is_superadmin,
            authenticated.session.is_superadmin
        );
        assert_eq!(
            resumed.session.expires_at.timestamp_micros(),
            authenticated.session.expires_at.timestamp_micros()
        );
        assert_eq!(resumed.token, authenticated.token);

        reopened.logout(&resumed.session).unwrap();
        forget_ui_session(&key).unwrap();
        assert!(matches!(
            platform::read_credential(&key),
            Err(core::Error::CredentialNotFound)
        ));
        assert!(matches!(
            reopened.resume_session(resumed.session.id, &resumed.token),
            Err(core::Error::SessionInvalid)
        ));
    }

    #[test]
    fn a_revoked_remembered_session_is_removed_without_guessing_at_database_errors() {
        let Some(mut scratch) = core::postgres::tests::open_scratch_db("wms_mgr_rev") else {
            return;
        };
        let directory = tempfile::tempdir().unwrap();
        let data_dir = directory.path().to_path_buf();
        scratch.db.migrate().unwrap();
        scratch
            .db
            .create_first_superadmin("revoke-test", "Matkhau1@", "Revoke Test")
            .unwrap();
        let authenticated = scratch
            .db
            .authenticate(&SignInRequest {
                username: "revoke-test".into(),
                password: "Matkhau1@".into(),
                remember: true,
            })
            .unwrap();
        let key = session_storage_key(&data_dir, Some(&scratch.url));
        remember_ui_session(&data_dir, &authenticated, &key).unwrap();
        scratch.db.logout(&authenticated.session).unwrap();

        assert!(matches!(
            resume_ui_session(scratch.db.clone(), &data_dir, &key),
            Err(core::Error::Message(_))
        ));
        assert!(matches!(
            platform::read_credential(&key),
            Err(core::Error::CredentialNotFound)
        ));
    }

    #[test]
    fn cli_sessions_use_a_private_credential_scoped_to_the_backend() {
        let target = session_credential_target(
            Path::new(r"D:\WMS\manager"),
            Some("postgres://db.example/wms"),
        );
        assert!(target.starts_with(SESSION_CREDENTIAL_PREFIX));
        assert!(!target.contains("db.example"));
        assert_ne!(
            target,
            session_credential_target(
                Path::new(r"D:\WMS\manager"),
                Some("postgres://other.example/wms")
            )
        );
        assert_ne!(
            target,
            session_credential_target(
                Path::new(r"D:\WMS\other"),
                Some("postgres://db.example/wms")
            )
        );

        let value = b"opaque-session-token";
        platform::write_credential(&target, value).expect("write test credential");
        let read = platform::read_credential(&target).expect("read test credential");
        assert_eq!(read, value);
        platform::delete_credential(&target).expect("delete test credential");
        platform::delete_credential(&target).expect("deleting a missing credential is a no-op");
        assert!(platform::read_credential(&target).is_err());

        let other_target = session_storage_key(
            Path::new(r"D:\WMS\manager"),
            Some("postgres://staging.example/wms"),
        );
        assert_ne!(other_target, target, "database URL must change the key");
    }
}
