use std::collections::BTreeMap;
use wms_contract::{JointStage, JointStageStateDto, JointStageStatus};

pub mod imports;
pub mod manager;
pub mod materials;
pub mod project_control;
pub mod quality;
pub mod registers;
pub mod security;
pub use security::account_rules::can_weaken_self;
pub mod workforce;
pub mod wps;

#[derive(Debug, Clone, PartialEq)]
pub struct JointStageSummary {
    pub current_stage: Option<JointStage>,
    pub all_passed: bool,
    pub any_failed: bool,
}

pub fn latest_per_stage(
    events: &[(JointStage, JointStageStatus)],
) -> BTreeMap<JointStage, JointStageStatus> {
    let mut latest = BTreeMap::new();
    for (stage, status) in events {
        latest.insert(*stage, *status);
    }
    latest
}

pub fn summarize(latest: &BTreeMap<JointStage, JointStageStatus>) -> JointStageSummary {
    let current = JointStage::ALL
        .into_iter()
        .find(|stage| latest.get(stage) != Some(&JointStageStatus::Passed));
    let any_failed = latest
        .values()
        .any(|status| *status == JointStageStatus::Failed);
    JointStageSummary {
        current_stage: current,
        all_passed: current.is_none(),
        any_failed,
    }
}

pub fn summarize_states(states: &[JointStageStateDto]) -> JointStageSummary {
    let mut latest = BTreeMap::new();
    for state in states {
        latest.insert(state.stage, state.status);
    }
    summarize(&latest)
}

pub fn can_record(
    stage: JointStage,
    status: JointStageStatus,
    summary: &JointStageSummary,
) -> Result<(), String> {
    let failing = status == JointStageStatus::Failed;
    let Some(current) = summary.current_stage else {
        return if failing {
            Ok(())
        } else {
            Err("Every stage has already passed for this joint.".into())
        };
    };

    if stage == current {
        return Ok(());
    }
    if failing && stage_index(stage) < stage_index(current) {
        return Ok(());
    }

    Err(if failing {
        format!(
            "The joint is still at {}; a later stage cannot fail before it is reached.",
            current.label()
        )
    } else {
        format!(
            "An earlier stage ({}) must pass before {} can be recorded.",
            current.label(),
            stage.label()
        )
    })
}

fn stage_index(stage: JointStage) -> usize {
    JointStage::ALL
        .iter()
        .position(|candidate| *candidate == stage)
        .unwrap_or(usize::MAX)
}

// ---------------------------------------------------------------------------
// The two-party hand-over
//
// The pipeline used to have one writer: whoever held `production.edit` recorded
// "Passed" or "Failed" at the current step. That made the ledger a single
// voice, so a "QC acceptance" was only a word in a permission name. The
// hand-over splits the voice in two:
//
//   Construction --Submit--> (waiting for QC) --QC Passed/Failed--> next step
//
// The derivation below is the ONLY place that decides whose turn it is. The
// server, the desktop optimistic update and the tests all call it, so a stale
// client cannot invent a turn.
// ---------------------------------------------------------------------------

/// Who performs a step. The distinction is the control: Construction submits
/// work, QC records verdicts, and neither can do the other's half.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StageOwner {
    Construction,
    Qc,
}

/// The latest fact of one step, before the pipeline order is applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StageState {
    NotStarted,
    Submitted,
    Passed,
    Failed,
}

/// The derived picture of one joint: what is done, where it is, whose turn it
/// is, and whether the current step is a re-do after a rejection.
#[derive(Debug, Clone, PartialEq)]
pub struct JointFlow {
    pub states: BTreeMap<JointStage, StageState>,
    pub current_stage: Option<JointStage>,
    pub holder: Option<StageOwner>,
    pub rework: bool,
    pub all_passed: bool,
    pub any_failed: bool,
}

impl From<StageOwner> for wms_contract::StageHolder {
    fn from(owner: StageOwner) -> Self {
        match owner {
            StageOwner::Construction => wms_contract::StageHolder::Construction,
            StageOwner::Qc => wms_contract::StageHolder::Qc,
        }
    }
}

/// The owner of a step. `Welding` belongs to Construction: the person who
/// welded also does the first visual check before handing over.
pub fn owner(stage: JointStage) -> StageOwner {
    match stage {
        JointStage::Cutting | JointStage::FitUp | JointStage::Welding => StageOwner::Construction,
        JointStage::Dimension
        | JointStage::Visual
        | JointStage::NDT
        | JointStage::DimensionAfterWelding => StageOwner::Qc,
    }
}

