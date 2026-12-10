//! Shared loading, filter, weld-map import, and outbox replay helpers for
//! Production and Weld Map screens.

use std::sync::Arc;

use dioxus::prelude::*;
use wms_api::{ApiFailure, WmsApi};
use wms_contract::{JointProductionDto, RecordStageRequest, registers::WeldMapImportReport};
use wms_storage::SqliteStore;
use wms_sync::{OutboxStatus, SyncStore};

use crate::pending::apply_optimistically;
use crate::production_sheet;

/// Server page cap; both Production and Weld Map request one full page and
/// explicitly warn when a project exceeds this limit.
pub(super) const PAGE_SIZE: i32 = 1000;

/// Filter chip on the Production board.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Filter {
    All,
    NeedsAction,
    Failed,
    Stalled,
}

impl Filter {
    pub(super) fn label(self) -> &'static str {
        match self {
            Filter::All => "All",
            Filter::NeedsAction => "Needs action",
            Filter::Failed => "Failed",
            Filter::Stalled => "Stalled",
        }
    }

    pub(super) fn matches(self, row: &JointProductionDto, today: chrono::NaiveDate) -> bool {
        match self {
            Filter::All => true,
            Filter::NeedsAction => !row.all_passed && !row.any_failed,
            Filter::Failed => row.any_failed,
            Filter::Stalled => production_sheet::is_stalled(row, today),
        }
    }
}

pub(super) fn production_path(project_code: &str) -> String {
    format!(
        "/api/v1/projects/{}/joint-production",
        urlencoding::encode(project_code)
    )
}

pub(super) fn weld_map_path(project_code: &str) -> String {
    format!(
        "/api/v1/projects/{}/weld-map-rows",
        urlencoding::encode(project_code)
    )
}

#[cfg(test)]
pub(super) fn weld_map_import_path(project_code: &str) -> String {
    format!("{}:import", weld_map_path(project_code))
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum LoadFailure {
    Forbidden,
    Refused,
}

impl LoadFailure {
    pub(super) fn classify(failure: &ApiFailure) -> Self {
        if failure.status() == Some(403) {
            Self::Forbidden
        } else {
            Self::Refused
        }
    }
}

pub(super) fn import_notice(report: &WeldMapImportReport) -> String {
    let mut message = if report.row_count == 0 {
        format!(
            "The workbook carried no rows: nothing was imported from '{}'.",
            report.source_name
        )
    } else {
        format!(
            "Imported {} row(s) from '{}' (sheet '{}') as batch #{}.",
            report.row_count, report.source_name, report.sheet_name, report.batch_id
        )
    };
    if !report.warnings.is_empty() {
        message.push(' ');
        message.push_str(&report.warnings.join(" "));
    }
    message
}

pub(super) fn import_failure_message(failure: &ApiFailure) -> String {
    let Some(error) = failure.error() else {
        return failure.to_string();
    };
    if error.row_errors.is_empty() {
        return error.message.clone();
    }
    let mut rows: Vec<(&String, &String)> = error.row_errors.iter().collect();
    rows.sort_by_key(|(row, _)| row.parse::<i32>().unwrap_or(i32::MAX));
    let detail = rows
        .iter()
        .map(|(row, reason)| format!("row {row}: {reason}"))
        .collect::<Vec<_>>()
        .join("; ");
    format!("{} {detail}", error.message)
}

/// Online-only weld-map workbook import: picker runs on UI thread, upload runs
/// in an async task.
pub(super) fn import_weld_map(
    api: Arc<WmsApi>,
    store: Arc<SqliteStore>,
    project_code: String,
    on_notice: EventHandler<String>,
    on_error: EventHandler<String>,
    mut reload: Signal<u32>,
    mut importing: Signal<bool>,
) {
    let Some(picked) = rfd::FileDialog::new()
        .add_filter("Excel workbook", &["xlsx", "xlsm"])
        .set_title("Import a weld map workbook")
        .pick_file()
    else {
        return;
    };

    importing.set(true);
    spawn(async move {
        let bytes = match std::fs::read(&picked) {
            Ok(bytes) => bytes,
            Err(error) => {
                importing.set(false);
                on_error.call(format!("The workbook could not be read: {error}"));
                return;
            }
        };
        let file_name = picked
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "weld-map.xlsx".into());
        let outcome = api
            .import_weld_map(store.as_ref(), &project_code, &file_name, bytes)
            .await;
        importing.set(false);
        match outcome {
            Ok(report) => {
                on_notice.call(import_notice(&report));
                reload += 1;
            }
            Err(failure) => on_error.call(format!(
                "Weld map not imported: {}",
                import_failure_message(&failure)
            )),
        }
    });
}

pub(super) fn will_reach_server(
    status: OutboxStatus,
    next_retry_at: Option<chrono::DateTime<chrono::Utc>>,
) -> bool {
    match status {
        OutboxStatus::Pending | OutboxStatus::Sending => true,
        OutboxStatus::Failed => next_retry_at.is_some(),
        OutboxStatus::Conflict => false,
    }
}

/// Replays this machine's pending stage writes onto a freshly loaded page so
/// cached reads never snap a joint back to its old step.
pub(super) async fn merge_pending_stage_writes(
    store: &dyn SyncStore,
    project_code: &str,
    joints: &mut [JointProductionDto],
) {
    let Ok(entries) = store.pending().await else {
        return;
    };
    let record_path = format!("{}:record", production_path(project_code));
    for entry in entries
        .iter()
        .filter(|entry| will_reach_server(entry.status, entry.next_retry_at))
        .filter(|entry| entry.path == record_path)
    {
        let Ok(request) = serde_json::from_slice::<RecordStageRequest>(&entry.body) else {
            continue;
        };
        apply_optimistically(joints, &request);
    }
}

/// Pointer-equality wrapper so `Arc<WmsApi>` can be passed as a Dioxus prop.
#[derive(Clone)]
pub(super) struct ClientHandle(pub(super) Arc<WmsApi>);

impl PartialEq for ClientHandle {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// Pointer-equality wrapper so `Arc<SqliteStore>` can be passed as a Dioxus prop.
#[derive(Clone)]
pub(super) struct StoreHandle(pub(super) Arc<SqliteStore>);

impl PartialEq for StoreHandle {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}
