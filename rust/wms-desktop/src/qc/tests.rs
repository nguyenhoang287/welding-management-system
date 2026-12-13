use chrono::NaiveDate;
use dioxus::prelude::Key;
use wms_contract::qc::{HoldDto, InspectionDto, InspectionMethod, InspectionResult};

use crate::grid::{self, CellRef, SheetNav, SheetRow, sheet_nav, virtual_rows};

use super::io::*;
use super::rows::*;

#[test]
fn a_bad_date_blocks_the_inspection_instead_of_becoming_today() {
    // The old code did parse_date(..).unwrap_or_else(today): a typo was
    // written to an append-only ledger as today's date, which is a fact the
    // record cannot later correct.
    let errors = draft_inspection("WM-1", "J-1", "2026-13-40", "").unwrap_err();
    assert!(errors.contains_key("requestDate"), "{errors:?}");
    assert!(!errors.contains_key("weldMapDrawingNo"), "{errors:?}");
}

#[test]
fn the_request_date_comes_from_the_typed_value() {
    let draft = draft_inspection(" WM-1 ", " J-1 ", "2026-11-03", "").unwrap();
    assert_eq!(draft.drawing, "WM-1");
    assert_eq!(draft.joint, "J-1");
    assert_eq!(
        draft.request_date,
        NaiveDate::from_ymd_opt(2026, 11, 3).unwrap()
    );
    assert_eq!(draft.reexam_repair_id, None);
}

#[test]
fn blank_identity_fields_are_reported_on_their_own_field() {
    let errors = draft_inspection("  ", "", "2026-11-03", "").unwrap_err();
    assert!(errors.contains_key("weldMapDrawingNo"), "{errors:?}");
    assert!(errors.contains_key("jointNo"), "{errors:?}");
}

#[test]
fn a_reexam_id_must_be_a_positive_whole_number() {
    let draft = draft_inspection("WM-1", "J-1", "2026-11-03", "42").unwrap();
    assert_eq!(draft.reexam_repair_id, Some(42));

    for bad in ["abc", "0", "-7", "1.5"] {
        let errors = draft_inspection("WM-1", "J-1", "2026-11-03", bad).unwrap_err();
        assert!(errors.contains_key("reexamRepairId"), "{bad}: {errors:?}");
    }
}

#[test]
fn a_repair_with_an_unparsable_date_is_refused() {
    let errors = draft_repair("not-a-date", "", "", "", "", "").unwrap_err();
    assert!(errors.contains_key("repairDate"), "{errors:?}");
}

#[test]
fn a_repair_with_bad_numbers_names_each_field() {
    let errors = draft_repair("2026-11-03", "x", "0", "-1", "abc", "-2").unwrap_err();
    for field in [
        "welderId",
        "wpsRevisionId",
        "certificateId",
        "thickness",
        "outsideDiameter",
    ] {
        assert!(errors.contains_key(field), "{field}: {errors:?}");
    }
}

#[test]
fn a_valid_repair_keeps_its_optional_ids_and_measures() {
    let draft = draft_repair("2026-11-03", "7", "", "9", "12.5", "").unwrap();
    assert_eq!(draft.welder_id, Some(7));
    assert_eq!(draft.wps_revision_id, None);
    assert_eq!(draft.certificate_id, Some(9));
    assert_eq!(draft.thickness, Some(12.5));
    assert_eq!(draft.outside_diameter, None);
}

#[test]
fn a_defect_requires_identity_fields_before_it_reaches_the_outbox() {
    let errors = draft_defect("  ", "", "12.5", "mm").unwrap_err();
    assert!(errors.contains_key("defectType"), "{errors:?}");
    assert!(errors.contains_key("location"), "{errors:?}");

    let draft = draft_defect(" Porosity ", " Seam A ", "12.5", " mm ").unwrap();
    assert_eq!(draft.defect_type, "Porosity");
    assert_eq!(draft.location, "Seam A");
    assert_eq!(draft.length, Some(12.5));
    assert_eq!(draft.unit.as_deref(), Some("mm"));
}

