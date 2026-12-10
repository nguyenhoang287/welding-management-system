use std::collections::BTreeSet;

use wms_api::ApiFailure;
use wms_contract::registers::WeldMapImportReport;
use wms_contract::{JointStage, JointStageStateDto, JointStageStatus};
use wms_sync::OutboxStatus;

use crate::grid::SheetRow;
use crate::weld_map_filter::{CanonicalField, DisplayColumn};

use super::helpers::*;
use super::record_dialog::*;
use super::weld_map::*;
use super::weld_map_filter_ui::*;

/// The dialog offers exactly the step whose turn it is: a hand-over has one
/// action, a QC verdict has two, and a step ahead of the pipeline has none.
#[test]
fn the_dialog_offers_only_the_step_whose_turn_it_is() {
    let flow = wms_core::derive_flow_states(&[
        JointStageStateDto {
            stage: JointStage::Cutting,
            status: JointStageStatus::Passed,
            last_event_id: Some(1),
            event_date: None,
            welder_name: None,
            notes: None,
        },
        JointStageStateDto {
            stage: JointStage::Dimension,
            status: JointStageStatus::Passed,
            last_event_id: Some(2),
            event_date: None,
            welder_name: None,
            notes: None,
        },
    ]);
    let offered = recordable_stages(&flow);
    assert_eq!(offered, vec![JointStage::FitUp]);
    assert!(wms_core::can_submit(JointStage::FitUp, &flow).is_ok());
    assert!(wms_core::can_submit(JointStage::Welding, &flow).is_err());

    // A finished record offers only the judged steps, because a failed
    // verdict there is how a late defect re-opens the pipeline.
    let done = wms_core::derive_flow_states(
        &JointStage::ALL
            .into_iter()
            .enumerate()
            .map(|(index, stage)| JointStageStateDto {
                stage,
                status: JointStageStatus::Passed,
                last_event_id: Some(index as i64 + 1),
                event_date: None,
                welder_name: None,
                notes: None,
            })
            .collect::<Vec<_>>(),
    );
    let offered = recordable_stages(&done);
    assert!(offered.contains(&JointStage::NDT));
    assert!(!offered.contains(&JointStage::Welding));
}

/// A joint with every step passed used to open a dialog with nothing in it,
/// so a defect found after NDT could not be recorded at all. The judged steps
/// stay offered, because a FAILED verdict there is how the record re-opens.
#[test]
fn a_finished_joint_can_still_record_a_reopening_failure() {
    let done = wms_core::derive_flow_states(
        &JointStage::ALL
            .into_iter()
            .enumerate()
            .map(|(index, stage)| JointStageStateDto {
                stage,
                status: JointStageStatus::Passed,
                last_event_id: Some(index as i64 + 1),
                event_date: None,
                welder_name: None,
                notes: None,
            })
            .collect::<Vec<_>>(),
    );
    assert!(done.all_passed);
    let offered = recordable_stages(&done);
    assert!(offered.contains(&JointStage::NDT));
    assert!(!offered.contains(&JointStage::Welding));
    assert!(wms_core::judged(JointStage::NDT));
    assert!(!wms_core::judged(JointStage::Welding));
}

/// A transport blip the drain parked for later still counts as "this write is
/// coming": the row must keep showing it, and a reload must not be requested.
/// A conflict or a terminal refusal is the server's answer and must NOT be
/// painted onto the pipeline.
#[test]
fn a_write_parked_for_retry_still_counts_as_coming() {
    let soon = Some(chrono::Utc::now() + chrono::Duration::seconds(30));
    assert!(will_reach_server(OutboxStatus::Pending, None));
    assert!(will_reach_server(OutboxStatus::Sending, None));
    assert!(will_reach_server(OutboxStatus::Failed, soon));
    assert!(!will_reach_server(OutboxStatus::Failed, None));
    assert!(!will_reach_server(OutboxStatus::Conflict, soon));
}

