use std::path::PathBuf;

use crate::manager::path::{is_absolute_path, is_within, lexical_normalize};

#[derive(Debug, Clone, PartialEq)]
pub struct BackupRequest {
    pub output_directory: PathBuf,
    pub file_name: String,
    pub postgres_data_directory: Option<PathBuf>,
    pub configured_pg_dump: PathBuf,
    pub requested_pg_dump: PathBuf,
    pub production_backup_allowed: bool,
    pub has_production_marker: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum BackupDecision {
    Allow {
        output_path: PathBuf,
        pg_dump: PathBuf,
    },
    Reject(&'static str),
}

/// Both a trusted output root and the configured pg_dump are mandatory. A caller
/// cannot redirect a backup into PGDATA or substitute an arbitrary executable by
/// passing a different path through the command line or UI.
pub fn decide_backup(request: &BackupRequest) -> BackupDecision {
    if !request.production_backup_allowed && request.has_production_marker {
        return BackupDecision::Reject("Production backup requires explicit operator consent.");
    }
    if !is_absolute_path(&request.output_directory) {
        return BackupDecision::Reject("Backup output directory must be absolute.");
    }
    let Some(stem) = request.file_name.strip_suffix(".dump") else {
        return BackupDecision::Reject("Backup file name must end with .dump.");
    };
    if !stem.is_ascii()
        || stem.is_empty()
        || stem
            .chars()
            .any(|c| !c.is_ascii_alphanumeric() && !matches!(c, '-' | '_'))
    {
        return BackupDecision::Reject(
            "Backup file name may contain only ASCII letters, digits, '-' and '_' before .dump.",
        );
    }
    let output_path = lexical_normalize(&request.output_directory.join(&request.file_name));
    if request
        .postgres_data_directory
        .as_ref()
        .is_some_and(|data| is_within(&output_path, data) || is_within(data, &output_path))
    {
        return BackupDecision::Reject(
            "Backup output must be outside the PostgreSQL data directory.",
        );
    }
    if request.output_directory.file_name().is_none()
        || request.output_directory.components().next().is_none()
    {
        return BackupDecision::Reject(
            "Backup output must name a directory below a filesystem root.",
        );
    }
    let configured = lexical_normalize(&request.configured_pg_dump);
    let requested = lexical_normalize(&request.requested_pg_dump);
    if !is_absolute_path(&configured)
        || configured != requested
        || configured.file_name().and_then(|name| name.to_str()) != Some("pg_dump.exe")
    {
        return BackupDecision::Reject("Backup executable must be the configured pg_dump.exe.");
    }
    BackupDecision::Allow {
        output_path,
        pg_dump: configured,
    }
}

pub const PRODUCTION_DATABASE: &str = "wms";
/// Restores are only ever allowed into this disposable database namespace.
pub const RESTORE_DATABASE_PREFIX: &str = "wms_restore_";

#[derive(Debug, Clone, PartialEq)]
pub struct RestoreRequest {
    pub backup_path: PathBuf,
    pub target_database: String,
    pub configured_pg_restore: PathBuf,
    pub requested_pg_restore: PathBuf,
    pub postgres_data_directory: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum RestoreDecision {
    Allow {
        backup_path: PathBuf,
        target_database: String,
        pg_restore: PathBuf,
    },
    Reject(&'static str),
}

/// A restore never targets production and never reuses an arbitrary executable.
/// The target must be an explicitly named clone database, so a mistyped command
/// cannot overwrite `wms` even with operator confirmation.
pub fn decide_restore(request: &RestoreRequest) -> RestoreDecision {
    if !is_absolute_path(&request.backup_path) {
        return RestoreDecision::Reject("Backup file path must be absolute.");
    }
    let Some(stem) = request
        .backup_path
        .file_name()
        .and_then(|name| name.to_str())
    else {
        return RestoreDecision::Reject("Backup file name is not valid Unicode.");
    };
    let Some(stem) = stem.strip_suffix(".dump") else {
        return RestoreDecision::Reject("Backup file must end with .dump.");
    };
    if stem.is_empty()
        || !stem.is_ascii()
        || stem
            .chars()
            .any(|c| !c.is_ascii_alphanumeric() && !matches!(c, '-' | '_'))
    {
        return RestoreDecision::Reject(
            "Backup file name may contain only ASCII letters, digits, '-' and '_'.",
        );
    }
    if request
        .postgres_data_directory
        .as_ref()
        .is_some_and(|data| is_within(&request.backup_path, data))
    {
        return RestoreDecision::Reject(
            "Backup file must be outside the PostgreSQL data directory.",
        );
    }
    let target = request.target_database.trim();
    if target.eq_ignore_ascii_case(PRODUCTION_DATABASE) {
        return RestoreDecision::Reject(
            "Production restore is disabled; restore into a clone database instead.",
        );
    }
    if !target.starts_with(RESTORE_DATABASE_PREFIX)
        || target.len() > 63
        || !target.is_ascii()
        || !target
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        return RestoreDecision::Reject(
            "Restore target must be an ASCII clone database named wms_restore_*.",
        );
    }
    let configured = lexical_normalize(&request.configured_pg_restore);
    let requested = lexical_normalize(&request.requested_pg_restore);
    if !is_absolute_path(&configured)
        || configured != requested
        || configured.file_name().and_then(|name| name.to_str()) != Some("pg_restore.exe")
    {
        return RestoreDecision::Reject(
            "Restore executable must be the configured pg_restore.exe.",
        );
    }
    RestoreDecision::Allow {
        backup_path: lexical_normalize(&request.backup_path),
        target_database: target.to_string(),
        pg_restore: configured,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn fixture() -> BackupRequest {
        BackupRequest {
            output_directory: r"D:\WMS\backups".into(),
            file_name: "wms_2026-11-25_10-00-00.dump".into(),
            postgres_data_directory: Some(r"D:\pgdata-wms".into()),
            configured_pg_dump: r"C:\Program Files\PostgreSQL\17\bin\pg_dump.exe".into(),
            requested_pg_dump: r"C:\Program Files\PostgreSQL\17\bin\pg_dump.exe".into(),
            production_backup_allowed: false,
            has_production_marker: false,
        }
    }

    #[test]
    fn safe_path_and_configured_tool_are_allowed() {
        let request = fixture();
        let BackupDecision::Allow {
            output_path,
            pg_dump,
        } = decide_backup(&request)
        else {
            panic!("a safe backup must be allowed");
        };
        assert_eq!(
            output_path,
            Path::new(r"D:\WMS\backups\wms_2026-11-25_10-00-00.dump")
        );
        assert_eq!(
            pg_dump,
            Path::new(r"C:\Program Files\PostgreSQL\17\bin\pg_dump.exe")
        );
    }

    #[test]
    fn production_marker_requires_explicit_consent() {
        let mut request = fixture();
        request.has_production_marker = true;
        assert!(matches!(decide_backup(&request), BackupDecision::Reject(_)));
        request.production_backup_allowed = true;
        assert!(matches!(
            decide_backup(&request),
            BackupDecision::Allow { .. }
        ));
    }

    #[test]
    fn traversal_absolute_outputs_and_substituted_tools_are_refused() {
        for name in [
            "../x.dump",
            "..\\x.dump",
            "C:\\x.dump",
            "wms.dump.exe",
            "wms dump.dump",
        ] {
            let mut request = fixture();
            request.file_name = name.into();
            assert!(
                matches!(decide_backup(&request), BackupDecision::Reject(_)),
                "{name}"
            );
        }
        let mut request = fixture();
        request.requested_pg_dump = r"C:\tools\rogue.exe".into();
        assert!(matches!(decide_backup(&request), BackupDecision::Reject(_)));
        request = fixture();
        request.output_directory = "backups".into();
        assert!(matches!(decide_backup(&request), BackupDecision::Reject(_)));
    }

    #[test]
    fn pgdata_and_its_ancestors_are_not_valid_output_locations() {
        let mut request = fixture();
        request.output_directory = r"D:\pgdata-wms\base".into();
        assert!(matches!(decide_backup(&request), BackupDecision::Reject(_)));
        request = fixture();
        request.output_directory = r"D:\".into();
        request.file_name = "pgdata-wms.dump".into();
        assert!(matches!(decide_backup(&request), BackupDecision::Reject(_)));
    }

    #[test]
    fn restore_is_clone_only_and_uses_the_configured_binary() {
        let base = RestoreRequest {
            backup_path: r"D:\WMS\backups\wms_2026-11-25_10-00-00.dump".into(),
            target_database: "wms_restore_check".into(),
            configured_pg_restore: r"C:\Program Files\PostgreSQL\17\bin\pg_restore.exe".into(),
            requested_pg_restore: r"C:\Program Files\PostgreSQL\17\bin\pg_restore.exe".into(),
            postgres_data_directory: Some(r"D:\pgdata-wms".into()),
        };
        assert!(matches!(
            decide_restore(&base),
            RestoreDecision::Allow { .. }
        ));

        for target in ["wms", "WMS", "public", "wms_", "wms_restore_x;DROP", ""] {
            let mut request = base.clone();
            request.target_database = target.into();
            assert!(
                matches!(decide_restore(&request), RestoreDecision::Reject(_)),
                "{target}"
            );
        }
        let mut request = base.clone();
        request.requested_pg_restore = r"C:\tools\rogue.exe".into();
        assert!(matches!(
            decide_restore(&request),
            RestoreDecision::Reject(_)
        ));
        let mut request = base.clone();
        request.backup_path = r"D:\pgdata-wms\wms_2026-11-25_10-00-00.dump".into();
        assert!(matches!(
            decide_restore(&request),
            RestoreDecision::Reject(_)
        ));
        request = base.clone();
        request.backup_path = r"..\wms_2026-11-25_10-00-00.dump".into();
        assert!(matches!(
            decide_restore(&request),
            RestoreDecision::Reject(_)
        ));
    }
}