#[test]
fn a_defect_with_a_bad_length_names_only_that_field() {
    let errors = draft_defect("Porosity", "Seam A", "wide", "").unwrap_err();
    assert!(errors.contains_key("length"), "{errors:?}");
    assert!(!errors.contains_key("defectType"), "{errors:?}");
    assert!(!errors.contains_key("location"), "{errors:?}");
}

#[test]
fn the_qc_cache_key_falls_under_the_prefix_a_qc_write_drops() {
    // This is the guard for the old "qc:{project}" key: it never matched a
    // URL prefix, so drain_outbox could not invalidate it.
    let key = wms_sync::cache_keys::key_for(
        "/api/v1/projects/P-1/qc/inspections",
        Some("page=1&pageSize=200"),
    );
    let dropped = wms_sync::cache_keys::invalidate_for(
        "POST",
        "/api/v1/projects/P-1/qc/inspections/7:result",
        None,
    );
    assert!(
        dropped.iter().any(|prefix| key.starts_with(prefix)),
        "key {key} is not under any prefix in {dropped:?}"
    );
}

#[test]
fn every_qc_read_page_key_is_invalidated_by_a_qc_write() {
    // Paging multiplies the keys. If any page's key escapes the prefix, an
    // offline screen keeps serving pre-write rows for exactly that page.
    let dropped = wms_sync::cache_keys::invalidate_for(
        "POST",
        "/api/v1/projects/P-1/qc/inspections/7:defects",
        None,
    );
    for base in [
        "/api/v1/projects/P-1/qc/inspections",
        "/api/v1/projects/P-1/qc/holds",
    ] {
        for page in 1..=3 {
            let query = format!("page={page}&pageSize={QC_PAGE_SIZE}");
            let key = wms_sync::cache_keys::key_for(base, Some(&query));
            assert!(
                dropped.iter().any(|prefix| key.starts_with(prefix)),
                "{key} is not under any prefix in {dropped:?}"
            );
        }
    }
}

#[test]
fn the_last_page_of_a_list_covers_the_remainder() {
    assert_eq!(last_page(0), 1);
    assert_eq!(last_page(1), 1);
    assert_eq!(last_page(QC_PAGE_SIZE), 1);
    assert_eq!(last_page(QC_PAGE_SIZE + 1), 2);
    assert_eq!(last_page(QC_PAGE_SIZE * 2), 2);
    assert_eq!(last_page(QC_PAGE_SIZE * 2 + 1), 3);
}

#[test]
fn a_rejected_and_a_repaired_attempt_do_not_look_the_same() {
    // Both used to be a neutral pill labelled `{:?}`, so a rejection — the one
    // that sends the joint back to the welder — was visually identical to a
    // repair and to a still-pending attempt.
    assert_eq!(result_tone(InspectionResult::Reject), "bad");
    assert_eq!(result_tone(InspectionResult::Repair), "warn");
    assert_ne!(
        result_tone(InspectionResult::Reject),
        result_tone(InspectionResult::Repair)
    );
    assert_ne!(
        result_tone(InspectionResult::Repair),
        result_tone(InspectionResult::Pending)
    );
    assert_eq!(result_tone(InspectionResult::Accept), "ok");
}

#[test]
fn the_result_pill_always_carries_the_word_not_only_the_colour() {
    // Colour may never be the only carrier: every tone must still be named.
    for result in [
        InspectionResult::Pending,
        InspectionResult::Accept,
        InspectionResult::Reject,
        InspectionResult::Repair,
        InspectionResult::Rework,
    ] {
        assert!(!result_label(result).is_empty(), "{result:?} has no label");
    }
    assert_eq!(result_label(InspectionResult::Reject), "Reject");
    assert_eq!(result_label(InspectionResult::Repair), "Repair");
}

