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
    #[error("server extra arguments: {0}")]
    InvalidExtraArgs(String),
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

/// Windows-style tokenisation for the Settings form. A backslash escapes only
/// a following quote: on Windows it is a path separator everywhere else, and a
/// shell-style rule would turn D:\wms\server into D:wmserver.
fn tokenize_extra_args(raw: &str) -> Result<Vec<String>, String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_token = false;
    let mut in_quotes = false;
    let chars: Vec<char> = raw.chars().collect();
    let mut index = 0;
    while index < chars.len() {
        let ch = chars[index];
        if ch == '\\' && index + 1 < chars.len() && chars[index + 1] == '"' {
            current.push('"');
            in_token = true;
            index += 2;
            continue;
        }
        if ch == '"' {
            in_quotes = !in_quotes;
            in_token = true;
            index += 1;
            continue;
        }
        if ch.is_whitespace() && !in_quotes {
            if in_token {
                tokens.push(std::mem::take(&mut current));
                in_token = false;
            }
            index += 1;
            continue;
        }
        current.push(ch);
        in_token = true;
        index += 1;
    }
    if in_quotes {
        return Err(if tokens.is_empty() && !in_token {
            "Giá trị ExtraArgs chỉ có dấu nháy — không phải tham số.".into()
        } else {
            "ExtraArgs có dấu nháy mở mà không đóng — sửa lại cho đủ cặp.".into()
        });
    }
    if in_token {
        tokens.push(current);
    }
    Ok(tokens)
}

const ALLOWED_VALUE_FLAGS: [&str; 3] = ["--urls", "--environment", "--contentroot"];

/// The .NET panel's WmsServerArguments allow-list. An allow-list is required
/// here: WMS.Server already has --migrate/--create-admin/--username/--password,
/// and a block-list would promise that no future flag is dangerous.
pub fn validate_extra_args_tokens(tokens: &[String]) -> Result<(), String> {
    let mut index = 0;
    while index < tokens.len() {
        let flag = tokens[index].to_ascii_lowercase();
        let risk = match flag.as_str() {
            "--create-admin" | "--username" | "--display-name" => {
                Some("tạo tài khoản administrator")
            }
            "--password" => Some("nhận mật khẩu trên dòng lệnh"),
            "--migrate" => Some("ghi schema database"),
            _ => None,
        };
        if let Some(risk) = risk {
            return Err(format!(
                "Tham số '{}' bị chặn: nó {}, và panel không được phép làm việc đó qua ExtraArgs. Dùng đúng lệnh CLI một lần từ terminal nếu thật sự cần.",
                tokens[index], risk
            ));
        }
        if matches!(flag.as_str(), "-u" | "-p" | "--pass" | "--pwd" | "--login") {
            return Err(format!(
                "Tham số '{}' bị chặn: tham số tài khoản/mật khẩu không được phép trong ExtraArgs.",
                tokens[index]
            ));
        }
        if !ALLOWED_VALUE_FLAGS.contains(&flag.as_str()) {
            return Err(format!(
                "Tham số '{}' không nằm trong danh sách cho phép. Chỉ chấp nhận: {}.",
                tokens[index],
                ALLOWED_VALUE_FLAGS.join(", ")
            ));
        }
        if index + 1 >= tokens.len() || tokens[index + 1].starts_with("--") {
            return Err(format!("Tham số '{}' thiếu giá trị.", tokens[index]));
        }
        let value = &tokens[index + 1];
        match flag.as_str() {
            "--urls" => {
                for part in value.split(';').filter(|part| !part.trim().is_empty()) {
                    let part = part.trim();
                    let valid = part.split_once("://").is_some_and(|(scheme, rest)| {
                        (scheme.eq_ignore_ascii_case("http")
                            || scheme.eq_ignore_ascii_case("https"))
                            && rest.split('/').next().is_some_and(|host| !host.is_empty())
                    });
                    if !valid {
                        return Err(format!(
                            "Giá trị --urls '{part}' không phải địa chỉ http(s) hợp lệ."
                        ));
                    }
                }
            }
            "--environment" => {
                let bytes = value.as_bytes();
                let valid = !bytes.is_empty()
                    && bytes.len() <= 32
                    && bytes[0].is_ascii_alphabetic()
                    && bytes
                        .iter()
                        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'));
                if !valid {
                    return Err(format!(
                        "Giá trị --environment '{value}' không hợp lệ (chỉ chữ, số, '-' và '_')."
                    ));
                }
            }
            "--contentroot" => {
                if value.trim().is_empty()
                    || value
                        .chars()
                        .any(|ch| matches!(ch, '\r' | '\n' | '\0' | '"'))
                {
                    return Err("Giá trị --contentRoot chứa ký tự không hợp lệ.".into());
                }
                if !is_absolute_path(std::path::Path::new(value)) {
                    return Err(
                        "Giá trị --contentRoot phải là đường dẫn tuyệt đối (đường dẫn tương đối phụ thuộc thư mục làm việc và sẽ trỏ sai chỗ).".into(),
                    );
                }
            }
            _ => unreachable!("the allow-list above has already narrowed this"),
        }
        index += 2;
    }
    Ok(())
}

