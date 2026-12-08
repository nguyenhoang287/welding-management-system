//! The Production register as one flat sheet: one joint per line, the identity
//! fields first, one column per pipeline step, then the derived picture.
//!
//! <para>The board answered "where is each joint" by grouping cards into step
//! lanes; this sheet answers the same question the way the other registers do,
//! with one row per joint and the steps as columns. It is what people at the
//! bench asked for: the whole joint on one line, sortable and copyable into
//! Excel.
//!
//! <para>Everything here is PURE. Rows are projected from the server's
//! [`JointProductionDto`], and the render in `production.rs` only paints them.
//! The domain rule [`wms_core::derive_flow_states`] is called here, so a cell
//! can never disagree with the record dialog or the server about whose turn it
//! is.</para>

use std::collections::BTreeMap;

use chrono::NaiveDate;
use wms_contract::columns::ColumnSpec;
use wms_contract::{JointProductionDto, JointStage, JointStageStatus};

use crate::grid::SheetRow;

/// Seven days without a recorded event. The same threshold the server's
/// dashboard uses (`JointStageRules.IsStalled`); written here only so the
/// sheet can mark a row already in hand without another round trip.
pub(crate) const STALLED_DAYS: i64 = 7;

/// The columns, in the order the sheet draws them. `key` is also the field name
/// the cell text is looked up by, so the header and the projection cannot drift.
///
/// The first two are the identity and stay pinned while the sheet scrolls
/// sideways; the seven step columns carry the stored spelling of each step
/// (`JointStage::label`), which is what the server writes in the ledger.
pub(crate) const COLUMNS: [ColumnSpec; 18] = [
    ColumnSpec {
        key: "drawingNo",
        header: "Drawing No.",
        group: "Identification",
        width: 30.0,
    },
    ColumnSpec {
        key: "jointNo",
        header: "Joint No.",
        group: "Identification",
        width: 11.0,
    },
    ColumnSpec {
        key: "wpsNo",
        header: "WPS No.",
        group: "Identification",
        width: 16.0,
    },
    ColumnSpec {
        key: "pieceMarkNo",
        header: "Piece Mark",
        group: "Identification",
        width: 12.0,
    },
    ColumnSpec {
        key: "weldType",
        header: "Weld Type",
        group: "Identification",
        width: 12.0,
    },
    ColumnSpec {
        key: "inspectionLevel",
        header: "Inspection Level",
        group: "Identification",
        width: 14.0,
    },
    ColumnSpec {
        key: "Cutting",
        header: "Cutting",
        group: "Pipeline",
        width: 11.0,
    },
    ColumnSpec {
        key: "Dimension",
        header: "Dim Before Welding",
        group: "Pipeline",
        width: 13.0,
    },
    ColumnSpec {
        key: "FitUp",
        header: "Fit-up",
        group: "Pipeline",
        width: 11.0,
    },
    ColumnSpec {
        key: "Welding",
        header: "Welding",
        group: "Pipeline",
        width: 11.0,
    },
    ColumnSpec {
        key: "Visual",
        header: "Visual",
        group: "Pipeline",
        width: 11.0,
    },
    ColumnSpec {
        key: "NDT",
        header: "NDT",
        group: "Pipeline",
        width: 11.0,
    },
    ColumnSpec {
        key: "DimensionAfterWelding",
        header: "Dim After Welding",
        group: "Pipeline",
        width: 13.0,
    },
    ColumnSpec {
        key: "currentStep",
        header: "Current step",
        group: "Derived",
        width: 14.0,
    },
    ColumnSpec {
        key: "holder",
        header: "Holder",
        group: "Derived",
        width: 12.0,
    },
    ColumnSpec {
        key: "state",
        header: "State",
        group: "Derived",
        width: 12.0,
    },
    ColumnSpec {
        key: "rework",
        header: "Rework",
        group: "Derived",
        width: 8.0,
    },
    ColumnSpec {
        key: "lastActivity",
        header: "Last activity",
        group: "Derived",
        width: 12.0,
    },
];

/// The columns pinned to the left while the sheet scrolls. Drawing and joint
/// together are the row's identity: a step cell without them is just a word.
pub(crate) fn is_frozen(key: &str) -> bool {
    matches!(key, "drawingNo" | "jointNo")
}

/// One joint as a sheet row: the identity, the text under every column, the
/// tone of the cells that carry a verdict, and the DTO the record dialog needs.
#[derive(Clone, PartialEq)]
pub(crate) struct ProductionRow {
    /// `drawing/joint`, the same key the pipeline endpoint and the outbox use.
    row_key: String,
    drawing: String,
    joint: String,
    values: BTreeMap<&'static str, String>,
    tones: BTreeMap<&'static str, &'static str>,
    pub(crate) dto: JointProductionDto,
}