/// Whether a step has its own QC verdict. `Welding` does not: its hand-over
/// is the declaration "weld and self-visual are done", and the QC check is the
/// next step, `Visual`.
pub fn judged(stage: JointStage) -> bool {
    stage != JointStage::Welding
}

/// Where a rejection sends the joint. The default is the previous step; the
/// two check steps that are re-done in place (Visual) or that close the
/// pipeline (Cutting) keep their own name. Changing the business rule is a
/// change HERE, never a data migration.
pub fn rework_target(stage: JointStage) -> JointStage {
    match stage {
        JointStage::Cutting => JointStage::Cutting,
        JointStage::Dimension => JointStage::Cutting,
        JointStage::FitUp => JointStage::Dimension,
        JointStage::Welding => JointStage::FitUp,
        JointStage::Visual => JointStage::Visual,
        JointStage::NDT => JointStage::Visual,
        JointStage::DimensionAfterWelding => JointStage::NDT,
    }
}

/// Derive the whole picture from the ledger. `events` is ordered by id, oldest
/// first; the newest event of each step wins.
pub fn derive_flow(events: &[(i64, JointStage, JointStageStatus)]) -> JointFlow {
    let mut latest: BTreeMap<JointStage, (i64, JointStageStatus)> = BTreeMap::new();
    for (id, stage, status) in events {
        latest.insert(*stage, (*id, *status));
    }

    let state = |stage: JointStage| -> StageState {
        match latest.get(&stage).map(|(_, status)| *status) {
            None => StageState::NotStarted,
            Some(JointStageStatus::Submitted) => StageState::Submitted,
            Some(JointStageStatus::Passed) => StageState::Passed,
            Some(JointStageStatus::Failed) => StageState::Failed,
        }
    };
    // A hand-over step has no verdict of its own: once submitted it is done as
    // far as the pipeline order is concerned, and the next step (Visual) is the
    // one that gets judged.
    let effective = |stage: JointStage| -> StageState {
        match state(stage) {
            StageState::Submitted if !judged(stage) => StageState::Passed,
            other => other,
        }
    };

    let mut states = BTreeMap::new();
    for stage in JointStage::ALL {
        states.insert(stage, state(stage));
    }
    let any_failed = JointStage::ALL
        .iter()
        .any(|stage| state(*stage) == StageState::Failed);

    let Some(frontier) = JointStage::ALL
        .iter()
        .copied()
        .find(|stage| effective(*stage) != StageState::Passed)
    else {
        return JointFlow {
            states,
            current_stage: None,
            holder: None,
            rework: false,
            all_passed: true,
            any_failed,
        };
    };

    let (current_stage, holder, rework) = match effective(frontier) {
        StageState::Submitted => (Some(frontier), Some(StageOwner::Qc), false),
        StageState::Failed => {
            let target = rework_target(frontier);
            if target == frontier {
                (Some(frontier), Some(owner(frontier)), true)
            } else {
                let target_id = latest.get(&target).map(|(id, _)| *id).unwrap_or(i64::MIN);
                let frontier_id = latest.get(&frontier).map(|(id, _)| *id).unwrap_or(i64::MIN);
                // The previous step has already been re-done and accepted after
                // the rejection: the joint is back at the rejected step.
                if target_id > frontier_id && effective(target) == StageState::Passed {
                    (Some(frontier), Some(owner(frontier)), true)
                } else {
                    (Some(target), Some(owner(target)), true)
                }
            }
        }
        _ => (Some(frontier), Some(owner(frontier)), false),
    };

    JointFlow {
        states,
        current_stage,
        holder,
        rework,
        all_passed: false,
        any_failed,
    }
}

/// The same derivation from the wire shape the screens already carry.
pub fn derive_flow_states(states: &[JointStageStateDto]) -> JointFlow {
    let mut events: Vec<(i64, JointStage, JointStageStatus)> = states
        .iter()
        .map(|state| (state.last_event_id.unwrap_or(0), state.stage, state.status))
        .collect();
    events.sort_by_key(|(id, _, _)| *id);
    derive_flow(&events)
}

pub fn can_submit(stage: JointStage, flow: &JointFlow) -> Result<(), String> {
    if owner(stage) != StageOwner::Construction {
        return Err(format!(
            "{} is a QC step and cannot be submitted by Construction.",
            stage.display_label()
        ));
    }
    let Some(current) = flow.current_stage else {
        return Err("Every step has already passed for this joint.".into());
    };
    if current != stage {
        return Err(format!(
            "The joint is at {}; {} cannot be submitted yet.",
            current.display_label(),
            stage.display_label()
        ));
    }
    if flow.holder != Some(StageOwner::Construction) {
        return Err(format!(
            "{} is already waiting for QC.",
            stage.display_label()
        ));
    }
    Ok(())
}

