use std::collections::BTreeMap;

use crate::grid;

use super::model::{COLUMNS, WpsRow, editable};

/// One revision line without building a whole document DTO.
fn row(document_id: i64, revision_id: i64, wps_no: &str) -> WpsRow {
    WpsRow {
        document_id,
        document_version: 1,
        wps_no: wps_no.to_string(),
        subcontractor: String::new(),
        revision_id,
        revision_version: 1,
        status: "Draft".to_string(),
        file_count: 0,
        head_first: true,
        values: BTreeMap::from([("title", format!("Title {revision_id}"))]),
    }
}

#[test]
fn a_wps_line_reads_its_own_cell_text() {
    let row = row(1, 10, "WPS-100A");
    assert_eq!(grid::row_key(&row), "1|10");
    assert_eq!(row.cell_text("wpsNo"), "WPS-100A");
    assert_eq!(row.cell_text("status"), "Draft");
    assert_eq!(row.cell_text("files"), "0");
    assert_eq!(row.cell_text("title"), "Title 10");
    assert_eq!(row.cell_text("approver"), "");
}

#[test]
fn the_sheet_navigation_walks_this_register() {
    let rows = vec![row(1, 10, "WPS-100A"), row(1, 11, "WPS-100A")];
    let start = grid::active_at(&rows, COLUMNS, 0, 0, false).expect("first cell");
    assert_eq!(start.key, "wpsNo");
    let down = grid::move_selection(&rows, COLUMNS, &start, 1, 0).expect("second line");
    assert_eq!(down.row, rows[1].row_key());
    assert_eq!(down.key, "wpsNo");
}

#[test]
fn tab_skips_the_read_only_status_and_files_columns() {
    let rows = vec![row(1, 10, "WPS-100A")];
    let status_index = COLUMNS
        .iter()
        .position(|column| column.key == "status")
        .expect("status column");
    let status = grid::active_at(&rows, COLUMNS, 0, status_index, false).expect("status cell");
    let next = grid::tab_target(&|key: &str| editable(key), &rows, COLUMNS, &status, true)
        .expect("next editable cell");
    assert_eq!(next.key, "title");
    assert!(!editable("status"));
    assert!(!editable("files"));
    assert!(editable("title"));
}