impl ProductionRow {
    /// The tone class of one cell: a verdict or a derived state, else nothing.
    pub(crate) fn tone(&self, column: &str) -> Option<&'static str> {
        self.tones.get(column).copied()
    }
}

impl SheetRow for ProductionRow {
    fn key(&self) -> String {
        self.row_key.clone()
    }

    fn text(&self, column: &str) -> String {
        match column {
            "drawingNo" => self.drawing.clone(),
            "jointNo" => self.joint.clone(),
            other => self.values.get(other).cloned().unwrap_or_default(),
        }
    }
}

/// The row key the sheet and the outbox both use: `drawing/joint`.
pub(crate) fn joint_key(row: &JointProductionDto) -> String {
    format!("{}/{}", row.weld_map_drawing_no, row.joint_no)
}

/// Project every joint the server returned into a sheet row. `today` is passed
/// in so the "stalled" and "3 d ago" cells are testable without a clock.
pub(crate) fn project(rows: &[JointProductionDto], today: NaiveDate) -> Vec<ProductionRow> {
    rows.iter().map(|row| project_one(row, today)).collect()
}

fn project_one(dto: &JointProductionDto, today: NaiveDate) -> ProductionRow {
    let flow = wms_core::derive_flow_states(&dto.stages);
    let mut values = BTreeMap::new();
    let mut tones = BTreeMap::new();

    for (key, value) in [
        ("wpsNo", dto.wps_no.as_deref()),
        ("pieceMarkNo", dto.piece_mark_no.as_deref()),
        ("weldType", dto.weld_type.as_deref()),
        ("inspectionLevel", dto.inspection_level.as_deref()),
    ] {
        values.insert(key, value.unwrap_or_default().to_string());
    }

    // One cell per step: the newest verdict the server sent, coloured by it.
    // A step with no event is empty, not "Pending": nothing was recorded, and
    // an empty cell is how Excel says that.
    for stage in JointStage::ALL {
        let key = stage.label();
        let status = dto
            .stages
            .iter()
            .find(|state| state.stage == stage)
            .map(|state| state.status);
        let (text, tone) = match status {
            Some(JointStageStatus::Submitted) => ("Submitted", Some("info")),
            Some(JointStageStatus::Passed) => ("Passed", Some("ok")),
            Some(JointStageStatus::Failed) => ("Failed", Some("bad")),
            None => ("", None),
        };
        values.insert(key, text.to_string());
        if let Some(tone) = tone {
            tones.insert(key, tone);
        }
    }

    let current = if dto.all_passed {
        "Done".to_string()
    } else {
        dto.current_stage
            .map(|stage| stage.display_label().to_string())
            .unwrap_or_else(|| "—".to_string())
    };
    values.insert("currentStep", current);

    let holder = match flow.holder {
        Some(wms_core::StageOwner::Construction) => "Construction",
        Some(wms_core::StageOwner::Qc) => "QC",
        None => "Done",
    };
    values.insert("holder", holder.to_string());

    // The same words the board's card used, so the two views told one story
    // while both existed.
    let (state, tone) = if dto.all_passed {
        ("Done", "ok")
    } else if dto.any_failed {
        ("Failed", "bad")
    } else if is_stalled(dto, today) {
        ("Stalled", "warn")
    } else if flow.current_stage.is_some_and(|stage| {
        dto.stages
            .iter()
            .any(|item| item.stage == stage && item.status == JointStageStatus::Submitted)
    }) {
        ("Submitted", "info")
    } else {
        ("In progress", "info")
    };
    values.insert("state", state.to_string());
    tones.insert("state", tone);

    values.insert(
        "rework",
        if flow.rework { "↩ Rework" } else { "" }.to_string(),
    );
    if flow.rework {
        tones.insert("rework", "warn");
    }

    values.insert(
        "lastActivity",
        activity_label(dto.last_activity_date, today),
    );

    ProductionRow {
        row_key: joint_key(dto),
        drawing: dto.weld_map_drawing_no.clone(),
        joint: dto.joint_no.clone(),
        values,
        tones,
        dto: dto.clone(),
    }
}