#[test]
fn every_offered_report_format_is_one_the_endpoint_accepts() {
    // The dropdown must not offer a word the server reads as "not xlsx, not
    // pdf" and silently falls back to docx.
    for format in QC_REPORT_FORMATS {
        assert!(
            matches!(format, "xlsx" | "pdf" | "docx"),
            "{format} is not a documented format"
        );
    }
    assert_eq!(QC_REPORT_FORMATS[0], "xlsx");
}

// ---------------------------------------------------------- QC sheets --

fn attempt(id: i64, drawing: &str, joint: &str) -> InspectionDto {
    InspectionDto {
        id,
        weld_map_drawing_no: drawing.into(),
        joint_no: joint.into(),
        method: InspectionMethod::RT,
        request_date: NaiveDate::from_ymd_opt(2026, 12, 1).unwrap(),
        request_no: None,
        coverage_percent: None,
        result: InspectionResult::Pending,
        inspection_date: None,
        report_no: None,
        acceptance_standard: None,
        acceptance_clause: None,
        inspector: None,
        notes: None,
        result_inspection_id: None,
        repair_id: None,
        created_by: None,
        created_by_name: None,
        created_at: chrono::Utc::now(),
    }
}

fn attempt_rows(count: i64) -> Vec<InspectionSheetRow> {
    let dtos: Vec<InspectionDto> = (1..=count)
        .map(|id| attempt(id, "WM-1", &format!("J-{id}")))
        .collect();
    inspection_sheet_rows(&dtos)
}

fn hold_event(id: i64, action: &str, actor_id: Option<i64>) -> HoldDto {
    HoldDto {
        id,
        target_type: "Spool".into(),
        spool_code: Some("SP-1".into()),
        weld_map_drawing_no: None,
        joint_no: None,
        hold_id: None,
        action: action.into(),
        reason: "Fit-up mismatch".into(),
        actor_id,
        actor_name: Some("QC One".into()),
        created_at: chrono::Utc::now(),
    }
}

#[test]
fn an_attempt_row_projects_every_register_field() {
    let mut dto = attempt(7, "WM-1", "J-1");
    dto.method = InspectionMethod::UT;
    dto.result = InspectionResult::Reject;
    dto.report_no = Some("UT-1".into());
    dto.repair_id = Some(12);
    let rows = inspection_sheet_rows(&[dto]);
    let row = &rows[0];

    // The key is the attempt id, namespaced: a hold row can share the id.
    assert_eq!(row.key(), "attempt-7");
    assert_eq!(row.text("drawingNo"), "WM-1");
    assert_eq!(row.text("jointNo"), "J-1");
    assert_eq!(row.text("method"), "UT");
    assert_eq!(row.text("result"), "Reject");
    assert_eq!(row.text("reportNo"), "UT-1");
    assert_eq!(row.text("repairId"), "#12");
    // The verdict tone follows the result, and only the result has one.
    assert_eq!(row.tone("result"), Some("bad"));
    assert_eq!(row.tone("drawingNo"), None);
}

#[test]
fn a_missing_report_or_repair_reads_as_a_dash() {
    // The old table printed "—" for both; an empty cell would read as
    // "not loaded" instead of "none".
    let rows = inspection_sheet_rows(&[attempt(1, "WM-1", "J-1")]);
    assert_eq!(rows[0].text("reportNo"), "—");
    assert_eq!(rows[0].text("repairId"), "—");
}

#[test]
fn every_inspection_column_is_projected_and_unique() {
    let mut dto = attempt(1, "WM-1", "J-1");
    dto.report_no = Some("RT-1".into());
    dto.repair_id = Some(2);
    let row = InspectionSheetRow::from_dto(&dto);
    let mut keys = std::collections::BTreeSet::new();
    for column in INSPECTION_SHEET_COLUMNS {
        assert!(keys.insert(column.key), "duplicate column {}", column.key);
        assert!(
            !row.text(column.key).is_empty(),
            "column {} has no projection",
            column.key
        );
    }
}

