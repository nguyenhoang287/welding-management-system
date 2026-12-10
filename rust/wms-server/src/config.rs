//! Server configuration, read from the environment.
//!
//! <para>The connection string is deliberately NOT defaulted outside
//! `WMS_ENVIRONMENT=Development` so a deployment never silently connects to the
//! wrong PostgreSQL cluster.</para>

#[derive(Debug, Clone)]
pub struct Config {
    pub database_url: String,
    pub bind: String,
    /// The directory holding `db/migrations`.
    pub migrations_dir: String,
    /// Whether this server accepts write routes (and export audit logging).
    /// ON by default; set `WMS_ENABLE_WRITES=false|0|no` for read-only
    /// maintenance mode.
    pub enable_writes: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("WMS_DATABASE_URL is not set. Set it, e.g. {0}")]
    Missing(String),
    #[error("{0}")]
    Invalid(String),
}

impl Config {
    /// The development connection string, spelled out so a developer can copy it.
    pub const DEV_DATABASE_URL: &'static str = "postgres://wms:wms@127.0.0.1:5433/wms";

    pub fn from_env() -> Result<Self, ConfigError> {
        let database_url = std::env::var("WMS_DATABASE_URL")
            .ok()
            .filter(|url| !url.trim().is_empty())
            .or_else(|| {
                let development = std::env::var("WMS_ENVIRONMENT")
                    .ok()
                    .is_some_and(|env| env.eq_ignore_ascii_case("Development"));
                development.then(|| Self::DEV_DATABASE_URL.to_string())
            })
            .ok_or_else(|| {
                ConfigError::Missing(
                    "WMS_DATABASE_URL=postgres://user:pass@host:5433/wms (the dev cluster is on 5433)"
                        .to_string(),
                )
            })?;

        let bind = std::env::var("WMS_BIND")
            .ok()
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| "127.0.0.1:5233".into());

        let migrations_dir = std::env::var("WMS_MIGRATIONS_DIR")
            .ok()
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| "db/migrations".into());

        let enable_writes = parse_enable_writes(std::env::var("WMS_ENABLE_WRITES").ok().as_deref());

        Ok(Self {
            database_url,
            bind,
            migrations_dir,
            enable_writes,
        })
    }

    /// True when the connection string points at port 5432, which on dev
    /// machines is often a stale PostgreSQL copy. Logged as a warning at boot.
    pub fn looks_like_the_stale_dev_port(&self) -> bool {
        self.database_url.contains(":5432/")
    }
}

/// Writes are enabled by default. Only an explicit `false`, `0`, or `no`
/// places the server in read-only maintenance mode.
pub fn parse_enable_writes(raw: Option<&str>) -> bool {
    let Some(value) = raw else {
        return true;
    };
    !matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "false" | "0" | "no"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_default_on_and_disable_only_explicitly() {
        assert!(parse_enable_writes(None));
        assert!(parse_enable_writes(Some("")));
        assert!(parse_enable_writes(Some("true")));
        assert!(parse_enable_writes(Some("1")));
        assert!(!parse_enable_writes(Some("false")));
        assert!(!parse_enable_writes(Some("FALSE")));
        assert!(!parse_enable_writes(Some("0")));
        assert!(!parse_enable_writes(Some(" no ")));
    }

    #[test]
    fn the_development_default_names_the_real_cluster() {
        assert!(Config::DEV_DATABASE_URL.contains(":5433/"));
        let config = Config {
            database_url: Config::DEV_DATABASE_URL.into(),
            bind: "127.0.0.1:0".into(),
            migrations_dir: "db/migrations".into(),
            enable_writes: true,
        };
        assert!(!config.looks_like_the_stale_dev_port());
    }

    #[test]
    fn the_stale_port_is_recognised() {
        let config = Config {
            database_url: "postgres://wms:wms@127.0.0.1:5432/wms".into(),
            bind: "127.0.0.1:0".into(),
            migrations_dir: "db/migrations".into(),
            enable_writes: false,
        };
        assert!(config.looks_like_the_stale_dev_port());
    }
}