/// The cache key a read is stored under must lie INSIDE the prefix a write's
/// invalidation computes, or the register serves pre-write rows forever. This
/// is the bug hand-made keys like `production:{code}` had.
#[test]
fn the_register_cache_key_falls_under_the_write_invalidation_prefix() {
    let code = "W2M-DEMO";
    let key = wms_sync::cache_keys::key_for(
        &production_path(code),
        Some(&format!("page=1&pageSize={PAGE_SIZE}")),
    );
    // The path the outbox entry carries for a recorded step.
    let record_path = format!("{}:record", production_path(code));
    let prefixes = wms_sync::cache_keys::invalidate_for("POST", &record_path, Some(code));
    assert!(
        prefixes
            .iter()
            .any(|prefix| key.starts_with(prefix.as_str())),
        "the production cache key {key} must be dropped by {prefixes:?}"
    );

    let map_key = wms_sync::cache_keys::key_for(
        &weld_map_path(code),
        Some(&format!("page=1&pageSize={PAGE_SIZE}")),
    );
    let import_path = weld_map_import_path(code);
    let import_prefixes = wms_sync::cache_keys::invalidate_for("POST", &import_path, Some(code));
    assert!(
        import_prefixes
            .iter()
            .any(|prefix| map_key.starts_with(prefix.as_str())),
        "the weld-map cache key {map_key} must be dropped by {import_prefixes:?}"
    );
}

/// The import address must be the read path plus exactly one `:import` — the
/// shape `cache_keys` recognises as a collection verb. A path with an extra
/// segment (or a hard-coded route) would leave the invalidation prefixes
/// pointing somewhere the read key never lies under, and the screen would
/// serve the pre-import map forever.
#[test]
fn the_import_address_is_the_read_address_plus_import() {
    let code = "W2M-DEMO";
    assert_eq!(
        weld_map_import_path(code),
        "/api/v1/projects/W2M-DEMO/weld-map-rows:import"
    );

    // `cache_keys` computes the collection by looking at the FOURTH segment;
    // `weld-map-rows:import` is the one that names the weld map + batch reads.
    let prefixes = wms_sync::cache_keys::invalidate_for("POST", &weld_map_import_path(code), None);
    assert!(
        prefixes
            .iter()
            .any(|prefix| prefix == "/api/v1/projects/W2M-DEMO/weld-map-rows"),
        "the import must invalidate the weld-map read it changed: {prefixes:?}"
    );
    assert!(
        prefixes
            .iter()
            .any(|prefix| prefix == "/api/v1/projects/W2M-DEMO/qac-batches"),
        "the import creates a batch, so the batch list is stale too: {prefixes:?}"
    );
}

fn numeric_column() -> DisplayColumn {
    DisplayColumn {
        key: "RTPercent".into(),
        label: "RTPercent".into(),
        canonical: Some(CanonicalField::RtPercent),
    }
}

#[test]
fn an_invalid_number_range_stays_visible_in_the_filter_draft() {
    let mut draft = WeldMapFilterDraft::new(numeric_column(), None);
    draft.minimum = "90".into();
    draft.maximum = "10".into();

    let error = draft
        .apply()
        .expect_err("an inverted range must be refused");

    assert_eq!(error, "Minimum must be less than or equal to maximum.");
    assert_eq!(draft.error.as_deref(), Some(error.as_str()));
    assert!(!draft.applied.is_active());
}

#[test]
fn a_valid_number_range_replaces_the_draft_error() {
    let mut draft = WeldMapFilterDraft::new(numeric_column(), None);
    draft.minimum = "90".into();
    draft.maximum = "10".into();
    let _ = draft.apply();
    draft.maximum = "100".into();

    let applied = draft.apply().expect("a valid inclusive range must apply");

    assert_eq!(applied.minimum, Some(90.0));
    assert_eq!(applied.maximum, Some(100.0));
    assert!(draft.error.is_none());
    assert_eq!(draft.applied, applied);
}

#[test]
fn clear_selects_no_values_and_select_all_restores_every_value() {
    let mut draft = WeldMapFilterDraft::new(numeric_column(), None);
    draft.minimum = "50".into();
    draft.maximum = "75".into();

    draft.clear();

    assert_eq!(draft.values, Some(BTreeSet::new()));
    assert!(draft.minimum.is_empty());
    assert!(draft.maximum.is_empty());
    let cleared = draft.apply().expect("an empty selection is a valid filter");
    assert!(!cleared.matches("100"));

    draft.select_all();

    assert!(draft.values.is_none());
    let all = draft
        .apply()
        .expect("select all removes the value restriction");
    assert!(!all.is_active());
    assert!(all.matches("100"));
}

/// A project code with characters that mean something to a URL must still land
/// on the right route, and `%`/`_` must not widen the LIKE prefix the cache
/// drop uses.
#[test]
fn the_import_address_encodes_the_project_code() {
    let path = weld_map_import_path("A B/C");
    assert_eq!(path, "/api/v1/projects/A%20B%2FC/weld-map-rows:import");
    assert!(!path.contains(' '));
}

