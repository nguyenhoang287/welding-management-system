//! Pure gate for a QC job card — the port of
//! `WMS.Domain.Quality.JobApprovalRules` (rule version `QC-JOB-APPROVAL-1`).
//!
//! Approval signs the evidence review; release additionally requires every
//! joint to be complete. Both are maker-checker actions: the person who
//! prepared the job can never approve it, and the snapshot travels with the
//! decision so the evidence a job was approved against is immutable.

use std::collections::BTreeMap;

use chrono::NaiveDate;

use super::lifecycle::{
    InspectionLifecycleRules, InspectionMethods, InspectionRequestInput, JointQcSummary,
    QcMethodSummary,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobApprovalInput {
    pub target_type: Option<String>,
    pub spool_code: Option<String>,
    pub weld_map_drawing_no: Option<String>,
    pub joint_no: Option<String>,
    pub note: Option<String>,
    pub prepared_by: Option<i64>,
    pub approved_by: Option<i64>,
}

/// One joint the job card claims to cover, with the QC summary captured at
/// decision time. Drawing and joint form the weld map natural key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobApprovalTargetInput {
    pub weld_map_drawing_no: String,
    pub joint_no: String,
    pub spool_code: Option<String>,
    pub summary: JointQcSummary,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobApprovalDecision {
    pub can_approve: bool,
    pub can_release: bool,
    pub blockers: Vec<String>,
    pub snapshot: Vec<JobApprovalSnapshotJoint>,
}

/// The frozen per-joint evidence a decision was made against. It carries no
/// dates or actors on purpose — those belong to the approval row, not to a
/// re-derivable summary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobApprovalSnapshotJoint {
    pub weld_map_drawing_no: String,
    pub joint_no: String,
    pub spool_code: Option<String>,
    pub complete: bool,
    pub has_unresolved_reject_or_repair: bool,
    pub open_hold_count: i32,
    pub methods: Vec<QcMethodSummary>,
}

pub struct JobApprovalRules;

impl JobApprovalRules {
    pub const RULE_VERSION: &'static str = "QC-JOB-APPROVAL-1";

    pub fn validate(input: Option<&JobApprovalInput>) -> BTreeMap<String, String> {
        let mut errors = Self::validate_shape(input);
        let Some(input) = input else {
            return errors;
        };
        if let Some(approved_by) = input.approved_by {
            if approved_by < 1 {
                errors.insert("approvedBy".into(), "Approver is invalid.".into());
            } else if input.prepared_by == Some(approved_by) {
                errors.insert(
                    "approvedBy".into(),
                    "The person who prepared the QC job cannot approve it.".into(),
                );
            }
        }
        errors
    }

