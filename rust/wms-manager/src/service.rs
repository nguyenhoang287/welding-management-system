#[path = "backup_bundle.rs"]
mod backup_bundle;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::Utc;
use sha2::{Digest, Sha256};

use crate::core::{self, AdminDb, BackupOptions, BackupRecord, ManagerConfig, Session};
use crate::platform::{self, HiddenJob, ProcessState};
use crate::{Error, Result};
use wms_core::manager::{
    BackupDecision, StartDecision, decide_backup, decide_restore, validate_config,
};

/// pg_dump/pg_restore are given this long before the manager gives up.
///
/// <para>`Command::status()` blocks forever: a hung libpq connection (server
/// stopped mid-backup, firewall drop, lock wait) left the manager — and the
/// operator's CLI call — waiting with no way out. A whole-database dump is
/// legitimately slow, so the ceiling is generous rather than tight.</para>
const TOOL_TIMEOUT: Duration = Duration::from_secs(30 * 60);

/// Run a helper process and kill it if it outlives [`TOOL_TIMEOUT`].
fn run_tool(command: Command, label: &str) -> Result<std::process::ExitStatus> {
    run_tool_with_timeout(command, label, TOOL_TIMEOUT)
}

/// The timeout is a parameter so a test can prove the kill path without waiting
/// half an hour. Production call sites use [`TOOL_TIMEOUT`].
fn run_tool_with_timeout(
    mut command: Command,
    label: &str,
    timeout: Duration,
) -> Result<std::process::ExitStatus> {
    let mut child = command
        .spawn()
        .map_err(|error| Error::Message(format!("Could not run {label}: {error}")))?;
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) => {
                if Instant::now() >= deadline {
                    // Kill before reporting: leaving a dump running would keep
                    // holding locks on the database the operator just gave up on.
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(Error::Message(format!(
                        "{label} did not finish within {} seconds and was stopped.",
                        timeout.as_secs()
                    )));
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(error) => {
                return Err(Error::Message(format!(
                    "Could not wait for {label}: {error}"
                )));
            }
        }
    }
}

/// Who keeps the server tree alive — the one decision that separates `start` in
/// the UI from `start`/`restart` on the command line.
///
/// <para>A named type rather than a bare `bool`: the launch picked
/// `kill_on_job_close: true` for every caller, so the server died the instant the
/// one-shot command that started it exited. With two variants the compiler makes
/// each call site state which lifetime it wants.</para>
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerLifetime {
    /// The manager window is open and owns the job object: closing the window
    /// stops the server, which is what an operator expects from a UI toggle.
    ManagerOwned,
    /// A one-shot command started it. The job must NOT be kill-on-close, or the
    /// server dies the moment the command that started it exits.
    Detached,
}

/// The server subcommands the CLI exposes. Each runs once and exits, which is
/// the whole reason their lifetime is not the UI's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CliServerCommand {
    Start,
    Stop,
    Restart,
}

/// The lifetime a one-shot CLI subcommand must start the server with. `None`
/// means the subcommand starts nothing.
///
/// <para>This is the rule the CLI used to get wrong for `restart`: it called the
/// manager-owned start, whose job object is kill-on-close, so the server died as
/// soon as the command returned and the operator was left with no server.</para>
fn cli_lifetime(command: CliServerCommand) -> Option<ServerLifetime> {
    match command {
        CliServerCommand::Start | CliServerCommand::Restart => Some(ServerLifetime::Detached),
        CliServerCommand::Stop => None,
    }
}

/// Runs one `start`/`stop`/`restart` subcommand.
///
/// <para>Every start it performs is DETACHED. A CLI invocation exists for a few
/// seconds; a job object owned by that invocation is kill-on-close, so a
/// manager-owned start would take the server down with the command that had just
/// reported success — the exact failure `restart` shipped with.</para>
pub fn run_cli_command(service: &mut ManagerService, command: CliServerCommand) -> Result<String> {
    if command == CliServerCommand::Stop {
        return service.stop_server();
    }
    if command == CliServerCommand::Restart {
        service.stop_server()?;
    }
    match cli_lifetime(command) {
        Some(ServerLifetime::Detached) => service.start_server_detached(),
        // `cli_lifetime` never answers this for the commands above; keeping an
        // explicit arm means adding a variant forces the choice to be re-made.
        Some(ServerLifetime::ManagerOwned) | None => Err(Error::Message(
            "Internal error: a one-shot command cannot own the server lifetime.".into(),
        )),
    }
}