/// A 403, a 500 and any other server answer must never be drawn as an empty
/// register; only 403 gets the refusal panel.
#[test]
fn only_a_forbidden_gets_the_refusal_panel() {
    let failure = |status: u16| ApiFailure::Api {
        status,
        error: Box::new(wms_contract::ApiError {
            code: format!("http_{status}"),
            message: "refused".into(),
            field_errors: Default::default(),
            row_errors: Default::default(),
            conflict: None,
        }),
    };
    assert_eq!(LoadFailure::classify(&failure(403)), LoadFailure::Forbidden);
    assert_eq!(
        LoadFailure::classify(&failure(500)),
        LoadFailure::Refused,
        "a 500 is a failure, not a permission refusal"
    );
    assert_eq!(LoadFailure::classify(&failure(404)), LoadFailure::Refused);
    // A transport failure is handled before classify (cache + offline banner);
    // if one ever reached here it must still not look like an empty project.
    assert_eq!(
        LoadFailure::classify(&ApiFailure::Invalid("boom".into())),
        LoadFailure::Refused
    );
}

/// The success banner says what the server actually answered. The weld-map
/// result has no created/updated — promising them would be inventing numbers.
#[test]
fn the_import_notice_reports_the_batch_it_was_given() {
    let report = WeldMapImportReport {
        batch_id: 42,
        source_name: "WM-Rev2.xlsx".into(),
        row_count: 137,
        sheet_name: "WeldMap".into(),
        header_row: 3,
        warnings: Vec::new(),
    };
    let message = import_notice(&report);
    assert!(message.contains("137"), "{message}");
    assert!(message.contains("WM-Rev2.xlsx"), "{message}");
    assert!(message.contains("WeldMap"), "{message}");
    assert!(message.contains("#42"), "{message}");
    assert!(!message.contains("created"), "{message}");
    assert!(!message.contains("updated"), "{message}");

    // Warnings are carried through — dropping them hides that the file was
    // missing standard columns.
    let warned = WeldMapImportReport {
        warnings: vec!["Columns the file does not carry keep their current values.".into()],
        ..report.clone()
    };
    assert!(import_notice(&warned).contains("keep their current values"));

    // An accepted-but-empty workbook is not a silent success.
    let empty = WeldMapImportReport {
        row_count: 0,
        ..report
    };
    assert!(import_notice(&empty).contains("carried no rows"));
}

/// A refused import names the spreadsheet rows, in row order, so the person
/// can fix the workbook instead of guessing which line broke.
#[test]
fn an_import_refusal_names_every_broken_row_in_order() {
    let mut row_errors = std::collections::BTreeMap::new();
    row_errors.insert("12".to_string(), "\"12,5\" is not a number.".to_string());
    row_errors.insert(
        "5".to_string(),
        "Welder 'A' is not in the roster.".to_string(),
    );
    let failure = ApiFailure::Api {
        status: 422,
        error: Box::new(wms_contract::ApiError {
            code: "import_failed".into(),
            message: "The file was refused: 2 problems.".into(),
            field_errors: Default::default(),
            row_errors,
            conflict: None,
        }),
    };
    let message = import_failure_message(&failure);
    assert!(message.starts_with("The file was refused"), "{message}");
    // Row 5 before row 12: the banner has to read top-down like the workbook.
    let five = message.find("row 5").expect("row 5 named");
    let twelve = message.find("row 12").expect("row 12 named");
    assert!(
        five < twelve,
        "rows must be in spreadsheet order: {message}"
    );
    assert!(message.contains("not in the roster"), "{message}");

    // A failure with no envelope (a transport error) still says something.
    assert!(!import_failure_message(&ApiFailure::Unauthorized).is_empty());
}

/// The Weld Map's columns are a project setting, so its catalogue type is
/// built from runtime keys - and the shared Excel helpers must still see
/// them through `grid::SheetColumn`.
fn record_columns() -> Vec<DisplayColumn> {
    vec![
        DisplayColumn {
            key: "WeldMapDrawingNo".into(),
            label: "Weld map drawing".into(),
            canonical: Some(CanonicalField::WeldMapDrawingNo),
        },
        DisplayColumn {
            key: "JointNo".into(),
            label: "Joint".into(),
            canonical: Some(CanonicalField::JointNo),
        },
        DisplayColumn {
            key: "WPSNo".into(),
            label: "WPS".into(),
            canonical: Some(CanonicalField::WpsNo),
        },
        DisplayColumn {
            key: "Spool".into(),
            label: "Spool".into(),
            canonical: None,
        },
    ]
}