/// Is this joint sitting without a recorded event for [`STALLED_DAYS`]?
pub(crate) fn is_stalled(row: &JointProductionDto, today: NaiveDate) -> bool {
    if row.all_passed || row.any_failed {
        return false;
    }
    // No activity date at all means nothing has ever been recorded, which is
    // the whole map being new rather than one joint being stuck.
    let Some(last) = row.last_activity_date else {
        return false;
    };
    stalled_on(last, today)
}

/// The threshold itself, pure so it can be tested without a clock.
///
/// <para>`>=` and not `>`: the server's rule counts a joint stalled ON the
/// seventh quiet day, and the dashboard tile the person just looked at says so.
/// A client that waited one more day would leave a joint listed as stuck on the
/// server and "In progress" here.</para>
pub(crate) fn stalled_on(last_activity: NaiveDate, today: NaiveDate) -> bool {
    (today - last_activity).num_days() >= STALLED_DAYS
}

/// "today" / "yesterday" / "3 d ago" for the last recorded activity. A date in
/// the future (a bad workstation clock) is shown as the date itself rather than
/// a negative age.
pub(crate) fn activity_label(date: Option<NaiveDate>, today: NaiveDate) -> String {
    let Some(date) = date else {
        return "—".to_string();
    };
    let days = (today - date).num_days();
    match days {
        0 => "today".to_string(),
        1 => "yesterday".to_string(),
        n if n > 0 => format!("{n} d ago"),
        _ => date.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wms_contract::JointStageStateDto;

    fn state(stage: JointStage, status: JointStageStatus) -> JointStageStateDto {
        JointStageStateDto {
            stage,
            status,
            last_event_id: Some(1),
            event_date: None,
            welder_name: None,
            notes: None,
        }
    }

    /// A joint whose DTO-level flags agree with its stage list, the way the
    /// server sends it: the flags are derived from the same ledger.
    fn joint(states: Vec<JointStageStateDto>) -> JointProductionDto {
        let all_passed = JointStage::ALL.iter().all(|stage| {
            states
                .iter()
                .any(|state| state.stage == *stage && state.status == JointStageStatus::Passed)
        });
        let any_failed = states
            .iter()
            .any(|state| state.status == JointStageStatus::Failed);
        let current_stage = JointStage::ALL.iter().copied().find(|stage| {
            !states
                .iter()
                .any(|state| state.stage == *stage && state.status == JointStageStatus::Passed)
        });
        JointProductionDto {
            weld_map_drawing_no: "WM-1".into(),
            joint_no: "J-1".into(),
            piece_mark_no: Some("P-9".into()),
            weld_type: Some("BW".into()),
            wps_no: Some("WPS-01".into()),
            inspection_level: Some("A".into()),
            stages: states,
            current_stage,
            all_passed,
            any_failed,
            last_activity_date: None,
            last_recorded_at: None,
        }
    }

    fn today() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 12, 8).unwrap()
    }

    #[test]
    fn every_stage_has_one_column_with_its_display_label() {
        for stage in JointStage::ALL {
            let matching: Vec<&ColumnSpec> = COLUMNS
                .iter()
                .filter(|column| column.key == stage.label())
                .collect();
            assert_eq!(matching.len(), 1, "{stage:?} must have exactly one column");
            assert_eq!(matching[0].header, stage.display_label());
        }
    }

    #[test]
    fn the_identity_columns_are_frozen_and_come_first() {
        assert_eq!(COLUMNS[0].key, "drawingNo");
        assert_eq!(COLUMNS[1].key, "jointNo");
        let frozen: Vec<&str> = COLUMNS
            .iter()
            .map(|column| column.key)
            .filter(|key| is_frozen(key))
            .collect();
        assert_eq!(frozen, vec!["drawingNo", "jointNo"]);
    }

    #[test]
    fn column_keys_are_unique() {
        let mut keys = std::collections::BTreeSet::new();
        for column in COLUMNS {
            assert!(keys.insert(column.key), "duplicate column {}", column.key);
        }
    }

    #[test]
    fn a_joint_projects_its_step_verdicts_and_derived_state() {
        let row = joint(vec![
            state(JointStage::Cutting, JointStageStatus::Passed),
            state(JointStage::Dimension, JointStageStatus::Submitted),
        ]);
        let sheet = project(&[row], today());
        let row = &sheet[0];

        assert_eq!(row.text("drawingNo"), "WM-1");
        assert_eq!(row.text("jointNo"), "J-1");
        assert_eq!(row.text("wpsNo"), "WPS-01");
        assert_eq!(row.text("Cutting"), "Passed");
        assert_eq!(row.tone("Cutting"), Some("ok"));
        assert_eq!(row.text("Dimension"), "Submitted");
        assert_eq!(row.tone("Dimension"), Some("info"));
        assert_eq!(row.text("FitUp"), "");
        assert_eq!(row.tone("FitUp"), None);
        assert_eq!(row.text("holder"), "QC");
        assert_eq!(row.text("state"), "Submitted");
        assert_eq!(row.key(), "WM-1/J-1");
    }

    #[test]
    fn a_finished_joint_reads_done() {
        let states = JointStage::ALL
            .iter()
            .map(|stage| state(*stage, JointStageStatus::Passed))
            .collect();
        let sheet = project(&[joint(states)], today());
        let row = &sheet[0];
        assert_eq!(row.text("currentStep"), "Done");
        assert_eq!(row.text("holder"), "Done");
        assert_eq!(row.text("state"), "Done");
        assert_eq!(row.tone("state"), Some("ok"));
    }

    #[test]
    fn a_failed_step_wins_over_the_stalled_label() {
        let row = joint(vec![
            state(JointStage::Cutting, JointStageStatus::Passed),
            state(JointStage::Dimension, JointStageStatus::Failed),
        ]);
        let sheet = project(&[row], today());
        assert_eq!(sheet[0].text("state"), "Failed");
        assert_eq!(sheet[0].tone("state"), Some("bad"));
    }

    #[test]
    fn the_seventh_quiet_day_is_stalled_not_the_eighth() {
        let last = NaiveDate::from_ymd_opt(2026, 12, 1).unwrap();
        assert!(!stalled_on(
            last,
            NaiveDate::from_ymd_opt(2026, 12, 7).unwrap()
        ));
        assert!(stalled_on(
            last,
            NaiveDate::from_ymd_opt(2026, 12, 8).unwrap()
        ));
        assert!(stalled_on(
            last,
            NaiveDate::from_ymd_opt(2026, 12, 9).unwrap()
        ));
    }

    #[test]
    fn a_row_without_activity_is_not_stalled_and_says_dash() {
        let row = joint(Vec::new());
        assert!(!is_stalled(&row, today()));
        let sheet = project(&[row], today());
        assert_eq!(sheet[0].text("lastActivity"), "—");
    }

    #[test]
    fn activity_reads_as_days_ago_and_a_future_date_as_itself() {
        let day = |day| NaiveDate::from_ymd_opt(2026, 12, day).unwrap();
        assert_eq!(activity_label(Some(day(8)), day(8)), "today");
        assert_eq!(activity_label(Some(day(7)), day(8)), "yesterday");
        assert_eq!(activity_label(Some(day(5)), day(8)), "3 d ago");
        assert_eq!(activity_label(Some(day(9)), day(8)), "2026-12-09");
        assert_eq!(activity_label(None, day(8)), "—");
    }

    /// The shared Excel rules are generic over the row type now: the sheet is
    /// read-only and brings its own row, and moving or copying must still read
    /// ITS text instead of Data Control's value map.
    #[test]
    fn the_shared_selection_rules_walk_this_sheet() {
        use crate::grid::{self, CellRef};

        let mut second = joint(Vec::new());
        second.joint_no = "J-2".into();
        let sheet = project(&[joint(Vec::new()), second], today());
        let columns = COLUMNS.to_vec();

        let start = grid::active_at(&sheet, &columns, 0, 1, false).expect("first joint, joint no");
        assert_eq!(start.row, "WM-1/J-1");
        assert_eq!(start.key, "jointNo");
        let down = grid::move_selection(&sheet, &columns, &start, 1, 0).expect("second joint");
        assert_eq!(down.row, "WM-1/J-2");
        let right = grid::move_selection(&sheet, &columns, &start, 0, 1).expect("next column");
        assert_eq!(right.key, "wpsNo");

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

    #[test]
    fn a_finished_or_failed_joint_is_never_reported_stalled() {
        let long_ago = today() - chrono::Duration::days(90);
        let mut finished = joint(
            JointStage::ALL
                .iter()
                .map(|stage| state(*stage, JointStageStatus::Passed))
                .collect(),
        );
        finished.last_activity_date = Some(long_ago);
        assert!(finished.all_passed);
        assert!(!is_stalled(&finished, today()), "Done is not Stalled");

        let mut failed = joint(vec![
            state(JointStage::Cutting, JointStageStatus::Passed),
            state(JointStage::Dimension, JointStageStatus::Failed),
        ]);
        failed.last_activity_date = Some(long_ago);
        assert!(failed.any_failed);
        assert!(!is_stalled(&failed, today()), "Failed already needs action");
    }
}