    pub fn validate_shape(input: Option<&JobApprovalInput>) -> BTreeMap<String, String> {
        let mut errors = BTreeMap::new();
        let Some(input) = input else {
            errors.insert("body".into(), "A QC job approval is required.".into());
            return errors;
        };

        let target_type = input.target_type.as_deref();
        if !matches!(target_type, Some("Joint") | Some("Spool")) {
            errors.insert(
                "targetType".into(),
                "Target type must be Joint or Spool.".into(),
            );
        }
        if target_type == Some("Joint") {
            if input
                .spool_code
                .as_deref()
                .is_some_and(|code| !code.is_empty())
            {
                errors.insert(
                    "spoolCode".into(),
                    "A joint QC job cannot name a spool.".into(),
                );
            }
            // Reuse the request identity checks so a joint job obeys the same
            // drawing/joint rules as the inspection requests it will drive.
            // Only those two keys are relevant here; the probe's method and
            // request date are filler (.NET passes DateOnly.MinValue).
            let probe = InspectionRequestInput {
                weld_map_drawing_no: input.weld_map_drawing_no.clone(),
                joint_no: input.joint_no.clone(),
                method: Some(InspectionMethods::RT.to_string()),
                request_date: Some(date_only_min_value()),
                request_no: None,
                inspector: None,
                coverage_percent: None,
                notes: None,
            };
            for (field, message) in InspectionLifecycleRules::validate_request(Some(&probe)) {
                if field == "weldMapDrawingNo" || field == "jointNo" {
                    errors.insert(field, message);
                }
            }
        } else if target_type == Some("Spool") {
            // A spool job must not smuggle joint identity: the two scopes are
            // exclusive so the weld map join has exactly one interpretation.
            if input
                .weld_map_drawing_no
                .as_deref()
                .is_some_and(|drawing| !drawing.is_empty())
            {
                errors.insert(
                    "weldMapDrawingNo".into(),
                    "A spool QC job cannot name a joint.".into(),
                );
            }
            if input
                .joint_no
                .as_deref()
                .is_some_and(|joint| !joint.is_empty())
            {
                errors.insert(
                    "jointNo".into(),
                    "A spool QC job cannot name a joint.".into(),
                );
            }
            let spool_code = input.spool_code.as_deref().unwrap_or_default().trim();
            if spool_code.is_empty() {
                errors.insert("spoolCode".into(), "Spool code is required.".into());
            } else if spool_code.chars().count() > InspectionLifecycleRules::MAX_IDENTITY_LENGTH {
                errors.insert("spoolCode".into(), "Spool code is too long.".into());
            }
        }
        if let Some(note) = input.note.as_deref() {
            if note.trim().chars().count() > InspectionLifecycleRules::MAX_NOTES_LENGTH {
                errors.insert(
                    "note".into(),
                    format!(
                        "Note must be at most {} characters.",
                        InspectionLifecycleRules::MAX_NOTES_LENGTH
                    ),
                );
            }
        }
        errors
    }

    pub fn decide(
        input: &JobApprovalInput,
        targets: &[JobApprovalTargetInput],
        validation_errors: Option<&[String]>,
    ) -> JobApprovalDecision {
        // Fresh validation errors (or the caller's frozen ones — the target
        // may have changed between validate and decide, which is itself a
        // blocker) join the per-joint checks in one list.
        let mut errors: Vec<String> = match validation_errors {
            Some(validation_errors) => validation_errors.to_vec(),
            None => Self::validate(Some(input)).into_values().collect(),
        };
        if input.prepared_by.is_some() && input.prepared_by == input.approved_by {
            errors.push("The person who prepared the QC job cannot approve it.".into());
        }
        if targets.is_empty() {
            errors.push("The target contains no joints in this project's weld map.".into());
        }

        let mut snapshot = Vec::with_capacity(targets.len());
        for target in targets {
            if !target.summary.complete {
                errors.push(format!(
                    "{}/{}: QC evidence is incomplete.",
                    target.weld_map_drawing_no, target.joint_no
                ));
            }
            if target.summary.has_unresolved_reject_or_repair {
                errors.push(format!(
                    "{}/{}: reject or repair remains open.",
                    target.weld_map_drawing_no, target.joint_no
                ));
            }
            if target.summary.open_hold_count > 0 {
                errors.push(format!(
                    "{}/{}: a hold is still open.",
                    target.weld_map_drawing_no, target.joint_no
                ));
            }
            snapshot.push(JobApprovalSnapshotJoint {
                weld_map_drawing_no: target.weld_map_drawing_no.clone(),
                joint_no: target.joint_no.clone(),
                spool_code: clean(target.spool_code.as_deref()),
                complete: target.summary.complete,
                has_unresolved_reject_or_repair: target.summary.has_unresolved_reject_or_repair,
                open_hold_count: target.summary.open_hold_count,
                methods: target.summary.methods.clone(),
            });
        }

        // The gate is answered on the RAW list — a duplicated message still
        // blocks — while the callers see each blocker once, in first-seen
        // order (the .NET Distinct(Ordinal) behavior).
        let approvable = errors.is_empty();
        let mut blockers: Vec<String> = Vec::with_capacity(errors.len());
        for error in errors {
            if !blockers.contains(&error) {
                blockers.push(error);
            }
        }
        JobApprovalDecision {
            can_approve: approvable,
            can_release: approvable,
            blockers,
            snapshot,
        }
    }
}

