//! A complete backup binds the PostgreSQL snapshot and its immutable WPS blobs.
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sqlx_core::connection::ConnectOptions;
use sqlx_core::query::query;
use sqlx_core::query_scalar::query_scalar;
use sqlx_core::row::Row;
use sqlx_postgres::PgConnectOptions;
use wms_core::manager::config::PostgresConfig;

use super::{backup_sha256, run_tool};
use crate::{Error, Result};

const MANIFEST: &str = "manifest.json";
const FILES: &str = "files";

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
struct Blob {
    sha256: String,
    size: u64,
}

#[derive(Debug, Deserialize, Serialize)]
pub(super) struct Manifest {
    version: u32,
    dump_sha256: String,
    blobs: BTreeMap<String, Blob>,
}

// Reserved name, so moving or losing the manifest cannot turn a complete
// backup into a successful database-only verification.
pub(super) fn is_bundled(dump: &Path) -> bool {
    dump.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.starts_with("wms-v1-bundle_"))
}

struct Staged(Option<PathBuf>);

impl Staged {
    fn new(path: PathBuf) -> Result<Self> {
        fs::create_dir(&path)?;
        Ok(Self(Some(path)))
    }

    fn path(&self) -> &Path {
        self.0.as_deref().expect("staging directory is active")
    }

    fn publish(mut self, destination: &Path) -> Result<()> {
        fs::rename(self.path(), destination)?;
        self.0 = None;
        Ok(())
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        if let Some(path) = &self.0 {
            let _ = fs::remove_dir_all(path);
        }
    }
}

fn checked_relative(rel: &str, blob: &Blob) -> Result<()> {
    let error = || Error::Message(format!("Invalid WPS blob path or SHA-256: {rel}"));
    let [dir, project, prefix, file]: [&str; 4] = rel
        .split('/')
        .collect::<Vec<_>>()
        .try_into()
        .map_err(|_| error())?;
    let (stem, ext) = file.rsplit_once('.').ok_or_else(error)?;
    if dir != "wps"
        || !project
            .parse::<i64>()
            .is_ok_and(|id| id > 0 && id.to_string() == project)
        || blob.sha256.len() != 64
        || !blob
            .sha256
            .bytes()
            .all(|ch| ch.is_ascii_digit() || (b'a'..=b'f').contains(&ch))
        || prefix != &blob.sha256[..2]
        || stem != blob.sha256
        || ext.is_empty()
        || ext.len() > 8
        || !ext.bytes().all(|ch| ch.is_ascii_alphanumeric())
    {
        return Err(error());
    }
    Ok(())
}

fn verify_file(path: &Path, blob: &Blob) -> Result<()> {
    if fs::metadata(path)?.len() != blob.size || backup_sha256(path)? != blob.sha256 {
        return Err(Error::Message(format!(
            "WPS blob size or SHA-256 does not match: {}",
            path.display()
        )));
    }
    Ok(())
}

fn transfer_blobs(
    blobs: &BTreeMap<String, Blob>,
    source: Option<&Path>,
    target: Option<&Path>,
) -> Result<()> {
    if blobs.is_empty() {
        return Ok(());
    }
    let source = source
        .ok_or("WMS_FILE_ROOT is required to back up the WPS files referenced by this database.")?
        .canonicalize()?;
    for (rel, blob) in blobs {
        checked_relative(rel, blob)?;
        let from = source.join(rel).canonicalize().map_err(|err| {
            Error::Message(format!(
                "WPS blob referenced by the backup is missing: {rel} ({err})."
            ))
        })?;
        if !from.starts_with(&source) || !from.is_file() {
            return Err(Error::Message(format!(
                "WPS blob is not a file inside the store: {rel}"
            )));
        }
        if let Some(target) = target {
            let to = target.join(rel);
            fs::create_dir_all(to.parent().expect("blob has a parent"))?;
            fs::copy(&from, &to)?;
            verify_file(&to, blob)?;
        } else {
            verify_file(&from, blob)?;
        }
    }
    Ok(())
}