pub fn can_judge(stage: JointStage, flow: &JointFlow) -> Result<(), String> {
    if !judged(stage) {
        return Err(format!(
            "{} is a hand-over step and has no QC verdict.",
            stage.display_label()
        ));
    }
    let Some(current) = flow.current_stage else {
        return Err("Every step has already passed for this joint.".into());
    };
    if current != stage {
        return Err(format!(
            "The joint is at {}; {} cannot be judged yet.",
            current.display_label(),
            stage.display_label()
        ));
    }
    if flow.holder != Some(StageOwner::Qc) {
        return Err(format!("{} is not waiting for QC.", stage.display_label()));
    }
    Ok(())
}

pub fn validate_identity(drawing_no: &str, joint_no: &str) -> Result<(), BTreeMap<String, String>> {
    let mut errors = BTreeMap::new();
    let drawing = drawing_no.trim();
    let joint = joint_no.trim();
    if drawing.is_empty() {
        errors.insert(
            "weldMapDrawingNo".into(),
            "Weld map drawing number is required.".into(),
        );
    } else if drawing.chars().count() > 120 {
        errors.insert(
            "weldMapDrawingNo".into(),
            "Weld map drawing number must be at most 120 characters.".into(),
        );
    }
    if joint.is_empty() {
        errors.insert("jointNo".into(), "Joint number is required.".into());
    } else if joint.chars().count() > 60 {
        errors.insert(
            "jointNo".into(),
            "Joint number must be at most 60 characters.".into(),
        );
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(stage: JointStage, status: JointStageStatus) -> JointStageStateDto {
        JointStageStateDto {
            stage,
            status,
            last_event_id: None,
            event_date: None,
            welder_name: None,
            notes: None,
        }
    }

    fn passed(stage: JointStage) -> JointStageStateDto {
        state(stage, JointStageStatus::Passed)
    }

    #[test]
    fn pipeline_advances_in_order() {
        let summary =
            summarize_states(&[passed(JointStage::Cutting), passed(JointStage::Dimension)]);
        assert_eq!(summary.current_stage, Some(JointStage::FitUp));
        assert!(can_record(JointStage::FitUp, JointStageStatus::Passed, &summary).is_ok());
        assert!(can_record(JointStage::Welding, JointStageStatus::Passed, &summary).is_err());
    }

    #[test]
    fn failure_on_completed_stage_reopens_pipeline() {
        let summary =
            summarize_states(&JointStage::ALL.into_iter().map(passed).collect::<Vec<_>>());
        assert!(summary.all_passed);
        assert!(can_record(JointStage::NDT, JointStageStatus::Failed, &summary).is_ok());
    }

    #[test]
    fn seven_steps_are_all_required() {
        let events: Vec<(i64, JointStage, JointStageStatus)> = JointStage::ALL
            .iter()
            .enumerate()
            .map(|(index, stage)| (index as i64 + 1, *stage, JointStageStatus::Passed))
            .collect();
        let flow = derive_flow(&events);
        assert!(flow.all_passed);
        assert_eq!(flow.current_stage, None);
        assert_eq!(flow.holder, None);
    }

    #[test]
    fn construction_submits_and_qc_accepts() {
        let flow = derive_flow(&[(1, JointStage::Cutting, JointStageStatus::Submitted)]);
        assert_eq!(flow.current_stage, Some(JointStage::Cutting));
        assert_eq!(flow.holder, Some(StageOwner::Qc));
        assert!(can_judge(JointStage::Cutting, &flow).is_ok());
        assert!(can_submit(JointStage::Cutting, &flow).is_err());
        assert!(can_submit(JointStage::FitUp, &flow).is_err());

        let flow = derive_flow(&[
            (1, JointStage::Cutting, JointStageStatus::Submitted),
            (2, JointStage::Cutting, JointStageStatus::Passed),
        ]);
        // Dimension belongs to QC, so it is already QC's turn when Cutting passes.
        assert_eq!(flow.current_stage, Some(JointStage::Dimension));
        assert_eq!(flow.holder, Some(StageOwner::Qc));
        assert!(can_judge(JointStage::Dimension, &flow).is_ok());
    }

    #[test]
    fn construction_cannot_accept_and_qc_cannot_submit() {
        let flow = derive_flow(&[(1, JointStage::Cutting, JointStageStatus::Submitted)]);
        assert!(can_judge(JointStage::Cutting, &flow).is_ok());

        let flow = derive_flow(&[(1, JointStage::Cutting, JointStageStatus::Passed)]);
        // Dimension is QC-owned: it is not a Construction submission.
        assert!(can_submit(JointStage::Dimension, &flow).is_err());
        // And Welding has no QC verdict of its own.
        assert!(can_judge(JointStage::Welding, &flow).is_err());
    }

    #[test]
    fn welding_submission_hands_over_to_visual() {
        let flow = derive_flow(&[
            (1, JointStage::Cutting, JointStageStatus::Passed),
            (2, JointStage::Dimension, JointStageStatus::Passed),
            (3, JointStage::FitUp, JointStageStatus::Passed),
            (4, JointStage::Welding, JointStageStatus::Submitted),
        ]);
        assert_eq!(flow.current_stage, Some(JointStage::Visual));
        assert_eq!(flow.holder, Some(StageOwner::Qc));
    }

    #[test]
    fn visual_rejection_stays_on_visual() {
        let flow = derive_flow(&[
            (1, JointStage::Cutting, JointStageStatus::Passed),
            (2, JointStage::Dimension, JointStageStatus::Passed),
            (3, JointStage::FitUp, JointStageStatus::Passed),
            (4, JointStage::Welding, JointStageStatus::Submitted),
            (5, JointStage::Visual, JointStageStatus::Failed),
        ]);
        assert_eq!(flow.current_stage, Some(JointStage::Visual));
        assert_eq!(flow.holder, Some(StageOwner::Qc));
        assert!(flow.rework);
    }

    #[test]
    fn fit_up_rejection_reopens_dimension_then_fit_up() {
        let rejected = vec![
            (1, JointStage::Cutting, JointStageStatus::Passed),
            (2, JointStage::Dimension, JointStageStatus::Passed),
            (3, JointStage::FitUp, JointStageStatus::Submitted),
            (4, JointStage::FitUp, JointStageStatus::Failed),
        ];
        let flow = derive_flow(&rejected);
        assert_eq!(flow.current_stage, Some(JointStage::Dimension));
        assert_eq!(flow.holder, Some(StageOwner::Qc));

        let mut redone = rejected.clone();
        redone.push((5, JointStage::Dimension, JointStageStatus::Passed));
        let flow = derive_flow(&redone);
        assert_eq!(flow.current_stage, Some(JointStage::FitUp));
        assert_eq!(flow.holder, Some(StageOwner::Construction));
        assert!(flow.rework);
    }

    #[test]
    fn ndt_rejection_reopens_visual_then_ndt() {
        let rejected = vec![
            (1, JointStage::Cutting, JointStageStatus::Passed),
            (2, JointStage::Dimension, JointStageStatus::Passed),
            (3, JointStage::FitUp, JointStageStatus::Passed),
            (4, JointStage::Welding, JointStageStatus::Submitted),
            (5, JointStage::Visual, JointStageStatus::Passed),
            (6, JointStage::NDT, JointStageStatus::Failed),
        ];
        let flow = derive_flow(&rejected);
        assert_eq!(flow.current_stage, Some(JointStage::Visual));
        assert_eq!(flow.holder, Some(StageOwner::Qc));

        let mut redone = rejected.clone();
        redone.push((7, JointStage::Visual, JointStageStatus::Passed));
        let flow = derive_flow(&redone);
        assert_eq!(flow.current_stage, Some(JointStage::NDT));
        assert_eq!(flow.holder, Some(StageOwner::Qc));
        assert!(flow.rework);
    }

    #[test]
    fn final_dimension_rejection_reopens_ndt() {
        let rejected = vec![
            (1, JointStage::Cutting, JointStageStatus::Passed),
            (2, JointStage::Dimension, JointStageStatus::Passed),
            (3, JointStage::FitUp, JointStageStatus::Passed),
            (4, JointStage::Welding, JointStageStatus::Submitted),
            (5, JointStage::Visual, JointStageStatus::Passed),
            (6, JointStage::NDT, JointStageStatus::Passed),
            (
                7,
                JointStage::DimensionAfterWelding,
                JointStageStatus::Failed,
            ),
        ];
        let flow = derive_flow(&rejected);
        assert_eq!(flow.current_stage, Some(JointStage::NDT));
        assert_eq!(flow.holder, Some(StageOwner::Qc));
    }

    #[test]
    fn a_late_step_cannot_be_recorded_before_its_turn() {
        let flow = derive_flow(&[(1, JointStage::Cutting, JointStageStatus::Passed)]);
        assert!(can_judge(JointStage::NDT, &flow).is_err());
        assert!(can_submit(JointStage::Welding, &flow).is_err());
    }
}