#[test]
fn the_sheet_headers_are_the_words_the_table_used() {
    let inspections: Vec<&str> = INSPECTION_SHEET_COLUMNS
        .iter()
        .map(|column| column.header)
        .collect();
    // The old trailing "Select" column is gone: row activation replaced it.
    assert_eq!(
        inspections,
        vec!["Drawing", "Joint", "Method", "Result", "Report", "Repair"]
    );
    let holds: Vec<&str> = HOLD_SHEET_COLUMNS
        .iter()
        .map(|column| column.header)
        .collect();
    assert_eq!(holds, vec!["Target", "Action", "Reason", "Actor", ""]);
}

#[test]
fn the_inspection_sheet_pins_drawing_and_joint() {
    let frozen: Vec<&str> = INSPECTION_SHEET_COLUMNS
        .iter()
        .map(|column| column.key)
        .filter(|key| inspection_frozen(key))
        .collect();
    assert_eq!(frozen, vec!["drawingNo", "jointNo"]);
}

#[test]
fn the_hold_sheet_pins_the_target_and_keeps_the_action_column_last() {
    let frozen: Vec<&str> = HOLD_SHEET_COLUMNS
        .iter()
        .map(|column| column.key)
        .filter(|key| hold_frozen(key))
        .collect();
    assert_eq!(frozen, vec!["target"]);
    // The Release button is an action, not data: last column, and outside
    // the catalogue the keyboard walks.
    assert_eq!(
        HOLD_SHEET_COLUMNS.last().map(|column| column.key),
        Some("release")
    );
}

#[test]
fn a_hold_can_only_be_released_by_somebody_else() {
    // Maker-checker: the person who raised a hold may not release it.
    let rows = hold_sheet_rows(
        &[
            hold_event(1, "Set", Some(9)),
            hold_event(2, "Set", Some(4)),
            hold_event(3, "Released", Some(4)),
        ],
        4,
    );
    assert!(rows[0].can_release);
    assert!(
        !rows[1].can_release,
        "the maker cannot release their own hold"
    );
    assert!(!rows[2].can_release, "a released hold is already closed");
    assert_eq!(rows[0].key(), "hold-1");
    assert_eq!(rows[0].text("target"), "SP-1");
    assert_eq!(rows[0].tone("action"), Some("warn"));
    assert_eq!(rows[2].tone("action"), Some("ok"));
}

#[test]
fn a_hold_without_a_spool_or_actor_falls_back_to_the_drawing_and_a_dash() {
    let mut dto = hold_event(1, "Set", Some(1));
    dto.spool_code = None;
    dto.weld_map_drawing_no = Some("WM-9".into());
    dto.actor_name = None;
    let rows = hold_sheet_rows(&[dto], 1);
    assert_eq!(rows[0].text("target"), "WM-9");
    assert_eq!(rows[0].text("actor"), "—");
}

#[test]
fn every_hold_column_is_projected_and_unique() {
    let rows = hold_sheet_rows(&[hold_event(1, "Set", Some(2))], 1);
    let row = &rows[0];
    let mut keys = std::collections::BTreeSet::new();
    for column in HOLD_SHEET_COLUMNS {
        assert!(keys.insert(column.key), "duplicate column {}", column.key);
        // The release column is an action, not data.
        if column.key != "release" {
            assert!(
                !row.text(column.key).is_empty(),
                "column {} has no projection",
                column.key
            );
        }
    }
}

