//! Native file import/export helpers shared by the screens.
//!
//! <para>Reports used to write themselves into `%TEMP%` while register exports
//! opened Save As. One action must behave the same everywhere: fetch the bytes,
//! ask where to put them, then write only that chosen path.</para>

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use dioxus::prelude::*;
use wms_api::{ApiFailure, WmsApi};

/// The folder the save dialog starts in. A workshop user should not have to
/// navigate out of the source tree just because that was the process's working
/// directory when the desktop was launched.
fn documents_directory() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .filter(|home| !home.as_os_str().is_empty())
        .map(|home| home.join("Documents"))
        .filter(|folder| folder.is_dir())
        .unwrap_or_else(std::env::temp_dir)
}

/// A server name is a suggested name, never a path. Proxies and future report
/// builders may send one, so strip both Windows and Unix separators before a
/// native dialog sees it.
fn suggested_file_name(name: &str) -> String {
    let name = Path::new(name)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("download");
    let cleaned = name
        .chars()
        .filter(|character| {
            !matches!(
                character,
                '/' | '\\' | ':' | '<' | '>' | '"' | '|' | '?' | '*'
            )
        })
        .collect::<String>()
        .trim()
        .to_string();
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        "download".into()
    } else {
        cleaned
    }
}

/// The workbook/report formats offered by the native Save As dialog.
fn file_filter(name: &str) -> (&'static str, &'static [&'static str]) {
    match Path::new(name)
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "xlsx" | "xlsm" => ("Excel workbook", &["xlsx", "xlsm"]),
        "pdf" => ("PDF document", &["pdf"]),
        "docx" => ("Word document", &["docx"]),
        _ => ("All files", &["*"]),
    }
}

/// The last path a user chooses, so the next export starts beside the previous
/// one. Each screen owns a separate signal: a QC report and a register workbook
/// do not belong to the same task or necessarily the same folder.
#[derive(Clone, Default)]
pub struct ExportFolder(pub Option<PathBuf>);

/// Ask where a downloaded report/workbook belongs, then write it there.
///
/// <para>The dialog is asynchronous so the UI can keep painting and show that a
/// request is in flight. Cancelling is a normal outcome and produces no error;
/// the caller reloads the buttons exactly as it does after a completed save.</para>
pub fn save_download(
    api: Arc<WmsApi>,
    path: String,
    folder: Signal<ExportFolder>,
    busy: Signal<bool>,
    on_notice: EventHandler<String>,
    on_error: EventHandler<String>,
) {
    spawn(async move {
        save_download_inner(api, path, folder, busy, on_notice, on_error).await;
    });
}

async fn save_download_inner(
    api: Arc<WmsApi>,
    path: String,
    mut folder: Signal<ExportFolder>,
    mut busy: Signal<bool>,
    on_notice: EventHandler<String>,
    on_error: EventHandler<String>,
) {
    busy.set(true);
    let result = api.download_file(&path).await;
    let saved = match result {
        Ok((name, bytes)) => {
            let name = suggested_file_name(&name);
            let (filter_name, extensions) = file_filter(&name);
            let mut dialog = rfd::AsyncFileDialog::new()
                .set_title("Save report")
                .set_file_name(&name)
                .add_filter(filter_name, extensions);
            if let Some(previous) = folder().0 {
                dialog = dialog.set_directory(previous);
            } else {
                dialog = dialog.set_directory(documents_directory());
            }
            let Some(chosen) = dialog.save_file().await else {
                busy.set(false);
                return;
            };
            let chosen = chosen.path().to_path_buf();
            let written = write_chosen_file(&chosen, &bytes).map_err(|error| {
                ApiFailure::Invalid(format!(
                    "The file could not be written to {}: {error}",
                    chosen.display()
                ))
            });
            match written {
                Ok(()) => {
                    folder.set(ExportFolder(
                        chosen
                            .parent()
                            .filter(|parent| !parent.as_os_str().is_empty())
                            .map(Path::to_path_buf),
                    ));
                    Ok(format!("Saved {} to {}", name, chosen.display()))
                }
                Err(error) => Err(error),
            }
        }
        Err(error) => Err(error),
    };
    busy.set(false);
    match saved {
        Ok(message) => on_notice.call(message),
        Err(error) => on_error.call(error.to_string()),
    }
}

/// Rename an imported workbook without pretending it is a path. The UI shows
/// the actual selected path and posts only this safe name to the multipart API.
pub fn import_file_name(path: &Path) -> String {
    path.file_name()
        .and_then(|name| name.to_str())
        .map(suggested_file_name)
        .unwrap_or_else(|| "import.xlsx".into())
}

/// Write bytes to a test directory without going through a native dialog.
///
/// Kept separate from [`save_download`] so tests can exercise the actual write
/// without opening a window on a build agent.
pub fn write_chosen_file(target: &Path, bytes: &[u8]) -> io::Result<()> {
    std::fs::write(target, bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_server_file_name_cannot_escape_the_save_folder() {
        for supplied in [
            "../../secret.xlsx",
            r"..\..\secret.xlsx",
            r"C:\reports\secret.xlsx",
            "/tmp/secret.xlsx",
        ] {
            let name = suggested_file_name(supplied);
            assert_eq!(name, "secret.xlsx", "{supplied}");
            assert!(!Path::new(&name).is_absolute());
            assert_eq!(Path::new(&name).components().count(), 1);
        }
    }

    #[test]
    fn an_unsafe_or_empty_name_still_gets_a_plain_fallback() {
        for supplied in ["", ".", "..", "..\\", "   ", "<>|"] {
            assert_eq!(suggested_file_name(supplied), "download", "{supplied:?}");
        }
    }

    #[test]
    fn each_report_format_gets_its_own_filter() {
        assert_eq!(
            file_filter("report.xlsx"),
            ("Excel workbook", &["xlsx", "xlsm"] as &[&str])
        );
        assert_eq!(
            file_filter("report.PDF"),
            ("PDF document", &["pdf"] as &[&str])
        );
        assert_eq!(
            file_filter("report.docx"),
            ("Word document", &["docx"] as &[&str])
        );
        assert_eq!(file_filter("report"), ("All files", &["*"] as &[&str]));
    }

    #[test]
    fn the_chosen_file_receives_the_downloaded_bytes() {
        let root = std::env::temp_dir().join(format!("wms-file-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        let target = root.join("report.xlsx");
        write_chosen_file(&target, b"workbook").unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"workbook");
        std::fs::remove_dir_all(root).unwrap();
    }
}