/// .NET `Clean`: trim, then drop empty — padding must not become a value in
/// the immutable snapshot.
fn clean(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|trimmed| !trimmed.is_empty())
        .map(str::to_string)
}

/// .NET `DateOnly.MinValue` — the identity probe inside `validate_shape` only
/// needs a non-null request date; no rule reads its value.
fn date_only_min_value() -> NaiveDate {
    NaiveDate::from_ymd_opt(1, 1, 1).expect("year 1 is a valid DateOnly minimum")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn joint_input(note: Option<&str>, prepared_by: i64, approved_by: i64) -> JobApprovalInput {
        JobApprovalInput {
            target_type: Some("Joint".to_string()),
            spool_code: None,
            weld_map_drawing_no: Some("WM-1".to_string()),
            joint_no: Some("J-1".to_string()),
            note: note.map(str::to_string),
            prepared_by: Some(prepared_by),
            approved_by: Some(approved_by),
        }
    }

    fn spool_input(note: Option<&str>) -> JobApprovalInput {
        JobApprovalInput {
            target_type: Some("Spool".to_string()),
            spool_code: Some("SP-1".to_string()),
            weld_map_drawing_no: None,
            joint_no: None,
            note: note.map(str::to_string),
            prepared_by: Some(7),
            approved_by: Some(8),
        }
    }

    fn target(complete: bool) -> JobApprovalTargetInput {
        JobApprovalTargetInput {
            weld_map_drawing_no: "WM-1".to_string(),
            joint_no: "J-1".to_string(),
            spool_code: Some("SP-1".to_string()),
            summary: plain_summary(complete),
        }
    }

    fn plain_summary(complete: bool) -> JointQcSummary {
        JointQcSummary {
            complete,
            has_unresolved_reject_or_repair: false,
            has_hold: false,
            open_hold_count: 0,
            methods: vec![QcMethodSummary {
                method: "RT".to_string(),
                required: true,
                complete,
                pending: !complete,
            }],
        }
    }

    #[test]
    fn approval_requires_complete_joint_and_separate_person() {
        let decision =
            JobApprovalRules::decide(&joint_input(Some("Reviewed"), 7, 7), &[target(true)], None);
        assert!(!decision.can_approve);
        assert!(
            decision
                .blockers
                .iter()
                .any(|b| b.contains("cannot approve")),
            "maker-checker must block self approval"
        );
        assert_eq!(decision.snapshot.len(), 1);
    }

    #[test]
    fn incomplete_reject_or_hold_blocks_release() {
        let summary = JointQcSummary {
            complete: false,
            has_unresolved_reject_or_repair: true,
            has_hold: true,
            open_hold_count: 1,
            methods: vec![QcMethodSummary {
                method: "RT".to_string(),
                required: true,
                complete: false,
                pending: true,
            }],
        };
        let decision = JobApprovalRules::decide(
            &joint_input(None, 7, 8),
            &[JobApprovalTargetInput {
                weld_map_drawing_no: "WM-1".to_string(),
                joint_no: "J-1".to_string(),
                spool_code: Some("SP-1".to_string()),
                summary,
            }],
            None,
        );
        assert!(!decision.can_approve);
        assert!(!decision.can_release);
        assert!(decision.blockers.iter().any(|b| b.contains("incomplete")));
        assert!(decision.blockers.iter().any(|b| b.contains("remains open")));
        assert!(decision.blockers.iter().any(|b| b.contains("hold")));
    }

    #[test]
    fn complete_spool_can_be_approved_with_snapshot() {
        let second = JobApprovalTargetInput {
            weld_map_drawing_no: "WM-2".to_string(),
            joint_no: "J-2".to_string(),
            spool_code: Some("SP-1".to_string()),
            summary: plain_summary(true),
        };
        let decision = JobApprovalRules::decide(
            &spool_input(Some("All evidence reviewed")),
            &[target(true), second],
            None,
        );
        assert!(decision.can_approve);
        assert!(decision.can_release);
        assert_eq!(decision.snapshot.len(), 2);
        assert!(
            decision
                .snapshot
                .iter()
                .all(|row| row.spool_code.as_deref() == Some("SP-1"))
        );
    }

    #[test]
    fn empty_target_cannot_be_approved() {
        let decision = JobApprovalRules::decide(&spool_input(None), &[], None);
        assert!(!decision.can_approve);
        assert!(decision.blockers.iter().any(|b| b.contains("no joints")));
    }

    #[test]
    fn validation_errors_are_part_of_the_approval_decision() {
        let decision = JobApprovalRules::decide(
            &joint_input(None, 7, 8),
            &[target(true)],
            Some(&["The target changed before approval.".to_string()]),
        );
        assert!(!decision.can_approve);
        assert!(
            decision
                .blockers
                .contains(&"The target changed before approval.".to_string())
        );
    }

    #[test]
    fn mixed_joint_and_spool_identity_is_refused() {
        let errors = JobApprovalRules::validate(Some(&JobApprovalInput {
            target_type: Some("Joint".to_string()),
            spool_code: Some("SP-1".to_string()),
            weld_map_drawing_no: Some("WM-1".to_string()),
            joint_no: Some("J-1".to_string()),
            note: None,
            prepared_by: Some(7),
            approved_by: Some(8),
        }));
        assert!(errors.contains_key("spoolCode"));

        let errors = JobApprovalRules::validate(Some(&JobApprovalInput {
            target_type: Some("Spool".to_string()),
            spool_code: Some("SP-1".to_string()),
            weld_map_drawing_no: Some("WM-1".to_string()),
            joint_no: Some("J-1".to_string()),
            note: None,
            prepared_by: Some(7),
            approved_by: Some(8),
        }));
        assert!(errors.contains_key("weldMapDrawingNo"));
        assert!(errors.contains_key("jointNo"));
    }

    #[test]
    fn target_shape_errors_are_returned() {
        let errors = JobApprovalRules::validate(Some(&JobApprovalInput {
            target_type: Some("Joint".to_string()),
            spool_code: None,
            weld_map_drawing_no: Some(String::new()),
            joint_no: Some("J-1".to_string()),
            note: Some("x".repeat(2001)),
            prepared_by: Some(7),
            approved_by: Some(8),
        }));
        assert!(errors.contains_key("weldMapDrawingNo"));
        assert!(errors.contains_key("note"));
    }

    #[test]
    fn validate_rejects_self_approval_and_bad_actor_ids() {
        let errors = JobApprovalRules::validate(Some(&joint_input(None, 7, 7)));
        assert!(errors.contains_key("approvedBy"));

        let mut invalid_approver = joint_input(None, 7, 8);
        invalid_approver.approved_by = Some(0);
        let errors = JobApprovalRules::validate(Some(&invalid_approver));
        assert_eq!(errors["approvedBy"], "Approver is invalid.");

        // Validation never fires for a reviewed-but-not-approved job.
        let mut prepared_only = joint_input(None, 7, 8);
        prepared_only.approved_by = None;
        assert!(JobApprovalRules::validate(Some(&prepared_only)).is_empty());
    }

    #[test]
    fn unknown_target_type_is_refused() {
        let mut wrong = joint_input(None, 7, 8);
        wrong.target_type = Some("Weld".to_string());
        let errors = JobApprovalRules::validate(Some(&wrong));
        assert!(errors.contains_key("targetType"));
    }

    #[test]
    fn null_input_reports_a_body_error() {
        let errors = JobApprovalRules::validate(None);
        assert_eq!(errors["body"], "A QC job approval is required.");
    }
}