fn weld_map_row(id: i64, drawing: &str, joint: &str) -> wms_contract::WeldMapRowDto {
    serde_json::from_value(serde_json::json!({
        "id": id,
        "batchId": 1,
        "projectCode": "P",
        "facilityCode": "",
        "priority": "",
        "afcDrawingNo": "",
        "afcSheet": "",
        "afcRev": "",
        "weldMapDrawingNo": drawing,
        "wmSheet": "",
        "wmRev": "",
        "pieceMarkNo": "",
        "pieceDescription": "",
        "pieceMat": "",
        "partCat": "",
        "pieceMarkNo02": "",
        "pieceDescriptionNo02": "",
        "piece2Mat": "",
        "piece2Cat": "",
        "inspectionLevel": "",
        "structuralCategory": "",
        "jointNo": joint,
        "weldType": "",
        "cat": "",
        "catcal": "",
        "utlamPercent": "",
        "utPercent": "",
        "mtPercent": "",
        "rtPercent": "",
        "ptPercent": "",
        "pautPercent": "",
        "lengthWeld": "",
        "thicknessWeld": "",
        "wpsNo": "",
        "remark": "",
        "fabricationType": "",
        "extra": {},
        "createdAt": "2026-11-27T00:00:00Z"
    }))
    .expect("the weld-map fixture must match the DTO")
}

#[test]
fn the_weld_map_sheet_pins_its_first_two_visible_columns() {
    assert!(is_frozen(0));
    assert!(is_frozen(1));
    assert!(!is_frozen(2));
    assert_eq!(FROZEN_COLUMNS, 2);

    // Hiding a column shifts the seam: the rule is positional, not a list
    // of names, because the catalogue itself is a project setting.
    let visible = visible_display_columns(
        &record_columns(),
        &BTreeSet::from(["WeldMapDrawingNo".to_string()]),
    );
    let columns = to_sheet_columns(&visible);
    let frozen: Vec<&str> = columns
        .iter()
        .enumerate()
        .filter(|(index, _)| is_frozen(*index))
        .map(|(_, column)| column.key())
        .collect();
    assert_eq!(frozen, vec!["JointNo", "WPSNo"]);
}

#[test]
fn the_weld_map_column_catalogue_measures_labels_and_keeps_numbers() {
    let columns = to_sheet_columns(&record_columns());
    assert_eq!(columns.len(), 4);
    assert_eq!(columns[0].key(), "WeldMapDrawingNo");
    assert_eq!(columns[0].label(), "Weld map drawing");
    assert!(!columns[0].numeric());
    // A longer header gets a wider column, in the same Excel units the
    // shared catalogue uses.
    assert!(columns[0].width > columns[1].width);

    let numeric = to_sheet_columns(&[DisplayColumn {
        key: "RTPercent".into(),
        label: "RT %".into(),
        canonical: Some(CanonicalField::RtPercent),
    }]);
    assert!(numeric[0].numeric());
}

#[test]
fn weld_map_rows_project_the_server_id_and_the_visible_column_text() {
    let row = weld_map_row(7, "WM-1", "J-1");
    let columns = to_sheet_columns(&record_columns()[..3]);
    let sheet = project_rows(&[&row], &columns);
    assert_eq!(sheet.len(), 1);
    // The id is the key: drawing/joint alone repeat across sheets.
    assert_eq!(sheet[0].key(), "7");
    assert_eq!(sheet[0].text("WeldMapDrawingNo"), "WM-1");
    assert_eq!(sheet[0].text("JointNo"), "J-1");
    // A column the sheet does not show is not projected.
    assert_eq!(sheet[0].text("Spool"), "");
}

#[test]
fn the_shared_selection_rules_walk_runtime_weld_map_columns() {
    use crate::grid::{self, CellRef};

    let first = weld_map_row(1, "WM-1", "J-1");
    let second = weld_map_row(2, "WM-1", "J-2");
    let columns = to_sheet_columns(&record_columns());
    let sheet = project_rows(&[&first, &second], &columns);

    let start = grid::active_at(&sheet, &columns, 0, 1, false).expect("first row, joint");
    assert_eq!(start.row, "1");
    assert_eq!(start.key, "JointNo");
    let down = grid::move_selection(&sheet, &columns, &start, 1, 0).expect("second row");
    assert_eq!(down.row, "2");
    let right = grid::move_selection(&sheet, &columns, &start, 0, 1).expect("next column");
    assert_eq!(right.key, "WPSNo");

    let bounds = grid::selection_bounds(
        &CellRef {
            row: start.row.clone(),
            key: start.key.clone(),
        },
        &down,
        &sheet,
        &columns,
    )
    .expect("a two-row range");
    assert_eq!(grid::selection_tsv(&sheet, &columns, bounds), "J-1\nJ-2\n");
}
