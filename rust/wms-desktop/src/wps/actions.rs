//! Outbox commit helpers for inline edits and row actions on the WPS sheet.

use dioxus::prelude::*;
use wms_contract::wps::{UpdateWpsDocumentRequest, UpdateWpsRevisionRequest};
use wms_sync::SyncStore;
use wms_sync::register_write::{PendingRegisterWrite, RegisterTarget};

use crate::grid::{self, ActiveCell, GridWrite};

use super::model::{WpsRow, revision_fields};

/// Queue one WPS write, drain the outbox, and reload the sheet.
pub(super) fn enqueue_write(
    write: GridWrite,
    request: Result<PendingRegisterWrite, serde_json::Error>,
    success: &'static str,
    mut saving: Signal<bool>,
) {
    let GridWrite {
        client,
        local,
        on_error,
        on_notice,
        mut reload,
        ..
    } = write;
    spawn(async move {
        saving.set(true);
        match request {
            Ok(entry) => {
                let key = entry.resource_key.clone();
                if let Err(error) = local.enqueue(client.stamp_entry(entry.to_entry())).await {
                    on_error.call(error.to_string());
                } else if let Err(error) = client.drain_outbox(local.as_ref()).await {
                    on_error.call(error.to_string());
                } else {
                    // `drain_outbox` returns Ok even when the server refused the
                    // entry, so read the queue back before announcing success.
                    let pending = match local.pending_by_keys(std::slice::from_ref(&key)).await {
                        Ok(pending) => pending,
                        Err(error) => {
                            on_error.call(format!("The edit was queued locally, but its server status could not be confirmed: {error}"));
                            saving.set(false);
                            reload += 1;
                            return;
                        }
                    };
                    let keys = std::iter::once(key).collect();
                    match grid::queue_outcome(&pending, &keys) {
                        grid::QueueOutcome::Sent => on_notice.call(success.to_string()),
                        grid::QueueOutcome::Waiting => on_notice.call(format!(
                            "{success} It is saved on this computer and will be sent when the server is reachable."
                        )),
                        grid::QueueOutcome::Refused(message) => on_error.call(message),
                    }
                }
            }
            Err(error) => on_error.call(error.to_string()),
        }
        saving.set(false);
        reload += 1;
    });
}

/// Build the outbox write for one edited cell: head fields update the document;
/// everything else updates the revision.
fn cell_request(
    row: &WpsRow,
    cell: &ActiveCell,
    project_code: &str,
) -> Result<PendingRegisterWrite, String> {
    match cell.key.as_str() {
        "wpsNo" | "subcontractor" => PendingRegisterWrite::update(
            RegisterTarget::Wps,
            Some(project_code),
            row.document_id,
            &UpdateWpsDocumentRequest {
                version: row.document_version,
                wps_no: (cell.key == "wpsNo").then(|| cell.draft.clone()),
                subcontractor: (cell.key == "subcontractor").then(|| cell.draft.clone()),
            },
        )
        .map_err(|error| error.to_string()),
        key => {
            let fields = revision_fields(key, &cell.draft)?;
            PendingRegisterWrite::update(
                RegisterTarget::WpsRevision,
                Some(project_code),
                row.revision_id,
                &UpdateWpsRevisionRequest {
                    version: row.revision_version,
                    fields,
                },
            )
            .map_err(|error| error.to_string())
        }
    }
}

/// Commit the active cell if dirty and drop the selection (Enter / Tab).
pub(super) fn commit_active(
    write: GridWrite,
    mut active: Signal<Option<ActiveCell>>,
    draft: Signal<String>,
    rows: Signal<Vec<WpsRow>>,
    saving: Signal<bool>,
) {
    grid::fold_draft(active, draft);
    let Some(cell) = active() else { return };
    active.set(None);
    commit_cell(write, &cell, rows, saving);
}

/// Commit the active cell if dirty while keeping the selection (input blur).
pub(super) fn commit_dirty(
    write: GridWrite,
    active: Signal<Option<ActiveCell>>,
    draft: Signal<String>,
    rows: Signal<Vec<WpsRow>>,
    saving: Signal<bool>,
) {
    grid::fold_draft(active, draft);
    let Some(cell) = active() else { return };
    commit_cell(write, &cell, rows, saving);
}

fn commit_cell(
    write: GridWrite,
    cell: &ActiveCell,
    rows: Signal<Vec<WpsRow>>,
    saving: Signal<bool>,
) {
    if !cell.dirty() {
        return;
    }
    let Some(row) = rows().into_iter().find(|row| row.row_key() == cell.row) else {
        return;
    };
    let project_code = write.project_code.clone();
    match cell_request(&row, cell, &project_code) {
        Ok(request) => enqueue_write(write, Ok(request), "Saved.", saving),
        Err(message) => write.on_error.call(message),
    }
}