#[test]
fn the_keyboard_moves_like_excel_over_a_read_only_sheet() {
    let rows = attempt_rows(3);
    let columns = &INSPECTION_SHEET_COLUMNS;
    let start = grid::active_at(&rows, columns, 0, 0, false).unwrap();

    assert_eq!(
        sheet_nav(&rows, columns, &start, &Key::ArrowDown, false, false),
        SheetNav::Move(grid::active_at(&rows, columns, 1, 0, false))
    );
    assert_eq!(
        sheet_nav(&rows, columns, &start, &Key::ArrowRight, false, false),
        SheetNav::Move(grid::active_at(&rows, columns, 0, 1, false))
    );
    // An arrow at the edge clamps instead of wrapping.
    assert_eq!(
        sheet_nav(&rows, columns, &start, &Key::ArrowUp, false, false),
        SheetNav::Move(Some(start.clone()))
    );
    // Home/End stay on the current row.
    let middle = grid::active_at(&rows, columns, 1, 3, false).unwrap();
    assert_eq!(
        sheet_nav(&rows, columns, &middle, &Key::End, false, false),
        SheetNav::Move(grid::active_at(
            &rows,
            columns,
            1,
            INSPECTION_SHEET_COLUMNS.len() - 1,
            false
        ))
    );
    assert_eq!(
        sheet_nav(&rows, columns, &middle, &Key::Home, false, false),
        SheetNav::Move(grid::active_at(&rows, columns, 1, 0, false))
    );
    assert_eq!(
        sheet_nav(&rows, columns, &start, &Key::Escape, false, false),
        SheetNav::Clear
    );
    assert_eq!(
        sheet_nav(&rows, columns, &start, &Key::Enter, false, false),
        SheetNav::Activate
    );
    assert_eq!(
        sheet_nav(
            &rows,
            columns,
            &start,
            &Key::Character("c".into()),
            true,
            false
        ),
        SheetNav::Copy
    );
    // Ctrl+V goes nowhere: nothing on the sheet is editable.
    assert_eq!(
        sheet_nav(
            &rows,
            columns,
            &start,
            &Key::Character("v".into()),
            true,
            false
        ),
        SheetNav::Ignore
    );
}

#[test]
fn tab_walks_to_the_next_cell_and_wraps_to_the_next_row() {
    let rows = attempt_rows(3);
    let columns = &INSPECTION_SHEET_COLUMNS;
    let last = grid::active_at(&rows, columns, 0, columns.len() - 1, false).unwrap();
    assert_eq!(
        sheet_nav(&rows, columns, &last, &Key::Tab, false, false),
        SheetNav::Move(grid::active_at(&rows, columns, 1, 0, false))
    );
    let first_of_second = grid::active_at(&rows, columns, 1, 0, false).unwrap();
    assert_eq!(
        sheet_nav(&rows, columns, &first_of_second, &Key::Tab, false, true),
        SheetNav::Move(grid::active_at(&rows, columns, 0, columns.len() - 1, false))
    );
}

#[test]
fn the_viewport_keeps_one_distant_active_row_and_skips_the_gap() {
    let rows = attempt_rows(6);
    let active = grid::active_at(&rows, &INSPECTION_SHEET_COLUMNS, 2, 1, false).unwrap();
    assert_eq!(
        virtual_rows((4, 6), &rows, Some(&active)),
        vec![(2, 2), (4, 1), (5, 0)]
    );
    assert_eq!(
        virtual_rows((0, 1), &rows, Some(&active)),
        vec![(0, 0), (2, 1)]
    );
    assert_eq!(
        virtual_rows((2, 4), &rows, Some(&active)),
        vec![(2, 2), (3, 0)]
    );
    assert_eq!(virtual_rows((0, 2), &rows, None), vec![(0, 0), (1, 0)]);
}

#[test]
fn a_range_of_attempts_copies_as_excel_tsv() {
    let rows = attempt_rows(2);
    let columns = &INSPECTION_SHEET_COLUMNS;
    let anchor = CellRef {
        row: rows[0].key(),
        key: "jointNo".into(),
    };
    let focus = grid::active_at(&rows, columns, 1, 2, false).unwrap();
    let bounds = grid::selection_bounds(&anchor, &focus, &rows, columns).unwrap();
    assert_eq!(
        grid::selection_tsv(&rows, columns, bounds),
        "J-1\tRT\nJ-2\tRT\n"
    );
}
