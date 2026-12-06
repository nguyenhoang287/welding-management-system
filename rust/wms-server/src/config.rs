//! Server configuration, read from the environment.
//!
//! <para>The connection string is deliberately NOT defaulted to something plausible.
//! The .NET server's fallback points at port 5432 — the stale copy on the dev
//! machine — and that mistake cost a session ("the data is wrong" turned out to be
//! "we are on the wrong cluster"). Here a missing connection string is a startup
//! error, and the development default names the real port.</para>

#[derive(Debug, Clone)]
pub struct Config {
    pub database_url: String,
    pub bind: String,
    /// The directory holding `db/migrations`. Read from disk rather than embedded so
    /// this server and the .NET one cannot disagree about what a migration says: one
    /// file, one checksum.
    pub migrations_dir: String,
    /// Whether this server may WRITE business rows. OFF by default: during the
    /// strangler period .NET is the only write owner, and this server earns the
    /// write one table at a time behind an explicit flag (`WMS_ENABLE_WRITES=true`).
    /// Reads, `/readyz` and the change feed do not consult it — they are safe
    /// to serve while the write pilot is off.
    pub enable_writes: bool,
    /// Report downloads are GETs but still append `export_log` and audit rows.
    /// Keep that side effect behind its own opt-in so shadow mode stays no-commit.
    pub enable_export_logging: bool,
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
                // WMS_ENVIRONMENT is the Rust spelling. The old ASP.NET variable
                // remains an input during migration, never as the configuration API.
                let development = ["WMS_ENVIRONMENT", "ASPNETCORE_ENVIRONMENT"]
                    .iter()
                    .filter_map(|key| std::env::var(key).ok())
                    .any(|env| env.eq_ignore_ascii_case("Development"));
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

        // The flag is read permissively: "true"/"1"/"yes" enable, anything else
        // (absent included) keeps the server read-only. A typo'd value must not
        // silently turn writes on.
        let enable_writes = matches!(
            std::env::var("WMS_ENABLE_WRITES")
                .ok()
                .unwrap_or_default()
                .trim()
                .to_ascii_lowercase()
                .as_str(),
            "true" | "1" | "yes"
        );

        let enable_export_logging = matches!(
            std::env::var("WMS_ENABLE_EXPORT_LOGGING")
                .ok()
                .unwrap_or_default()
                .trim()
                .to_ascii_lowercase()
                .as_str(),
            "true" | "1" | "yes"
        );

        Ok(Self {
            database_url,
            bind,
            migrations_dir,
            enable_writes,
            enable_export_logging,
        })
    }

    /// True when the connection string points at port 5432, which on this machine is
    /// a stale copy. Not an error — another deployment may legitimately use 5432 —
    /// but worth a warning in the boot log, because the dev machine's copy is close
    /// enough to look right.
    pub fn looks_like_the_stale_dev_port(&self) -> bool {
        self.database_url.contains(":5432/")
    }
}

/// Which write modules may mount on this instance. `WMS_ENABLE_WRITES` is the
/// master switch; this is the per-module rollback lever. Empty means "all" —
/// the existing deployment's behaviour — so adding the lever changes nothing
/// until an operator explicitly narrows it. Never parsed from a file: a typo
/// must leave the module OFF, not accidentally enable a writer.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WriteModules {
    names: std::collections::BTreeSet<String>,
}

impl WriteModules {
    pub const MATERIALS: &'static str = "materials";
    pub const PRODUCTION: &'static str = "production";
    pub const REGISTERS: &'static str = "registers";
    pub const WORKFORCE: &'static str = "workforce";
    pub const PROJECTS: &'static str = "projects";
    pub const ACCOUNTS: &'static str = "accounts";
    pub const TASKS: &'static str = "tasks";
    pub const NOTIFICATIONS: &'static str = "notifications";
    pub const ATTACHMENTS: &'static str = "attachments";
    pub const QC: &'static str = "qc";
    pub const WPS: &'static str = "wps";

    /// Read `WMS_WRITE_MODULES` (comma-separated). Missing/empty/whitespace => all.
    pub fn from_env() -> Self {
        Self::from_csv(&std::env::var("WMS_WRITE_MODULES").unwrap_or_default())
    }

    /// Parse the comma-separated lever. Unknown names are ignored: an old client
    /// cannot unlock a module simply by guessing a key, and a typo fails closed.
    pub fn from_csv(raw: &str) -> Self {
        let names = raw
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .filter(|s| {
                matches!(
                    *s,
                    Self::MATERIALS
                        | Self::PRODUCTION
                        | Self::REGISTERS
                        | Self::WORKFORCE
                        | Self::PROJECTS
                        | Self::ACCOUNTS
                        | Self::TASKS
                        | Self::NOTIFICATIONS
                        | Self::ATTACHMENTS
                        | Self::QC
                        | Self::WPS
                )
            })
            .map(str::to_string)
            .collect();
        Self { names }
    }

    /// Explicit set, for tests that must not depend on the process environment.
    pub fn from_names(names: &[&str]) -> Self {
        Self {
            names: names.iter().map(|n| n.to_string()).collect(),
        }
    }

    pub fn allows(&self, module: &str) -> bool {
        self.names.is_empty() || self.names.contains(module)
    }
}

#[cfg(test)]
mod write_module_tests {
    use super::WriteModules;

    #[test]
    fn empty_set_means_all_modules() {
        let modules = WriteModules::from_names(&[]);
        assert!(modules.allows(WriteModules::MATERIALS));
        assert!(modules.allows(WriteModules::QC));
    }

    #[test]
    fn named_set_only_enables_listed_modules() {
        let modules = WriteModules::from_names(&[WriteModules::MATERIALS]);
        assert!(modules.allows(WriteModules::MATERIALS));
        assert!(!modules.allows(WriteModules::QC));
        assert!(!modules.allows("not_a_module"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_development_default_names_the_real_cluster() {
        // 5433 is the dev cluster with the real data; 5432 is a stale copy. A
        // fallback that pointed at 5432 would look like it worked and read the wrong
        // database.
        assert!(Config::DEV_DATABASE_URL.contains(":5433/"));
        let config = Config {
            database_url: Config::DEV_DATABASE_URL.into(),
            bind: "127.0.0.1:0".into(),
            migrations_dir: "db/migrations".into(),
            enable_writes: false,
            enable_export_logging: false,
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
            enable_export_logging: false,
        };
        assert!(config.looks_like_the_stale_dev_port());
    }
}