pub(super) fn create(
    output: &Path,
    config: &PostgresConfig,
    database: &str,
    dump: Command,
) -> Result<(PathBuf, String, i64)> {
    // CLI commands enter from a Tokio runtime and UI actions from its blocking
    // pool. Own the snapshot runtime on a plain thread in either case.
    std::thread::scope(|scope| {
        scope
            .spawn(move || create_sync(output, config, database, dump))
            .join()
            .map_err(|_| Error::Message("The backup worker stopped unexpectedly.".into()))?
    })
}

fn create_sync(
    output: &Path,
    config: &PostgresConfig,
    database: &str,
    mut dump: Command,
) -> Result<(PathBuf, String, i64)> {
    let folder = output.with_extension("wms-backup");
    let stage = Staged::new(output.with_extension("wms-backup.part"))?;
    let file_name = output.file_name().ok_or("Invalid backup path.")?;
    let temp_dump = stage.path().join(file_name);
    let files = stage.path().join(FILES);
    let root = std::env::var_os("WMS_FILE_ROOT")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from);
    if root.as_ref().is_some_and(|path| !path.is_absolute()) {
        return Err("WMS_FILE_ROOT must be an absolute path for backups.".into());
    }

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let blobs = rt.block_on(async {
        let mut opts = PgConnectOptions::new()
            .host(config.host.trim())
            .port(config.port)
            .username(config.username.trim())
            .database(database);
        if let Ok(password) = std::env::var("PGPASSWORD") {
            opts = opts.password(&password);
        }
        let mut conn = tokio::time::timeout(Duration::from_secs(15), opts.connect())
            .await
            .map_err(|_| Error::Message("Timed out opening the backup snapshot.".into()))??;
        query("SET statement_timeout = 60000")
            .execute(&mut conn)
            .await?;
        query("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")
            .execute(&mut conn)
            .await?;
        let snapshot: String = query_scalar("SELECT pg_export_snapshot()")
            .fetch_one(&mut conn)
            .await?;
        let has_wps_table: bool = query_scalar("SELECT to_regclass('public.wps_file') IS NOT NULL")
            .fetch_one(&mut conn)
            .await?;
        let mut blobs = BTreeMap::new();
        if has_wps_table {
            let rows = query("SELECT rel_path, sha256, size_bytes FROM public.wps_file")
                .fetch_all(&mut conn)
                .await?;
            for row in rows {
                let rel: String = row.try_get("rel_path")?;
                let size: i32 = row.try_get("size_bytes")?;
                let blob = Blob {
                    sha256: row.try_get("sha256")?,
                    size: u64::try_from(size)
                        .map_err(|_| Error::Message("Negative WPS file size.".into()))?,
                };
                checked_relative(&rel, &blob)?;
                if blobs
                    .insert(rel, blob.clone())
                    .is_some_and(|old| old != blob)
                {
                    return Err(Error::Message(
                        "Conflicting metadata for a WPS blob.".into(),
                    ));
                }
            }
        }

        // pg_dump imports the exact snapshot used to enumerate file metadata.
        // Keep the exporting connection alive until pg_dump is done.
        // Pass the file handle instead of a CLI path. The PostgreSQL
        // executable can otherwise hit Win32 MAX_PATH in a nested bundle.
        dump.arg("--snapshot")
            .arg(snapshot)
            .stdout(std::process::Stdio::from(fs::File::create(&temp_dump)?));
        let status = run_tool(dump, "pg_dump")?;
        if !status.success() {
            return Err(Error::Message(format!("pg_dump failed with {status}.")));
        }
        query("ROLLBACK").execute(&mut conn).await?;
        Ok::<_, Error>(blobs)
    })?;

    transfer_blobs(&blobs, root.as_deref(), Some(&files))?;
    let manifest = Manifest {
        version: 1,
        dump_sha256: backup_sha256(&temp_dump)?,
        blobs,
    };
    let manifest_path = stage.path().join(MANIFEST);
    fs::write(&manifest_path, serde_json::to_vec_pretty(&manifest)?)?;
    let sha256 = backup_sha256(&manifest_path)?;
    let bytes = manifest
        .blobs
        .values()
        .try_fold(fs::metadata(&temp_dump)?.len(), |n, item| {
            n.checked_add(item.size).ok_or("Backup size overflow.")
        })?;
    let bytes = i64::try_from(bytes).map_err(|_| "Backup size overflow.")?;
    stage.publish(&folder)?;
    Ok((folder.join(file_name), sha256, bytes))
}

