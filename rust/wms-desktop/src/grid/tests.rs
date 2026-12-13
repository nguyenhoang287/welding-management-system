use dioxus::prelude::Key;
use wms_contract::columns::ColumnSpec;

use super::model::{
    ActiveCell, SheetRow, active_at, fold_typed, row_edge, row_window, virtual_rows,
};
use super::state::{SheetNav, sheet_nav, starts_selection};

struct StubRow {
    id: &'static str,
    a: &'static str,
    b: &'static str,
}

impl SheetRow for StubRow {
    fn key(&self) -> String {
        self.id.to_string()
    }

    fn text(&self, column: &str) -> String {
        match column {
            "a" => self.a.to_string(),
            "b" => self.b.to_string(),
            _ => String::new(),
        }
    }
}

const COLS: &[ColumnSpec] = &[
    ColumnSpec {
        key: "a",
        header: "A",
        group: "Test",
        width: 10.0,
    },
    ColumnSpec {
        key: "b",
        header: "B",
        group: "Test",
        width: 10.0,
    },
];

#[test]
fn the_row_window_covers_the_viewport_and_clamps_to_the_sheet() {
    // Top of a 232-row sheet, 560px of viewport, 28px rows, 6 rows of margin.
    assert_eq!(row_window(0.0, 560.0, 232, 28.0, 6), (0, 27));
    // Scrolled into the middle: the window follows, never empty.
    assert_eq!(row_window(2_800.0, 560.0, 232, 28.0, 6), (94, 127));
    // Near the bottom it stops at the last row instead of running past it.
    assert_eq!(row_window(6_400.0, 560.0, 232, 28.0, 6), (222, 232));
    // Nothing to show, and a degenerate height, keep the whole list.
    assert_eq!(row_window(0.0, 560.0, 0, 28.0, 6), (0, 0));
    assert_eq!(row_window(100.0, 560.0, 40, 0.0, 6), (0, 40));
}

fn editing_cell(draft: &str) -> ActiveCell {
    ActiveCell {
        row: "WM-1|J-1".into(),
        key: "notes".into(),
        draft: draft.into(),
        original: "old".into(),
        editing: true,
    }
}

#[test]
fn folding_gives_the_typed_text_to_the_cell_that_is_being_edited() {
    let mut cell = editing_cell("old");
    assert!(fold_typed(&mut cell, "old value typed"));
    assert_eq!(cell.draft, "old value typed");
    // The commit rules read `dirty()` off exactly this field.
    assert!(cell.dirty());
}

#[test]
fn folding_leaves_a_cell_that_is_not_being_edited_alone() {
    let mut cell = ActiveCell {
        editing: false,
        ..editing_cell("old")
    };
    assert!(!fold_typed(&mut cell, "typed elsewhere"));
    assert_eq!(cell.draft, "old");
    assert!(!cell.dirty());
}

#[test]
fn folding_the_same_text_is_not_a_change() {
    let mut cell = ActiveCell {
        draft: "old".into(),
        ..editing_cell("old")
    };
    assert!(!fold_typed(&mut cell, "old"));
    assert_eq!(cell.draft, "old");
    assert!(!cell.dirty(), "an untouched cell must not look edited");

    // Whitespace-only edits are still not a change for the commit rule,
    // which is why `dirty()` trims: folding must preserve that.
    let mut spaced = editing_cell("old");
    assert!(fold_typed(&mut spaced, " old "));
    assert!(!spaced.dirty());
}

#[test]
fn shared_sheet_navigation_and_pinned_rows_match_excel_rules() {
    let rows = [
        StubRow {
            id: "r1",
            a: "A1",
            b: "B1",
        },
        StubRow {
            id: "r2",
            a: "A2",
            b: "B2",
        },
        StubRow {
            id: "r3",
            a: "A3",
            b: "B3",
        },
    ];
    let first = active_at(&rows, COLS, 0, 0, false).expect("first cell");
    assert!(starts_selection(&Key::ArrowDown));
    assert!(starts_selection(&Key::Tab));
    assert!(!starts_selection(&Key::Enter));

    assert_eq!(
        sheet_nav(
            &rows,
            COLS,
            &first,
            &Key::Character("c".into()),
            true,
            false
        ),
        SheetNav::Copy
    );
    assert_eq!(
        sheet_nav(&rows, COLS, &first, &Key::Escape, false, false),
        SheetNav::Clear
    );
    assert_eq!(
        sheet_nav(&rows, COLS, &first, &Key::Enter, false, false),
        SheetNav::Activate
    );
    assert_eq!(
        row_edge(&rows, COLS, &first, true).map(|cell| cell.key),
        Some("b".to_string())
    );
    let last_row = active_at(&rows, COLS, 2, 0, false).expect("last row");
    assert_eq!(
        virtual_rows((0, 1), &rows, Some(&last_row)),
        vec![(0, 0), (2, 1)]
    );
}