#[derive(Clone)]
pub struct ManagerService {
    db: AdminDb,
    data_dir: PathBuf,
    session: Session,
    config: ManagerConfig,
    /// Kept alive for an interactive manager; detached jobs survive its drop.
    #[allow(dead_code)]
    server_job: Option<Arc<HiddenJob>>,
}

impl ManagerService {
    /// `load_config` answers `default()` only when NO row exists. An error here
    /// is therefore a real one (database down, corrupt JSON), and the previous
    /// `unwrap_or_default()` hid it: the Settings form painted defaults, and
    /// saving one field wrote that whole default object over the real config.
    pub fn new(db: AdminDb, data_dir: PathBuf, session: Session) -> Result<Self> {
        let config = db.load_config()?;
        Ok(Self {
            db,
            data_dir,
            session,
            config,
            server_job: None,
        })
    }

    pub fn session(&self) -> &Session {
        &self.session
    }

    pub fn db(&self) -> &AdminDb {
        &self.db
    }
    pub fn config(&self) -> &ManagerConfig {
        &self.config
    }

    pub fn start_server(&mut self) -> Result<String> {
        self.start_server_with_lifetime(ServerLifetime::ManagerOwned)
    }

    /// Headless start returns after recording ownership instead of owning the tree.
    pub fn start_server_detached(&mut self) -> Result<String> {
        self.start_server_with_lifetime(ServerLifetime::Detached)
    }

