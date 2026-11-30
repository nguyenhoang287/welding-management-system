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

    #[test]
    fn pipeline_advances_in_order() {
        let summary = summarize_states(&[
            JointStageStateDto {
                stage: JointStage::Cutting,
                status: JointStageStatus::Passed,
                event_date: None,
                welder_name: None,
                notes: None,
            },
            JointStageStateDto {
                stage: JointStage::Dimension,
                status: JointStageStatus::Passed,
                event_date: None,
                welder_name: None,
                notes: None,
            },
        ]);
        assert_eq!(summary.current_stage, Some(JointStage::FitUp));
        assert!(can_record(JointStage::FitUp, JointStageStatus::Passed, &summary).is_ok());
        assert!(can_record(JointStage::Welding, JointStageStatus::Passed, &summary).is_err());
    }

    #[test]
    fn failure_on_completed_stage_reopens_pipeline() {
        let summary = summarize_states(
            &JointStage::ALL
                .into_iter()
                .map(|stage| JointStageStateDto {
                    stage,
                    status: JointStageStatus::Passed,
                    event_date: None,
                    welder_name: None,
                    notes: None,
                })
                .collect::<Vec<_>>(),
        );
        assert!(summary.all_passed);
        assert!(can_record(JointStage::NDT, JointStageStatus::Failed, &summary).is_ok());
    }
}