pub(super) fn verified(dump: &Path, expected: &str) -> Result<Option<Manifest>> {
    let folder = dump.parent().ok_or("Backup has no containing directory.")?;
    let bytes = fs::read(folder.join(MANIFEST))?;
    use sha2::{Digest, Sha256};
    if hex::encode(Sha256::digest(&bytes)) != expected {
        return Ok(None);
    }
    let manifest: Manifest = serde_json::from_slice(&bytes)?;
    if manifest.version != 1 || backup_sha256(dump)? != manifest.dump_sha256 {
        return Ok(None);
    }
    transfer_blobs(&manifest.blobs, Some(&folder.join(FILES)), None)?;
    Ok(Some(manifest))
}

pub(super) fn restore_files(dump: &Path, target: &str, manifest: &Manifest) -> Result<PathBuf> {
    let bundle = dump.parent().ok_or("Backup has no containing directory.")?;
    let backup_root = bundle
        .parent()
        .ok_or("Backup bundle has no parent directory.")?;
    let final_root = backup_root.join(format!("{target}.files"));
    if final_root.exists() {
        return Err("The clone WPS store already exists; refusing to overwrite it.".into());
    }
    let stage = Staged::new(backup_root.join(format!("{target}.files.part")))?;
    transfer_blobs(
        &manifest.blobs,
        Some(&bundle.join(FILES)),
        Some(stage.path()),
    )?;
    stage.publish(&final_root)?;
    Ok(final_root)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    #[test]
    fn referenced_files_are_required_and_verified() {
        let temp = tempfile::tempdir().unwrap();
        let blob = Blob {
            sha256: hex::encode(Sha256::digest(b"%PDF-fixture")),
            size: 12,
        };
        let rel = format!("wps/7/{}/{}.pdf", &blob.sha256[..2], blob.sha256);
        let root = temp.path().join("source");
        let path = root.join(&rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let files = BTreeMap::from([(rel.clone(), blob.clone())]);
        let target = temp.path().join("target");
        assert!(transfer_blobs(&files, None, Some(&target)).is_err());
        assert!(transfer_blobs(&files, Some(&root), Some(&target)).is_err());
        fs::write(&path, b"%PDF-fixture").unwrap();
        transfer_blobs(&files, Some(&root), Some(&target)).unwrap();
        assert_eq!(fs::read(target.join(&rel)).unwrap(), b"%PDF-fixture");
        fs::write(target.join(&rel), b"%PDF-invalid").unwrap();
        assert!(transfer_blobs(&files, Some(&target), None).is_err());
        assert!(
            checked_relative(
                &format!("wps/../{}/{}.pdf", &blob.sha256[..2], blob.sha256),
                &blob
            )
            .is_err()
        );
    }

    #[test]
    fn manifest_binds_dump_and_cannot_be_omitted_for_a_bundle() {
        let temp = tempfile::tempdir().unwrap();
        let dump = temp.path().join("wms-v1-bundle_fixture.dump");
        let manifest_path = temp.path().join(MANIFEST);
        fs::write(&dump, b"database").unwrap();
        assert!(is_bundled(&dump));
        assert!(!is_bundled(&temp.path().join("wms_bundle_legacy.dump")));
        assert!(verified(&dump, "never-matches").is_err());
        let manifest = Manifest {
            version: 1,
            dump_sha256: backup_sha256(&dump).unwrap(),
            blobs: BTreeMap::new(),
        };
        fs::write(&manifest_path, serde_json::to_vec(&manifest).unwrap()).unwrap();
        let expected = backup_sha256(&manifest_path).unwrap();
        assert!(verified(&dump, &expected).unwrap().is_some());
        fs::write(&dump, b"changed-dump").unwrap();
        assert!(verified(&dump, &expected).unwrap().is_none());
    }
}