    fn start_server_with_lifetime(&mut self, lifetime: ServerLifetime) -> Result<String> {
        self.db
            .ensure_permission(&self.session, wms_core::manager::access::SERVERS_CONTROL)?;
        validate_config(
            &self.config,
            core::postgres_data_directory(&self.config).as_deref(),
        )?;
        if !self.config.server.executable.is_file() {
            return Err(Error::Message(format!(
                "Server executable not found: {}",
                self.config.server.executable.display()
            )));
        }
        // The read→decide→launch→record window must be ONE critical section
        // across the UI and the CLI. Without the machine-wide lock both can see
        // "nothing is running" and start a server; the second record overwrites
        // the first PID, leaving an orphan on port 5233.
        let _start_guard = platform::acquire_start_lock()?;
        let state = self.db.process_state()?;
        match core::start_decision(state.as_ref(), &self.config) {
            StartDecision::AlreadyManaged(status) => {
                return Ok(format!("Server is already managed ({status:?})."));
            }
            StartDecision::Reject(message) => return Err(Error::Message(message)),
            StartDecision::Start => {}
        }
        if state.is_some() {
            self.db.clear_process_state()?;
        }
        let working_directory = self
            .config
            .server
            .working_directory
            .clone()
            .unwrap_or_else(|| {
                self.config
                    .server
                    .executable
                    .parent()
                    .unwrap_or(Path::new("."))
                    .to_path_buf()
            });
        let command = if self
            .config
            .server
            .executable
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("dll"))
        {
            PathBuf::from("dotnet")
        } else {
            self.config.server.executable.clone()
        };
        let mut arguments = Vec::new();
        if command != self.config.server.executable {
            arguments.push(self.config.server.executable.to_string_lossy().into_owned());
        }
        arguments.extend(self.config.server.extra_args.iter().cloned());
        let log_path = if self.config.server.log_path.is_absolute() {
            self.config.server.log_path.clone()
        } else {
            self.data_dir.join(&self.config.server.log_path)
        };
        // The server resolves `db/migrations` relative to the process working
        // directory. A manager-owned start has no working directory of its own, so
        // pass the folder that sits next to the executable explicitly; otherwise
        // boot fails with a bare `Io(NotFound)` before the HTTP listener exists.
        let migrations_dir = self
            .config
            .server
            .executable
            .parent()
            .map(|folder| folder.join("migrations"))
            .filter(|folder| folder.is_dir());
        // The hidden child has no console, so the manager stops it through a
        // file the server polls. A stale file from a previous run would make the
        // new server exit immediately, so clear it before the launch. This is
        // deliberately after the "already running" return above: deleting the
        // file while a live server owns it would strand that server.
        let shutdown_file = self.data_dir.join("server.shutdown");
        if let Err(error) = std::fs::remove_file(&shutdown_file)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            return Err(Error::Message(format!(
                "Could not clear the previous shutdown signal: {error}"
            )));
        }
        let launched = match lifetime {
            ServerLifetime::ManagerOwned => platform::launch_hidden_with_env(
                &command,
                &arguments,
                &working_directory,
                &log_path,
                migrations_dir.as_deref(),
                Some(&shutdown_file),
            )?,
            ServerLifetime::Detached => platform::launch_hidden_detached_with_env(
                &command,
                &arguments,
                &working_directory,
                &log_path,
                migrations_dir.as_deref(),
                Some(&shutdown_file),
            )?,
        };
        let job = Arc::new(launched);
        let info = platform::inspect_process_from_job(&job).ok_or_else(|| {
            Error::Message("Could not inspect the managed process after start.".into())
        })?;
        let state = ProcessState {
            pid: info.pid,
            executable: self.config.server.executable.clone(),
            started_at_unix: info.started_at_unix,
            started_at: Some(
                chrono::DateTime::from_timestamp(info.started_at_unix, 0)
                    .ok_or_else(|| {
                        Error::Message(
                            "The server start time is outside the supported range.".into(),
                        )
                    })?
                    .to_rfc3339(),
            ),
        };
        if let Err(error) = self.db.record_process(&state) {
            // The process is already running. A manager-owned child dies with
            // its job handle (KILL_ON_JOB_CLOSE), but a detached child would
            // survive with no row naming it — `stop` could never find it and
            // the next `start` would hit the busy port. Stop it here.
            if lifetime == ServerLifetime::Detached {
                let _ = platform::terminate_owned_process(state.pid);
            }
            return Err(error);
        }
        if lifetime == ServerLifetime::ManagerOwned {
            self.server_job = Some(job);
        }
        self.db.write_audit(
            &self.session,
            "server.start",
            Some(&self.config.server.executable.to_string_lossy()),
            Some(&format!("pid={}", state.pid)),
        )?;
        Ok(format!("Started server PID {}.", state.pid))
    }

    pub fn stop_server(&mut self) -> Result<String> {
        self.db
            .ensure_permission(&self.session, wms_core::manager::access::SERVERS_CONTROL)?;
        let state = self
            .db
            .process_state()?
            .ok_or_else(|| Error::Message("No server process is owned by this manager.".into()))?;
        let observation = core::process_observation(Some(&state), &self.config);
        let pid = wms_core::manager::decide_stop(
            std::process::id(),
            &observation,
            &self.config.server.executable,
        )
        .map_err(Error::Message)?;
        // Ask first: the server drains in-flight requests for at most 10
        // seconds, closes the pool and exits 0. The file is the only signal
        // available to a hidden child; the 15 second ceiling here is longer than
        // the server's own drain budget, so a normal stop is never force-killed
        // just as it finishes. A server started before this protocol existed
        // will not see the file and is force-stopped after the wait.
        let shutdown_file = self.data_dir.join("server.shutdown");
        let graceful = platform::request_shutdown(&shutdown_file).is_ok()
            && platform::wait_for_exit(pid, Duration::from_secs(15));
        if !graceful {
            platform::terminate_owned_process(pid)?;
        }
        let _ = std::fs::remove_file(&shutdown_file);
        self.db.clear_process_state()?;
        self.server_job = None;
        self.db.write_audit(
            &self.session,
            "server.stop",
            Some(&self.config.server.executable.to_string_lossy()),
            Some(&format!("pid={pid}; graceful={graceful}")),
        )?;
        Ok(format!(
            "Stopped server PID {pid} ({}).",
            if graceful { "graceful" } else { "forced" }
        ))
    }

    /// Start/stop the configured PostgreSQL Windows service. The permission
    /// check and the audit fact live here, not in the button: the CLI goes
    /// through the same rule in main.rs.
    pub fn control_postgres(
        &self,
        command: core::ServiceCommand,
    ) -> Result<core::ServiceControlResult> {
        self.db
            .ensure_permission(&self.session, wms_core::manager::access::SERVERS_CONTROL)?;
        let name = &self.config.postgres.service_name;
        let result = platform::service_command_with(name, command)?;
        self.db.write_audit(
            &self.session,
            "service.control",
            Some(name),
            Some(&result.message),
        )?;
        Ok(result)
    }
    pub fn status(&self) -> core::StatusOutput {
        let state = self.db.process_state().ok().flatten();
        let observation = core::process_observation(state.as_ref(), &self.config);
        let owned = matches!(
            core::start_decision(state.as_ref(), &self.config),
            StartDecision::AlreadyManaged(_)
        );
        core::StatusOutput {
            configured: !self.config.server.executable.as_os_str().is_empty(),
            executable_found: self.config.server.executable.is_file(),
            process: state,
            process_alive: observation.alive,
            process_owned: owned,
            postgres: core::service_status_with(&self.config.postgres.service_name),
            config_valid: validate_config(
                &self.config,
                core::postgres_data_directory(&self.config).as_deref(),
            )
            .is_ok(),
        }
    }

    pub fn save_config(&mut self, config: ManagerConfig) -> Result<()> {
        self.db.save_config(&self.session, &config)?;
        self.config = config;
        Ok(())
    }

    pub async fn probe_health(config: &ManagerConfig) -> (bool, Option<u128>) {
        if validate_config(config, core::postgres_data_directory(config).as_deref()).is_err() {
            return (false, None);
        }
        let url = format!("{}/healthz", config.server.api_url.trim_end_matches('/'));
        let started = Instant::now();
        let client = reqwest::Client::builder()
            .timeout(Duration::from_millis(config.server.health_timeout_ms))
            .build();
        let Ok(client) = client else {
            return (false, None);
        };
        match client.get(url).send().await {
            Ok(response) => (
                response.status().is_success(),
                Some(started.elapsed().as_millis()),
            ),
            Err(_) => (false, None),
        }
    }

    pub fn create_backup(&mut self, options: &BackupOptions) -> Result<BackupRecord> {
        self.db
            .ensure_permission(&self.session, wms_core::manager::access::BACKUP_MANAGE)?;
        if options.database_name.is_empty()
            || !options.database_name.is_ascii()
            || !options
                .database_name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            return Err(Error::Message(
                "Database name may contain only ASCII letters, digits and underscore.".into(),
            ));
        }
        let decision = decide_backup(&wms_core::manager::BackupRequest {
            output_directory: self.config.backup.directory.clone(),
            // Second-resolution names collided: the UI and `wms-manager backup`
            // are separate processes with separate `busy` flags, so two runs in
            // the same second wrote the same file (and the same .dump.part) and
            // the second rename replaced the first. A short random suffix makes
            // every backup its own file; the timestamp still sorts sensibly.
            file_name: format!(
                "wms-v1-bundle_{}_{}_{}.dump",
                options.database_name,
                Utc::now().format("%Y%m%d_%H%M%S"),
                &uuid::Uuid::new_v4().simple().to_string()[..8]
            ),
            postgres_data_directory: core::postgres_data_directory(&self.config),
            configured_pg_dump: self.config.postgres.pg_dump_path.clone(),
            requested_pg_dump: self.config.postgres.pg_dump_path.clone(),
            production_backup_allowed: self.config.backup.allow_production_backup
                && options.production_confirmed,
            has_production_marker: options.database_name.eq_ignore_ascii_case("wms"),
        });
        let (output_path, pg_dump) = match decision {
            BackupDecision::Allow {
                output_path,
                pg_dump,
            } => (output_path, pg_dump),
            BackupDecision::Reject(message) => return Err(Error::Message(message.into())),
        };
        if !pg_dump.is_file() {
            return Err(Error::Message(format!(
                "pg_dump not found: {}",
                pg_dump.display()
            )));
        }
        std::fs::create_dir_all(&self.config.backup.directory)?;
        let environment = std::env::var("PGPASSWORD").ok();
        let mut command = Command::new(&pg_dump);
        command
            .args(wms_core::manager::config::postgres_connection_arguments(
                &self.config.postgres,
            ))
            .args([
                "--format=custom",
                "--no-owner",
                "--no-password",
                "--dbname",
                &options.database_name,
            ])
            .creation_flags(windows::Win32::System::Threading::CREATE_NO_WINDOW.0);
        if let Some(password) = environment {
            command.env("PGPASSWORD", password);
        }
        let (output_path, sha256, size_bytes) = backup_bundle::create(
            &output_path,
            &self.config.postgres,
            &options.database_name,
            command,
        )?;
        let record = BackupRecord {
            id: 0,
            file_path: output_path.to_string_lossy().into_owned(),
            sha256,
            size_bytes,
            database_name: options.database_name.clone(),
            created_at: Utc::now(),
            actor_id: Some(self.session.user_id),
        };
        self.db.record_backup(&self.session, &record)?;
        self.db.write_audit(
            &self.session,
            "backup.create",
            Some(&record.file_path),
            Some(&record.sha256),
        )?;
        Ok(record)
    }

    pub fn verify_backup(&self, path: &Path) -> Result<bool> {
        self.db
            .ensure_permission(&self.session, wms_core::manager::access::BACKUP_MANAGE)?;
        let records = self.db.backups(&self.session)?;
        let Some(record) = records
            .iter()
            .find(|record| Path::new(&record.file_path) == path)
        else {
            return Err(Error::Message(
                "Backup is not present in this manager's history.".into(),
            ));
        };
        if backup_bundle::is_bundled(path) {
            return Ok(backup_bundle::verified(path, &record.sha256)?.is_some());
        }
        Ok(backup_sha256(path)? == record.sha256)
    }

    /// Restores a verified backup into an explicitly named clone database.
    /// Production restore and live database swap are intentionally unsupported.
    pub fn restore_to_clone(
        &mut self,
        target_database: &str,
        backup_path: &Path,
    ) -> Result<String> {
        self.db
            .ensure_permission(&self.session, wms_core::manager::access::BACKUP_MANAGE)?;
        // Target and executable are validated before any history or file IO, so a
        // production target is refused regardless of whether a backup exists.
        let decision = decide_restore(&wms_core::manager::RestoreRequest {
            backup_path: backup_path.to_path_buf(),
            target_database: target_database.to_string(),
            configured_pg_restore: self.config.postgres.pg_restore_path.clone(),
            requested_pg_restore: self.config.postgres.pg_restore_path.clone(),
            postgres_data_directory: core::postgres_data_directory(&self.config),
        });
        let (backup_path, target_database, pg_restore) = match decision {
            wms_core::manager::RestoreDecision::Allow {
                backup_path,
                target_database,
                pg_restore,
            } => (backup_path, target_database, pg_restore),
            wms_core::manager::RestoreDecision::Reject(message) => {
                self.db.write_audit(
                    &self.session,
                    "backup.restore.rejected",
                    Some(&backup_path.to_string_lossy()),
                    Some(message),
                )?;
                return Err(Error::Message(message.into()));
            }
        };
        let record = self
            .db
            .backups(&self.session)?
            .into_iter()
            .find(|record| Path::new(&record.file_path) == backup_path)
            .ok_or_else(|| {
                Error::Message(
                    "Restore source is not present in this manager's backup history.".into(),
                )
            })?;
        let integrity_error =
            || Error::Message("Backup SHA-256 does not match the recorded value.".into());
        let manifest = if backup_bundle::is_bundled(&backup_path) {
            Some(
                backup_bundle::verified(&backup_path, &record.sha256)?
                    .ok_or_else(integrity_error)?,
            )
        } else {
            if backup_sha256(&backup_path)? != record.sha256 {
                return Err(integrity_error());
            }
            None
        };
        if !pg_restore.is_file() {
            return Err(Error::Message(format!(
                "pg_restore not found: {}",
                pg_restore.display()
            )));
        }
        let psql = &self.config.postgres.psql_path;
        if !psql.is_file() {
            return Err(Error::Message(format!(
                "psql not found: {}",
                psql.display()
            )));
        }
        // decide_restore accepts only ASCII letters, digits and underscores.
        // CREATE DATABASE (without any overwrite) is also the race-safe check
        // that the target is fresh. A failed restore leaves that clone empty.
        let create_sql = format!("CREATE DATABASE \"{target_database}\" TEMPLATE template0");
        let mut create = Command::new(psql);
        create
            .args(wms_core::manager::config::postgres_connection_arguments(
                &self.config.postgres,
            ))
            .args([
                "--no-psqlrc",
                "--no-password",
                "--dbname",
                "postgres",
                "--set",
                "ON_ERROR_STOP=1",
                "--command",
                &create_sql,
            ])
            // Do not prefix structured CLI output with psql's command tag.
            .stdout(std::process::Stdio::null())
            .creation_flags(windows::Win32::System::Threading::CREATE_NO_WINDOW.0);
        let create_status = run_tool(create, "psql (create clone)")?;
        if !create_status.success() {
            return Err(Error::Message(format!(
                "Could not create new clone {target_database} ({create_status}). The target must not exist and the PostgreSQL user needs CREATEDB. Nothing was restored."
            )));
        }
        let mut command = Command::new(&pg_restore);
        command
            .args(wms_core::manager::config::postgres_connection_arguments(
                &self.config.postgres,
            ))
            .args([
                "--no-owner",
                "--exit-on-error",
                "--single-transaction",
                "--no-password",
                "--dbname",
                &target_database,
            ])
            .stdin(std::process::Stdio::from(std::fs::File::open(
                &backup_path,
            )?))
            .creation_flags(windows::Win32::System::Threading::CREATE_NO_WINDOW.0);
        if let Ok(password) = std::env::var("PGPASSWORD") {
            command.env("PGPASSWORD", password);
        }
        let status = run_tool(command, "pg_restore")?;
        if !status.success() {
            self.db.write_audit(
                &self.session,
                "backup.restore.failed",
                Some(&target_database),
                Some(&status.to_string()),
            )?;
            return Err(Error::Message(format!("pg_restore failed with {status}.")));
        }
        let storage = if let Some(manifest) = &manifest {
            let root = backup_bundle::restore_files(&backup_path, &target_database, manifest)
                .map_err(|e| {
                    Error::Message(format!(
                        "Clone database restored but WPS file restore failed: {e}"
                    ))
                })?;
            format!(" Clone WMS_FILE_ROOT: {}.", root.display())
        } else {
            " This is a legacy database-only backup; WPS files were not restored.".into()
        };
        self.db.write_audit(
            &self.session,
            "backup.restore.clone",
            Some(&target_database),
            Some(&record.sha256),
        )?;
        Ok(format!(
            "Restored clone database {target_database} from {} (SHA-256 verified).{storage}",
            backup_path.display()
        ))
    }
}

