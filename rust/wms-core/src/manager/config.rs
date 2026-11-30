use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::manager::path::is_absolute_path;

/// Defaults point at the local development cluster. Another deployment still
/// supplies every field through config or the manager CLI.
pub const DEV_DATABASE_URL: &str = "postgres://wms:wms@127.0.0.1:5433/wms";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ManagerConfig {
    pub version: u32,
    pub server: ServerConfig,
    pub postgres: PostgresConfig,
    pub backup: BackupConfig,
    pub security: SecurityConfig,
}

impl Default for ManagerConfig {
    fn default() -> Self {
        Self {
            version: 1,
            server: ServerConfig::default(),
            postgres: PostgresConfig::default(),
            backup: BackupConfig::default(),
            security: SecurityConfig::default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ServerConfig {
    pub executable: PathBuf,
    pub working_directory: Option<PathBuf>,
    pub extra_args: Vec<String>,
    pub api_url: String,
    pub health_timeout_ms: u64,
    pub log_path: PathBuf,
    /// The manager never starts a server automatically unless explicitly enabled.
    pub auto_start: bool,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            executable: PathBuf::new(),
            working_directory: None,
            extra_args: Vec::new(),
            api_url: "http://127.0.0.1:5233".into(),
            health_timeout_ms: 2_500,
            log_path: PathBuf::from("logs/server.log"),
            auto_start: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PostgresConfig {
    pub service_name: String,
    pub pg_dump_path: PathBuf,
    pub pg_restore_path: PathBuf,
    pub psql_path: PathBuf,
    /// Connection the tools use. Without this pg_dump/psql fall back to the
    /// operating-system user on `localhost:5432` — the stale copy, not the dev
    /// instance — so a backup either fails or dumps the wrong database.
    pub host: String,
    pub port: u16,
    pub username: String,
    /// Database name used by status/health checks. `wms` is production on a real
    /// host, so backups and restores still require the explicit guards.
    pub database: String,
    /// PGDATA of the cluster this manager controls. Guards use it to refuse a backup
    /// written into the data directory, so it must be configured rather than
    /// hard-coded to one dev machine's drive.
    pub data_directory: Option<PathBuf>,
}

impl Default for PostgresConfig {
    fn default() -> Self {
        Self {
            service_name: "postgresql-x64-17".into(),
            pg_dump_path: default_postgres_bin("pg_dump.exe"),
            pg_restore_path: default_postgres_bin("pg_restore.exe"),
            psql_path: default_postgres_bin("psql.exe"),
            host: "127.0.0.1".into(),
            port: 5433,
            username: "wms".into(),
            database: "wms".into(),
            data_directory: None,
        }
    }
}

fn default_postgres_bin(name: &str) -> PathBuf {
    let program_files = std::env::var_os("ProgramFiles")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Program Files"));
    program_files
        .join("PostgreSQL")
        .join("17")
        .join("bin")
        .join(name)
}

/// Connection flags shared by `pg_dump`, `pg_restore` and `psql`.
///
/// <para>Every tool must be told the host, port and user explicitly. Left to
/// itself, libpq connects to `localhost:5432` as the operating-system user —
/// on a dev machine that is the stale PostgreSQL copy, so a backup silently
/// targets the wrong server (or fails outright, as it did before this helper).</para>
pub fn postgres_connection_arguments(config: &PostgresConfig) -> Vec<String> {
    vec![
        "--host".into(),
        config.host.trim().to_string(),
        "--port".into(),
        config.port.to_string(),
        "--username".into(),
        config.username.trim().to_string(),
    ]
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct BackupConfig {
    pub directory: PathBuf,
    /// Explicit operator consent. It must never be inferred from a file's name.
    pub allow_production_backup: bool,
}

impl Default for BackupConfig {
    fn default() -> Self {
        Self {
            directory: default_data_dir().join("backups"),
            allow_production_backup: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SecurityConfig {
    pub session_days: i64,
    pub remember_session_days: i64,
    pub bind_address: String,
    pub admin_port: u16,
}

impl Default for SecurityConfig {
    fn default() -> Self {
        Self {
            session_days: 1,
            remember_session_days: 30,
            bind_address: "127.0.0.1".into(),
            admin_port: 5240,
        }
    }
}

pub fn default_data_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("WMS")
        .join("manager")
}

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum ConfigError {
    #[error("manager config version must be 1")]
    UnsupportedVersion,
    #[error("server executable must be a Windows absolute .exe or .dll path")]
    InvalidExecutable,
    #[error("server working directory must be a Windows absolute directory")]
    InvalidWorkingDirectory,
    #[error("server API URL must be an absolute http(s) URL")]
    InvalidApiUrl,
    #[error("server health timeout must be between 500 and 30000 ms")]
    InvalidHealthTimeout,
    #[error("server log path must be a Windows absolute path")]
    InvalidLogPath,
    #[error("PostgreSQL service name is required")]
    InvalidServiceName,
    #[error("PostgreSQL host must be a host name or IPv4 address")]
    InvalidDatabaseHost,
    #[error("PostgreSQL port must not be zero")]
    InvalidDatabasePort,
    #[error("PostgreSQL username is required")]
    InvalidDatabaseUser,
    #[error("PostgreSQL database name may contain only ASCII letters, digits and underscore")]
    InvalidDatabaseName,
    #[error("{field} must be a Windows absolute path")]
    InvalidPath { field: &'static str },
    #[error("backup directory must not contain the PostgreSQL data directory")]
    BackupInsideDataDirectory,
    #[error("session lifetime must be between 1 and 90 days")]
    InvalidSessionDays,
    #[error("admin bind address must be an IPv4 address")]
    InvalidBindAddress,
    #[error("admin port must not be zero")]
    InvalidPort,
}

/// Validation is independent of the filesystem: a missing binary is a status
/// condition, while malformed configuration must never be persisted.
pub fn validate_config(
    config: &ManagerConfig,
    postgres_data_directory: Option<&std::path::Path>,
) -> Result<(), ConfigError> {
    if config.version != 1 {
        return Err(ConfigError::UnsupportedVersion);
    }
    if !is_absolute_path(&config.server.executable)
        || !matches!(
            config
                .server
                .executable
                .extension()
                .and_then(|ext| ext.to_str()),
            Some("exe" | "dll")
        )
    {
        return Err(ConfigError::InvalidExecutable);
    }
    if config
        .server
        .working_directory
        .as_ref()
        .is_some_and(|path| !is_absolute_path(path))
    {
        return Err(ConfigError::InvalidWorkingDirectory);
    }
    let url = config.server.api_url.trim();
    let valid_url = url.split_once("://").is_some_and(|(scheme, rest)| {
        matches!(scheme, "http" | "https")
            && !rest.is_empty()
            && !rest.chars().any(char::is_whitespace)
            && !rest.contains(['\\', '@', '?', '#'])
            && rest
                .split('/')
                .next()
                .is_some_and(|authority| !authority.is_empty() && !authority.ends_with(':'))
    });
    if !valid_url {
        return Err(ConfigError::InvalidApiUrl);
    }
    if !(500..=30_000).contains(&config.server.health_timeout_ms) {
        return Err(ConfigError::InvalidHealthTimeout);
    }
    if !is_absolute_path(&config.server.log_path) {
        return Err(ConfigError::InvalidLogPath);
    }
    if config.postgres.service_name.trim().is_empty()
        || config.postgres.service_name.chars().any(char::is_control)
    {
        return Err(ConfigError::InvalidServiceName);
    }
    let host = config.postgres.host.trim();
    if host.is_empty()
        || host.chars().any(char::is_whitespace)
        || host.contains(['/', '\\', '@', '\'', '"'])
    {
        return Err(ConfigError::InvalidDatabaseHost);
    }
    if config.postgres.port == 0 {
        return Err(ConfigError::InvalidDatabasePort);
    }
    if config.postgres.username.trim().is_empty()
        || config.postgres.username.chars().any(char::is_control)
    {
        return Err(ConfigError::InvalidDatabaseUser);
    }
    if config.postgres.database.is_empty()
        || !config
            .postgres
            .database
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        return Err(ConfigError::InvalidDatabaseName);
    }
    for (field, path) in [
        ("pg_dump_path", &config.postgres.pg_dump_path),
        ("pg_restore_path", &config.postgres.pg_restore_path),
        ("psql_path", &config.postgres.psql_path),
    ] {
        if !is_absolute_path(path) {
            return Err(ConfigError::InvalidPath { field });
        }
    }
    if config
        .postgres
        .data_directory
        .as_ref()
        .is_some_and(|path| !is_absolute_path(path))
    {
        return Err(ConfigError::InvalidPath {
            field: "postgres data_directory",
        });
    }
    if !is_absolute_path(&config.backup.directory) {
        return Err(ConfigError::InvalidPath {
            field: "backup directory",
        });
    }
    if postgres_data_directory.is_some_and(|data| {
        config.backup.directory.starts_with(data) || data.starts_with(&config.backup.directory)
    }) {
        return Err(ConfigError::BackupInsideDataDirectory);
    }
    if !(1..=90).contains(&config.security.session_days)
        || !(1..=90).contains(&config.security.remember_session_days)
    {
        return Err(ConfigError::InvalidSessionDays);
    }
    if config
        .security
        .bind_address
        .parse::<std::net::Ipv4Addr>()
        .is_err()
    {
        return Err(ConfigError::InvalidBindAddress);
    }
    if config.security.admin_port == 0 {
        return Err(ConfigError::InvalidPort);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn valid() -> ManagerConfig {
        ManagerConfig {
            server: ServerConfig {
                executable: r"D:\deploy\wms-server\wms-server.exe".into(),
                log_path: r"D:\deploy\logs\server.log".into(),
                ..ServerConfig::default()
            },
            backup: BackupConfig {
                directory: r"D:\deploy\backups".into(),
                ..BackupConfig::default()
            },
            ..ManagerConfig::default()
        }
    }

    #[test]
    fn valid_config_uses_the_real_development_port() {
        let config = valid();
        assert_eq!(config.server.api_url, "http://127.0.0.1:5233");
        assert_eq!(config.postgres.port, 5433);
        assert!(DEV_DATABASE_URL.contains(":5433/wms"));
        assert!(validate_config(&config, Some(Path::new(r"D:\pgdata-wms"))).is_ok());
    }

    #[test]
    fn every_tool_gets_the_configured_connection_not_libpq_defaults() {
        let mut config = valid();
        config.postgres.host = "127.0.0.1".into();
        config.postgres.port = 5433;
        config.postgres.username = "wms".into();
        let arguments = postgres_connection_arguments(&config.postgres);
        assert_eq!(
            arguments,
            vec![
                "--host".to_string(),
                "127.0.0.1".to_string(),
                "--port".to_string(),
                "5433".to_string(),
                "--username".to_string(),
                "wms".to_string(),
            ],
            "a tool called without these flags would use the OS user on 5432"
        );
    }

    #[test]
    fn malformed_connection_settings_are_refused_before_any_backup() {
        let mut config = valid();
        config.postgres.host = "localhost with space".into();
        assert_eq!(
            validate_config(&config, None),
            Err(ConfigError::InvalidDatabaseHost)
        );
        config = valid();
        config.postgres.port = 0;
        assert_eq!(
            validate_config(&config, None),
            Err(ConfigError::InvalidDatabasePort)
        );
        config = valid();
        config.postgres.username = " ".into();
        assert_eq!(
            validate_config(&config, None),
            Err(ConfigError::InvalidDatabaseUser)
        );
        config = valid();
        config.postgres.database = "wms;drop".into();
        assert_eq!(
            validate_config(&config, None),
            Err(ConfigError::InvalidDatabaseName)
        );
    }

    #[test]
    fn rejects_relative_executables_logs_and_backup_paths() {
        let mut config = valid();
        config.server.executable = r"bin\WMS.Server.exe".into();
        assert_eq!(
            validate_config(&config, None),
            Err(ConfigError::InvalidExecutable)
        );
        config = valid();
        config.server.log_path = "logs/server.log".into();
        assert_eq!(
            validate_config(&config, None),
            Err(ConfigError::InvalidLogPath)
        );
        config = valid();
        config.backup.directory = "backups".into();
        assert_eq!(
            validate_config(&config, None),
            Err(ConfigError::InvalidPath {
                field: "backup directory"
            })
        );
    }

    #[test]
    fn rejects_unsafe_urls_timeouts_and_service_names() {
        let mut config = valid();
        config.server.api_url = "file:///C:/server".into();
        assert_eq!(
            validate_config(&config, None),
            Err(ConfigError::InvalidApiUrl)
        );
        config = valid();
        config.server.health_timeout_ms = 49;
        assert_eq!(
            validate_config(&config, None),
            Err(ConfigError::InvalidHealthTimeout)
        );
        config = valid();
        config.postgres.service_name = "postgres\n--other".into();
        assert_eq!(
            validate_config(&config, None),
            Err(ConfigError::InvalidServiceName)
        );
    }

    #[test]
    fn rejects_backup_directory_that_would_write_into_pgdata() {
        let mut config = valid();
        config.backup.directory = r"D:\pgdata-wms\base\backup".into();
        assert_eq!(
            validate_config(&config, Some(Path::new(r"D:\pgdata-wms"))),
            Err(ConfigError::BackupInsideDataDirectory)
        );
    }
}