/// Parse the raw Settings field into argv tokens, refusing anything outside the
/// allow-list before a process can be launched with it.
pub fn parse_extra_args(raw: &str) -> Result<Vec<String>, String> {
    let tokens = tokenize_extra_args(raw)?;
    validate_extra_args_tokens(&tokens)?;
    Ok(tokens)
}

/// Redacted form for logs and audit rows: switch names survive, values never do.
pub fn describe_extra_args(tokens: &[String]) -> String {
    if tokens.is_empty() {
        return "(none)".into();
    }
    let mut parts = Vec::with_capacity(tokens.len());
    let mut index = 0;
    while index < tokens.len() {
        if tokens[index].starts_with("--") {
            parts.push(tokens[index].clone());
            if ALLOWED_VALUE_FLAGS.contains(&tokens[index].to_ascii_lowercase().as_str())
                && index + 1 < tokens.len()
            {
                parts.push("<value>".into());
                index += 1;
            }
        } else {
            parts.push("<value>".into());
        }
        index += 1;
    }
    parts.join(" ")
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
    // The Settings form is not the only writer of this config: the CLI and a
    // restored config file can carry extra_args too. Enforce the same allow-list
    // at the boundary every backend uses before save_config.
    validate_extra_args_tokens(&config.server.extra_args).map_err(ConfigError::InvalidExtraArgs)?;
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

    #[test]
    fn extra_args_accept_only_the_three_field_flags_with_quoted_windows_paths() {
        let tokens = parse_extra_args(
            "--urls http://127.0.0.1:5233 --environment Development --contentroot \"D:\\wms\\server\"",
        )
        .expect("valid field configuration");
        assert_eq!(
            tokens,
            vec![
                "--urls",
                "http://127.0.0.1:5233",
                "--environment",
                "Development",
                "--contentroot",
                r"D:\wms\server",
            ]
        );
        assert_eq!(
            describe_extra_args(&tokens),
            "--urls <value> --environment <value> --contentroot <value>"
        );
    }

    #[test]
    fn extra_args_refuse_admin_verbs_unknown_flags_and_missing_values() {
        for raw in [
            "--migrate",
            "--create-admin",
            "--password secret",
            "-p secret",
            "--urls",
            "--urls --environment Development",
            "--environment '../Production'",
            "--contentroot relative\\path",
            "--contentroot \"D:\\unclosed",
        ] {
            assert!(parse_extra_args(raw).is_err(), "must refuse: {raw}");
        }
    }

    #[test]
    fn validate_config_enforces_the_allow_list_for_every_backend() {
        let mut config = valid();
        config.server.extra_args = vec!["--create-admin".into(), "--username".into()];
        let error = validate_config(&config, Some(Path::new(r"D:\pgdata-wms")))
            .expect_err("backend save must refuse admin verbs");
        assert!(error.to_string().contains("server extra arguments"));
    }
}