fn backup_sha256(path: &Path) -> Result<String> {
    let file = std::fs::File::open(path)?;
    let mut reader = std::io::BufReader::new(file);
    let mut hasher = Sha256::new();
    std::io::copy(&mut reader, &mut hasher)?;
    Ok(hex::encode(hasher.finalize()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `restart` used to call the manager-owned start, whose job object is
    /// kill-on-close: the command printed "Started server PID …" and the server
    /// died with it. Both one-shot subcommands that start a server must ask for
    /// the detached lifetime; `stop` starts nothing.
    #[test]
    fn one_shot_subcommands_only_ever_start_a_detached_server() {
        assert_eq!(
            cli_lifetime(CliServerCommand::Start),
            Some(ServerLifetime::Detached)
        );
        assert_eq!(
            cli_lifetime(CliServerCommand::Restart),
            Some(ServerLifetime::Detached),
            "restart's start half must outlive the command that performed it"
        );
        assert_eq!(cli_lifetime(CliServerCommand::Stop), None);
        for command in [
            CliServerCommand::Start,
            CliServerCommand::Stop,
            CliServerCommand::Restart,
        ] {
            assert_ne!(
                cli_lifetime(command),
                Some(ServerLifetime::ManagerOwned),
                "{command:?} must never own a kill-on-close job"
            );
        }
    }

    /// The detached job really is not kill-on-close: `platform`'s
    /// `detached_job_is_not_killed_on_close` proves the child outlives the job
    /// handle, which is the arm this rule selects.
    #[test]
    fn a_hung_tool_is_killed_instead_of_blocking_the_manager() {
        // `ping` is used rather than `timeout.exe`: the latter is a protected
        // system binary that some locked-down accounts cannot terminate.
        let mut command = Command::new("ping.exe");
        command
            .args(["-n", "30", "127.0.0.1"])
            .creation_flags(windows::Win32::System::Threading::CREATE_NO_WINDOW.0);
        let started = Instant::now();
        let error = run_tool_with_timeout(command, "ping", Duration::from_millis(700))
            .expect_err("a 30-ping run must not be allowed to finish");
        let elapsed = started.elapsed();
        let message = error.to_string();
        assert!(message.contains("did not finish"), "{message}");
        assert!(
            elapsed < Duration::from_secs(10),
            "the timeout must fire near its deadline, took {elapsed:?}"
        );
    }

    #[test]
    fn a_fast_tool_returns_its_status_without_waiting_for_the_deadline() {
        let mut command = Command::new("cmd.exe");
        command
            .args(["/C", "exit 3"])
            .creation_flags(windows::Win32::System::Threading::CREATE_NO_WINDOW.0);
        let status = run_tool_with_timeout(command, "cmd", TOOL_TIMEOUT).unwrap();
        assert_eq!(status.code(), Some(3), "the child's exit code must survive");
    }
}
