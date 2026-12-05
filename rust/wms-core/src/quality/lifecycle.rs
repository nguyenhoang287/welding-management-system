//! Pure validation and lifecycle rules for the QC evidence layer — the port of
//! `WMS.Domain.Quality.InspectionLifecycleRules`, including the method /
//! result / hold-target catalogues that live next to it in .NET.
//!
//! The six fabrication stages stay owned by the pipeline helpers
//! (`wms_core::summarize`, .NET `JointStageRules`). This layer answers only
//! whether inspection evidence is complete; it never records, infers, or
//! replaces a pipeline verdict.
//!
//! Rules are copied from the .NET source VERBATIM — same limits, same
//! messages, same keys — so a write the Rust server refuses is one the .NET
//! server refuses too. Text lengths are counted in `char`s (the .NET code
//! counts UTF-16 units; the two only differ above the BMP, which the capped
//! fields never reach).

use std::collections::BTreeMap;

use chrono::NaiveDate;
use rust_decimal::Decimal;

// ---------------------------------------------------------------------------
// Catalogues
// ---------------------------------------------------------------------------

/// The evidence-layer catalogue for one weld joint. These methods name
/// inspections, not the six fabrication stages owned by the pipeline rules.
pub struct InspectionMethods;

impl InspectionMethods {
    pub const FIT_UP: &'static str = "FitUp";
    pub const VT: &'static str = "VT";
    pub const RT: &'static str = "RT";
    pub const UT: &'static str = "UT";
    pub const MT: &'static str = "MT";
    pub const PT: &'static str = "PT";
    pub const PMI: &'static str = "PMI";
    pub const PWHT: &'static str = "PWHT";
    /// Phased-array UT from the weld map's PAUT percentage column.
    pub const PAUT: &'static str = "PAUT";
    /// MT after gouging. A separate method, not a replacement for MT: one
    /// joint may carry both an ordinary MT and an MT (AG) result.
    pub const MTAG: &'static str = "MTAG";

    /// Every known method. Ordinal equality, exactly like .NET's
    /// `StringComparer.Ordinal` lookup — the catalogue is code, the database
    /// only assigns, so an unknown string can never pass as a method.
    pub const ALL: [&'static str; 10] = [
        Self::FIT_UP,
        Self::VT,
        Self::RT,
        Self::UT,
        Self::MT,
        Self::PT,
        Self::PMI,
        Self::PWHT,
        Self::PAUT,
        Self::MTAG,
    ];

    pub fn is_known(method: Option<&str>) -> bool {
        method.is_some_and(|candidate| Self::ALL.contains(&candidate))
    }

    /// An NDT request is examination evidence. Fit-up and PWHT have their own
    /// records; PMI is an examination but is not an NDT request in this slice.
    pub fn is_ndt(method: &str) -> bool {
        matches!(
            method,
            Self::RT | Self::UT | Self::MT | Self::PT | Self::PMI | Self::PAUT | Self::MTAG
        )
    }

    /// The fabrication stage whose aggregate verdict this evidence may
    /// support. VT deliberately keeps the pipeline's historical spelling
    /// "Visual" (`JointStageRules`). Returning `None` means this slice does
    /// not append a stage verdict.
    pub fn pipeline_stage(method: &str) -> Option<&'static str> {
        match method {
            Self::FIT_UP => Some("FitUp"),
            Self::VT => Some("Visual"),
            Self::RT | Self::UT | Self::MT | Self::PT | Self::PMI | Self::PAUT | Self::MTAG => {
                Some("NDT")
            }
            _ => None,
        }
    }
}

/// An inspection's result vocabulary. Only Accept is positive evidence; every
/// other value leaves work open or evidence incomplete.
pub struct InspectionResults;

impl InspectionResults {
    pub const PENDING: &'static str = "Pending";
    pub const ACCEPT: &'static str = "Accept";
    pub const REJECT: &'static str = "Reject";
    pub const REPAIR: &'static str = "Repair";
    pub const REWORK: &'static str = "Rework";

    pub const ALL: [&'static str; 5] = [
        Self::PENDING,
        Self::ACCEPT,
        Self::REJECT,
        Self::REPAIR,
        Self::REWORK,
    ];

    pub fn is_known(result: Option<&str>) -> bool {
        result.is_some_and(|candidate| Self::ALL.contains(&candidate))
    }

    /// Only an accepted result closes the joint; Reject/Repair/Rework keep it
    /// open and Pending proves nothing yet.
    pub fn closes_joint(result: Option<&str>) -> bool {
        result == Some(Self::ACCEPT)
    }
}

/// The two things that can be put on hold. The value is data, not a naming
/// convention on a free-text field.
pub struct QcHoldTargets;

impl QcHoldTargets {
    pub const SPOOL: &'static str = "Spool";
    pub const JOINT: &'static str = "Joint";

    pub const ALL: [&'static str; 2] = [Self::SPOOL, Self::JOINT];

    pub fn is_known(target: Option<&str>) -> bool {
        target.is_some_and(|candidate| Self::ALL.contains(&candidate))
    }
}

// ---------------------------------------------------------------------------
// Input records (mirror the .NET positional records field for field)
// ---------------------------------------------------------------------------

/// A request to examine one natural-key joint. No report exists yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InspectionRequestInput {
    pub weld_map_drawing_no: Option<String>,
    pub joint_no: Option<String>,
    pub method: Option<String>,
    pub request_date: Option<NaiveDate>,
    pub request_no: Option<String>,
    pub inspector: Option<String>,
    pub coverage_percent: Option<Decimal>,
    pub notes: Option<String>,
}

/// The recorded outcome of a request. Required-examination evidence is a
/// separate immutable row, so a mistaken report is never edited away.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InspectionResultInput {
    pub inspection_id: Option<i64>,
    pub inspection_date: Option<NaiveDate>,
    pub report_no: Option<String>,
    pub acceptance_standard: Option<String>,
    pub acceptance_clause: Option<String>,
    pub result: Option<String>,
    pub inspector: Option<String>,
    pub notes: Option<String>,
}

/// One defect found during an inspection. Measurements are optional because
/// not every method produces a length, but the type and location identify the
/// issue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InspectionDefectInput {
    pub inspection_id: Option<i64>,
    pub defect_type: Option<String>,
    pub location: Option<String>,
    pub size: Option<Decimal>,
    pub length: Option<Decimal>,
    pub unit: Option<String>,
    pub notes: Option<String>,
}

/// A repair/rework action arising from failed evidence. Optional roster and
/// qualification references remain references: matching ranges at the action
/// date is a later gate (`QualificationRangeRules`), not something this
/// foundation guesses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QcRepairInput {
    pub inspection_id: Option<i64>,
    pub repair_date: Option<NaiveDate>,
    pub welder_id: Option<i64>,
    pub wps_revision_id: Option<i64>,
    pub certificate_id: Option<i64>,
    pub required_reexam_method: Option<String>,
    pub notes: Option<String>,
}

/// One append-only hold event, or one release event naming the hold it closes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QcHoldInput {
    pub target_type: Option<String>,
    pub spool_code: Option<String>,
    pub weld_map_drawing_no: Option<String>,
    pub joint_no: Option<String>,
    pub hold_id: Option<i64>,
    pub reason: Option<String>,
}

/// One row of required-method evidence as the QC summary understands it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InspectionEvidenceInput {
    pub method: String,
    pub result: String,
    pub inspection_count: i32,
    pub open_repair_count: i32,
    pub pending_reexam_count: i32,
    pub closed_repair_count: i32,
}

/// The measured inputs to a joint QC summary. No production-stage status is
/// accepted here: this layer must never become a second six-stage result
/// truth.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct JointQcEvidence {
    pub inspections: Vec<InspectionEvidenceInput>,
    pub required_methods: Vec<String>,
    pub open_hold_count: i32,
    /// LAM is a UT lamination check: the UT examination is the evidence, the
    /// Lamination report document is the deliverable. Both are needed when the
    /// numeric LAM requirement is above zero.
    pub lamination_required: bool,
    pub lamination_report_present: bool,
}

/// A required method and whether its evidence is sufficient. Pending means
/// there is not yet an accepted result; it never means the joint passed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QcMethodSummary {
    pub method: String,
    pub required: bool,
    pub complete: bool,
    pub pending: bool,
}

/// Additional QC evidence for a joint. It intentionally carries no
/// `CurrentStage` or `AllPassed` value from the fabrication pipeline.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct JointQcSummary {
    pub complete: bool,
    pub has_unresolved_reject_or_repair: bool,
    pub has_hold: bool,
    pub open_hold_count: i32,
    pub methods: Vec<QcMethodSummary>,
}

// ---------------------------------------------------------------------------
// Rules
// ---------------------------------------------------------------------------

/// Pure validation and lifecycle rules for the QC evidence layer.
pub struct InspectionLifecycleRules;

impl InspectionLifecycleRules {
    pub const MAX_IDENTITY_LENGTH: usize = 120;
    pub const MAX_JOINT_NO_LENGTH: usize = 60;
    pub const MAX_CODE_LENGTH: usize = 120;
    pub const MAX_NAME_LENGTH: usize = 200;
    pub const MAX_NOTES_LENGTH: usize = 2000;
    pub const MAX_MEASUREMENT_LENGTH: usize = 500;
    /// .NET `decimal` ceiling for measurements: 999999999999999.999 — mantissa
    /// 999999999999999999 at scale 3, split into 32-bit parts for the const
    /// `from_parts` constructor (`Decimal::new` is not const). The mantissa
    /// fits the same 96 bits .NET decimal has, so the boundary is identical on
    /// both servers; the test suite asserts the parts assemble to that exact
    /// value.
    pub const MAX_MEASUREMENT: Decimal = Decimal::from_parts(0xA763_FFFF, 0x0DE0_B6B3, 0, false, 3);

    /// The report number as it is STORED: trimmed, or `None` when the cell
    /// says nothing. The database's uniqueness rule is
    /// `project + lower(btrim(report_no))`, so storing the padding would make
    /// the key a client sees differ from the key the index enforces.
    pub fn normalize_report_no(value: Option<&str>) -> Option<&str> {
        value.map(str::trim).filter(|trimmed| !trimmed.is_empty())
    }

    /// The report number as it is COMPARED. The unique index in migration 0020
    /// is on `lower(btrim(report_no))`; this is the same idea in memory, for
    /// the in-file checks that must answer before anything is written. Compare
    /// keys, never raw text — "RT-1" and " rt-1 " are one report.
    pub fn report_key(value: Option<&str>) -> String {
        Self::normalize_report_no(value)
            .map(str::to_lowercase)
            .unwrap_or_default()
    }

    /// The identity of one inspection attempt: which joint, which method,
    /// which request date. Case-folded because the drawing/joint columns are
    /// citext, so the database treats "wm-1" and "WM-1" as one joint — an
    /// in-memory check that compared them case-sensitively would disagree with
    /// the store. The method keeps its own case: only the citext columns are
    /// folded.
    pub fn attempt_key(
        weld_map_drawing_no: Option<&str>,
        joint_no: Option<&str>,
        method: Option<&str>,
        request_date: NaiveDate,
    ) -> String {
        format!(
            "{}/{}/{}/{}",
            weld_map_drawing_no
                .unwrap_or_default()
                .trim()
                .to_uppercase(),
            joint_no.unwrap_or_default().trim().to_uppercase(),
            method.unwrap_or_default().trim(),
            request_date.format("%Y-%m-%d")
        )
    }

    pub fn validate_request(input: Option<&InspectionRequestInput>) -> BTreeMap<String, String> {
        let mut errors = BTreeMap::new();
        let Some(input) = input else {
            errors.insert("body".into(), "An inspection request is required.".into());
            return errors;
        };

        Self::identity(
            input.weld_map_drawing_no.as_deref(),
            input.joint_no.as_deref(),
            &mut errors,
        );
        if !InspectionMethods::is_known(input.method.as_deref()) {
            errors.insert("method".into(), "Method is invalid.".into());
        }
        if input.request_date.is_none() {
            errors.insert("requestDate".into(), "Request date is required.".into());
        }
        Self::optional_text(
            input.request_no.as_deref(),
            "requestNo",
            Self::MAX_CODE_LENGTH,
            &mut errors,
        );
        Self::optional_text(
            input.inspector.as_deref(),
            "inspector",
            Self::MAX_NAME_LENGTH,
            &mut errors,
        );
        Self::coverage(input.coverage_percent, &mut errors);
        Self::notes(input.notes.as_deref(), &mut errors);
        errors
    }

    pub fn validate_result(input: Option<&InspectionResultInput>) -> BTreeMap<String, String> {
        let mut errors = BTreeMap::new();
        let Some(input) = input else {
            errors.insert("body".into(), "An inspection result is required.".into());
            return errors;
        };

        if matches!(input.inspection_id, Some(id) if id < 1) {
            errors.insert("inspectionId".into(), "Inspection is invalid.".into());
        }
        if input.inspection_date.is_none() {
            errors.insert(
                "inspectionDate".into(),
                "Inspection date is required.".into(),
            );
        }
        if !InspectionResults::is_known(input.result.as_deref()) {
            errors.insert("result".into(), "Result is invalid.".into());
        }
        Self::optional_text(
            input.report_no.as_deref(),
            "reportNo",
            Self::MAX_CODE_LENGTH,
            &mut errors,
        );
        Self::optional_text(
            input.acceptance_standard.as_deref(),
            "acceptanceStandard",
            Self::MAX_CODE_LENGTH,
            &mut errors,
        );
        Self::optional_text(
            input.acceptance_clause.as_deref(),
            "acceptanceClause",
            Self::MAX_CODE_LENGTH,
            &mut errors,
        );
        Self::optional_text(
            input.inspector.as_deref(),
            "inspector",
            Self::MAX_NAME_LENGTH,
            &mut errors,
        );
        Self::notes(input.notes.as_deref(), &mut errors);

        // Accept is the only result that signs evidence off, so it alone must
        // name the report, the code and the clause it accepted against. The
        // required-field insert runs after the length insert, so a value both
        // too long and absent... cannot happen at once, but a present-too-long
        // message is replaced by the message the caller actually needs — same
        // overwrite semantics as the .NET dictionary indexer.
        if input.result.as_deref() == Some(InspectionResults::ACCEPT) {
            if input
                .report_no
                .as_deref()
                .is_none_or(|value| value.trim().is_empty())
            {
                errors.insert("reportNo".into(), "Accept requires a report number.".into());
            }
            if input
                .acceptance_standard
                .as_deref()
                .is_none_or(|value| value.trim().is_empty())
            {
                errors.insert(
                    "acceptanceStandard".into(),
                    "Accept requires an acceptance code or standard.".into(),
                );
            }
            if input
                .acceptance_clause
                .as_deref()
                .is_none_or(|value| value.trim().is_empty())
            {
                errors.insert(
                    "acceptanceClause".into(),
                    "Accept requires an acceptance clause.".into(),
                );
            }
        }

        errors
    }

    pub fn validate_defect(input: Option<&InspectionDefectInput>) -> BTreeMap<String, String> {
        let mut errors = BTreeMap::new();
        let Some(input) = input else {
            errors.insert("body".into(), "An inspection defect is required.".into());
            return errors;
        };

        if matches!(input.inspection_id, Some(id) if id < 1) {
            errors.insert("inspectionId".into(), "Inspection is invalid.".into());
        }
        let defect_type = input.defect_type.as_deref().unwrap_or_default().trim();
        if defect_type.is_empty() {
            errors.insert("defectType".into(), "Defect type is required.".into());
        } else if defect_type.chars().count() > Self::MAX_CODE_LENGTH {
            errors.insert(
                "defectType".into(),
                format!(
                    "Defect type must be at most {} characters.",
                    Self::MAX_CODE_LENGTH
                ),
            );
        }
        let location = input.location.as_deref().unwrap_or_default().trim();
        if location.is_empty() {
            errors.insert("location".into(), "Defect location is required.".into());
        } else if location.chars().count() > Self::MAX_NAME_LENGTH {
            errors.insert(
                "location".into(),
                format!(
                    "Location must be at most {} characters.",
                    Self::MAX_NAME_LENGTH
                ),
            );
        }
        Self::measurement(input.size, "size", &mut errors);
        Self::measurement(input.length, "length", &mut errors);
        Self::optional_text(input.unit.as_deref(), "unit", 30, &mut errors);
        Self::notes(input.notes.as_deref(), &mut errors);
        errors
    }

    pub fn validate_repair(input: Option<&QcRepairInput>) -> BTreeMap<String, String> {
        let mut errors = BTreeMap::new();
        let Some(input) = input else {
            errors.insert("body".into(), "A repair is required.".into());
            return errors;
        };

        if matches!(input.inspection_id, Some(id) if id < 1) {
            errors.insert("inspectionId".into(), "Inspection is invalid.".into());
        }
        if input.repair_date.is_none() {
            errors.insert("repairDate".into(), "Repair date is required.".into());
        }
        if matches!(input.welder_id, Some(id) if id < 1) {
            errors.insert("welderId".into(), "Welder is invalid.".into());
        }
        if matches!(input.wps_revision_id, Some(id) if id < 1) {
            errors.insert("wpsRevisionId".into(), "WPS revision is invalid.".into());
        }
        if matches!(input.certificate_id, Some(id) if id < 1) {
            errors.insert("certificateId".into(), "Certificate is invalid.".into());
        }
        if !InspectionMethods::is_known(input.required_reexam_method.as_deref()) {
            errors.insert(
                "requiredReexamMethod".into(),
                "Required re-exam method is invalid.".into(),
            );
        }
        Self::notes(input.notes.as_deref(), &mut errors);

        errors
    }

    pub fn validate_hold(input: Option<&QcHoldInput>, release: bool) -> BTreeMap<String, String> {
        let mut errors = BTreeMap::new();
        let Some(input) = input else {
            errors.insert("body".into(), "A hold action is required.".into());
            return errors;
        };

        let target_type = input.target_type.as_deref();
        if !QcHoldTargets::is_known(target_type) && !release {
            errors.insert("targetType".into(), "Target type is invalid.".into());
        }
        if release {
            // A release only names the hold it closes; no reason is demanded
            // because the hold's own record already carries one.
            if matches!(input.hold_id, Some(id) if id < 1) {
                errors.insert("holdId".into(), "Hold is invalid.".into());
            }
        } else {
            let reason = input.reason.as_deref().unwrap_or_default().trim();
            if reason.is_empty() {
                errors.insert("reason".into(), "A hold reason is required.".into());
            } else if reason.chars().count() > Self::MAX_NOTES_LENGTH {
                errors.insert(
                    "reason".into(),
                    format!(
                        "Reason must be at most {} characters.",
                        Self::MAX_NOTES_LENGTH
                    ),
                );
            }

            if target_type == Some(QcHoldTargets::SPOOL) {
                Self::optional_text(
                    input.spool_code.as_deref(),
                    "spoolCode",
                    Self::MAX_IDENTITY_LENGTH,
                    &mut errors,
                );
                if input
                    .spool_code
                    .as_deref()
                    .unwrap_or_default()
                    .trim()
                    .is_empty()
                {
                    errors.insert("spoolCode".into(), "Spool code is required.".into());
                }
            } else if target_type == Some(QcHoldTargets::JOINT) {
                Self::identity(
                    input.weld_map_drawing_no.as_deref(),
                    input.joint_no.as_deref(),
                    &mut errors,
                );
            }
        }

        errors
    }

    /// Shape checks that compare dates. Existence and permission checks
    /// belong to the service, but chronology belongs to this pure rule.
    pub fn can_record_result(
        input: &InspectionResultInput,
        request_date: NaiveDate,
        result_already_exists: bool,
    ) -> Vec<String> {
        let mut errors = Vec::new();
        if result_already_exists {
            errors.push(
                "This inspection already has a result. Append a new inspection attempt instead."
                    .into(),
            );
        }
        if let Some(inspected) = input.inspection_date
            && inspected < request_date
        {
            errors.push("Inspection date cannot precede the request date.".into());
        }
        errors
    }

    pub fn can_create_repair(
        input: &QcRepairInput,
        result: &str,
        inspection_date: NaiveDate,
    ) -> Vec<String> {
        let mut errors = Vec::new();
        if result == InspectionResults::ACCEPT || result == InspectionResults::PENDING {
            errors.push(
                "A repair can only be created from a Reject, Repair, or Rework result.".into(),
            );
        }
        if let Some(repaired) = input.repair_date
            && repaired < inspection_date
        {
            errors.push("Repair date cannot precede the inspection date.".into());
        }
        errors
    }

    pub fn can_record_reexam(inspection_date: NaiveDate, repair_date: NaiveDate) -> Vec<String> {
        let mut errors = Vec::new();
        if inspection_date < repair_date {
            errors.push("Re-exam date cannot precede the repair date.".into());
        }
        errors
    }

    /// Derive QC completion without touching pipeline state. A requested
    /// method is complete only when a result-bearing attempt is Accept and
    /// every repair it caused has itself been accepted on re-exam. No required
    /// methods means Not Complete: an empty checklist is not evidence that
    /// nothing was required.
    pub fn summarize(evidence: Option<&JointQcEvidence>) -> JointQcSummary {
        let empty_inspections: [InspectionEvidenceInput; 0] = [];
        let empty_methods: [String; 0] = [];
        let inspections = evidence.map_or(&empty_inspections[..], |e| e.inspections.as_slice());
        let required_source =
            evidence.map_or(&empty_methods[..], |e| e.required_methods.as_slice());
        let holds = evidence.map_or(0, |e| e.open_hold_count).max(0);

        // Unknown required methods are dropped (the catalogue is code); the
        // first occurrence of each known method wins so duplicates cannot
        // double-count a method.
        let mut required: Vec<&str> = Vec::new();
        for method in required_source {
            if InspectionMethods::is_known(Some(method)) && !required.contains(&method.as_str()) {
                required.push(method.as_str());
            }
        }

        let mut methods = Vec::with_capacity(required.len());
        for method in &required {
            let rows: Vec<&InspectionEvidenceInput> = inspections
                .iter()
                .filter(|row| row.method == *method)
                .collect();
            let has_open_work = rows.iter().any(|row| {
                row.result == InspectionResults::PENDING
                    || row.open_repair_count > 0
                    || row.pending_reexam_count > 0
            });
            let accepted_count = rows
                .iter()
                .filter(|row| row.result == InspectionResults::ACCEPT)
                .count();
            let pending = rows
                .iter()
                .any(|row| row.result == InspectionResults::PENDING);
            // A failed attempt with a closed repair is history, not a second
            // unresolved failure. A closed repair only counts when this result
            // has a linked re-exam; an unrelated Accept cannot hide a new
            // Reject.
            let resolved_failure_count = rows
                .iter()
                .filter(|row| is_failure(&row.result) && row.closed_repair_count > 0)
                .count();
            let failure_count = rows.iter().filter(|row| is_failure(&row.result)).count();
            let has_unresolved_attempt = failure_count > resolved_failure_count;
            let complete = accepted_count > 0
                && !has_open_work
                && !has_unresolved_attempt
                && rows.iter().all(|row| row.inspection_count > 0);
            methods.push(QcMethodSummary {
                method: (*method).to_string(),
                required: true,
                complete,
                pending,
            });
        }

        let unresolved = inspections.iter().any(|row| {
            row.open_repair_count > 0
                || row.pending_reexam_count > 0
                || (is_failure(&row.result) && row.closed_repair_count == 0)
        });
        let has_hold = holds > 0;
        let lamination_missing = evidence
            .map(|e| e.lamination_required && !e.lamination_report_present)
            .unwrap_or(false);
        let complete = !required.is_empty()
            && methods.iter().all(|method| method.complete)
            && !unresolved
            && !has_hold
            && !lamination_missing;
        JointQcSummary {
            complete,
            has_unresolved_reject_or_repair: unresolved,
            has_hold,
            open_hold_count: holds,
            methods,
        }
    }

    // -----------------------------------------------------------------
    // internals
    // -----------------------------------------------------------------

    fn identity(drawing: Option<&str>, joint: Option<&str>, errors: &mut BTreeMap<String, String>) {
        let drawing_text = drawing.unwrap_or_default().trim();
        if drawing_text.is_empty() {
            errors.insert(
                "weldMapDrawingNo".into(),
                "Weld map drawing number is required.".into(),
            );
        } else if drawing_text.chars().count() > Self::MAX_IDENTITY_LENGTH {
            errors.insert(
                "weldMapDrawingNo".into(),
                format!(
                    "Weld map drawing number must be at most {} characters.",
                    Self::MAX_IDENTITY_LENGTH
                ),
            );
        }

        let joint_text = joint.unwrap_or_default().trim();
        if joint_text.is_empty() {
            errors.insert("jointNo".into(), "Joint number is required.".into());
        } else if joint_text.chars().count() > Self::MAX_JOINT_NO_LENGTH {
            errors.insert(
                "jointNo".into(),
                format!(
                    "Joint number must be at most {} characters.",
                    Self::MAX_JOINT_NO_LENGTH
                ),
            );
        }
    }

    fn coverage(coverage: Option<Decimal>, errors: &mut BTreeMap<String, String>) {
        if let Some(value) = coverage
            && (value < Decimal::ZERO || value > Decimal::new(100, 0))
        {
            errors.insert(
                "coveragePercent".into(),
                "Coverage must be between 0 and 100.".into(),
            );
        }
    }

    fn measurement(value: Option<Decimal>, field: &str, errors: &mut BTreeMap<String, String>) {
        if let Some(measurement) = value
            && (measurement < Decimal::ZERO || measurement > Self::MAX_MEASUREMENT)
        {
            errors.insert(
                field.to_string(),
                "Measurement must be a non-negative number within the supported range.".into(),
            );
        }
    }

    fn optional_text(
        value: Option<&str>,
        field: &str,
        max: usize,
        errors: &mut BTreeMap<String, String>,
    ) {
        // An empty (or whitespace-only) string is "absent", not "too long" —
        // only a value that still exceeds the cap after trimming is an error.
        if let Some(text) = value
            && !text.is_empty()
            && text.trim().chars().count() > max
        {
            errors.insert(
                field.to_string(),
                format!("{field} must be at most {max} characters."),
            );
        }
    }

    fn notes(notes: Option<&str>, errors: &mut BTreeMap<String, String>) {
        Self::optional_text(notes, "notes", Self::MAX_NOTES_LENGTH, errors);
    }
}

/// Reject / Repair / Rework are the three results that mean work is owed.
/// Accept and Pending are not failures, whatever else they are.
fn is_failure(result: &str) -> bool {
    result == InspectionResults::REJECT
        || result == InspectionResults::REPAIR
        || result == InspectionResults::REWORK
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(year: i32, month: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(year, month, day).expect("valid calendar day")
    }

    fn evidence_row(method: &str, result: &str) -> InspectionEvidenceInput {
        InspectionEvidenceInput {
            method: method.to_string(),
            result: result.to_string(),
            inspection_count: 1,
            open_repair_count: 0,
            pending_reexam_count: 0,
            closed_repair_count: 0,
        }
    }

    fn result_input(
        inspection_date: NaiveDate,
        report_no: Option<&str>,
        acceptance_standard: Option<&str>,
        acceptance_clause: Option<&str>,
        result: Option<&str>,
    ) -> InspectionResultInput {
        InspectionResultInput {
            inspection_id: Some(1),
            inspection_date: Some(inspection_date),
            report_no: report_no.map(str::to_string),
            acceptance_standard: acceptance_standard.map(str::to_string),
            acceptance_clause: acceptance_clause.map(str::to_string),
            result: result.map(str::to_string),
            inspector: Some("QC".to_string()),
            notes: None,
        }
    }

    #[test]
    fn max_measurement_assembles_to_the_dotnet_boundary() {
        // Guards the hand-derived from_parts 32-bit chunks against the plain
        // decimal the .NET constant spells: 999999999999999.999.
        assert_eq!(
            InspectionLifecycleRules::MAX_MEASUREMENT,
            Decimal::new(999_999_999_999_999_999i64, 3)
        );
    }

    #[test]
    fn accept_requires_report_number_standard_and_clause() {
        let result = InspectionLifecycleRules::validate_result(Some(&result_input(
            date(2026, 11, 24),
            Some(" "),
            Some("AWS D1.1"),
            Some("6.9"),
            Some(InspectionResults::ACCEPT),
        )));

        assert!(result.contains_key("reportNo"));
    }

    #[test]
    fn accept_with_all_evidence_is_valid() {
        let result = InspectionLifecycleRules::validate_result(Some(&result_input(
            date(2026, 11, 24),
            Some("VT-100"),
            Some("AWS D1.1"),
            Some("6.9"),
            Some(InspectionResults::ACCEPT),
        )));

        assert!(result.is_empty());
    }

    #[test]
    fn no_negative_or_pending_result_can_close_a_joint() {
        for value in [
            InspectionResults::REJECT,
            InspectionResults::REPAIR,
            InspectionResults::REWORK,
            InspectionResults::PENDING,
        ] {
            assert!(!InspectionResults::closes_joint(Some(value)));
            let summary = InspectionLifecycleRules::summarize(Some(&JointQcEvidence {
                inspections: vec![evidence_row(InspectionMethods::RT, value)],
                required_methods: vec![InspectionMethods::RT.to_string()],
                open_hold_count: 0,
                ..JointQcEvidence::default()
            }));
            assert!(!summary.complete, "{value} must not complete the joint");
            assert!(
                summary.has_unresolved_reject_or_repair || value == InspectionResults::PENDING,
                "{value} must leave work open or be pending"
            );
        }
    }

    #[test]
    fn a_required_lamination_without_its_report_document_is_not_complete() {
        // LAM is a UT lamination check: the accepted UT is the examination and
        // the Lamination report document is the deliverable. Either one alone
        // must not let a joint look complete.
        let evidence = |report_present: bool| JointQcEvidence {
            inspections: vec![evidence_row(
                InspectionMethods::UT,
                InspectionResults::ACCEPT,
            )],
            required_methods: vec![InspectionMethods::UT.to_string()],
            open_hold_count: 0,
            lamination_required: true,
            lamination_report_present: report_present,
        };
        assert!(!InspectionLifecycleRules::summarize(Some(&evidence(false))).complete);
        assert!(InspectionLifecycleRules::summarize(Some(&evidence(true))).complete);
        // A joint that does not require LAM is untouched by the rule.
        let unaffected = JointQcEvidence {
            lamination_required: false,
            ..evidence(false)
        };
        assert!(InspectionLifecycleRules::summarize(Some(&unaffected)).complete);
    }

    #[test]
    fn accept_and_pending_results_cannot_open_a_repair() {
        for value in [InspectionResults::ACCEPT, InspectionResults::PENDING] {
            let input = QcRepairInput {
                inspection_id: Some(1),
                repair_date: Some(date(2026, 11, 25)),
                welder_id: Some(1),
                wps_revision_id: Some(1),
                certificate_id: Some(1),
                required_reexam_method: Some(InspectionMethods::RT.to_string()),
                notes: None,
            };
            let rules =
                InspectionLifecycleRules::can_create_repair(&input, value, date(2026, 11, 24));

            assert!(
                rules
                    .iter()
                    .any(|e| e.contains("Reject, Repair, or Rework")),
                "{value} must not open a repair"
            );
        }
    }

    #[test]
    fn failed_results_can_open_a_repair() {
        for value in [
            InspectionResults::REJECT,
            InspectionResults::REPAIR,
            InspectionResults::REWORK,
        ] {
            let input = QcRepairInput {
                inspection_id: Some(1),
                repair_date: Some(date(2026, 11, 25)),
                welder_id: Some(1),
                wps_revision_id: Some(1),
                certificate_id: Some(1),
                required_reexam_method: Some(InspectionMethods::RT.to_string()),
                notes: None,
            };

            assert!(
                InspectionLifecycleRules::can_create_repair(&input, value, date(2026, 11, 24))
                    .is_empty()
            );
        }
    }

    #[test]
    fn repair_and_reexam_dates_cannot_precede_the_source_facts() {
        let repair_rules = InspectionLifecycleRules::can_create_repair(
            &QcRepairInput {
                inspection_id: Some(1),
                repair_date: Some(date(2026, 11, 22)),
                welder_id: None,
                wps_revision_id: None,
                certificate_id: None,
                required_reexam_method: Some(InspectionMethods::RT.to_string()),
                notes: None,
            },
            InspectionResults::REJECT,
            date(2026, 11, 24),
        );
        assert!(repair_rules.iter().any(|e| e.contains("Repair date")));

        let reexam_rules =
            InspectionLifecycleRules::can_record_reexam(date(2026, 11, 23), date(2026, 11, 24));
        assert!(reexam_rules.iter().any(|e| e.contains("Re-exam date")));
    }

    #[test]
    fn one_result_per_attempt_and_no_inspection_before_request() {
        let rules = InspectionLifecycleRules::can_record_result(
            &result_input(
                date(2026, 11, 23),
                None,
                None,
                None,
                Some(InspectionResults::PENDING),
            ),
            date(2026, 11, 24),
            true,
        );

        assert!(rules.iter().any(|e| e.contains("already has a result")));
        assert!(rules.iter().any(|e| e.contains("precede")));
    }

    #[test]
    fn an_empty_required_method_list_is_not_completion() {
        let summary = InspectionLifecycleRules::summarize(Some(&JointQcEvidence {
            inspections: vec![],
            required_methods: vec![],
            open_hold_count: 0,
            ..JointQcEvidence::default()
        }));
        assert!(!summary.complete);
        assert!(summary.methods.is_empty());
    }

    #[test]
    fn all_required_methods_must_accept_without_repairs_or_holds() {
        let summary = InspectionLifecycleRules::summarize(Some(&JointQcEvidence {
            inspections: vec![evidence_row(
                InspectionMethods::RT,
                InspectionResults::ACCEPT,
            )],
            required_methods: vec![
                InspectionMethods::RT.to_string(),
                InspectionMethods::UT.to_string(),
            ],
            open_hold_count: 0,
            ..JointQcEvidence::default()
        }));
        assert!(!summary.complete);
        let method = |name: &str| {
            summary
                .methods
                .iter()
                .find(|m| m.method == name)
                .expect("required method in summary")
                .complete
        };
        assert!(method(InspectionMethods::RT));
        assert!(!method(InspectionMethods::UT));

        let blocked = InspectionLifecycleRules::summarize(Some(&JointQcEvidence {
            inspections: vec![evidence_row(
                InspectionMethods::RT,
                InspectionResults::ACCEPT,
            )],
            required_methods: vec![InspectionMethods::RT.to_string()],
            open_hold_count: 1,
            ..JointQcEvidence::default()
        }));
        assert!(!blocked.complete);
        assert!(blocked.has_hold);
    }

    #[test]
    fn an_open_repair_blocks_completion_until_its_reexam_accepts() {
        let before = InspectionLifecycleRules::summarize(Some(&JointQcEvidence {
            inspections: vec![InspectionEvidenceInput {
                inspection_count: 2,
                open_repair_count: 1,
                pending_reexam_count: 1,
                ..evidence_row(InspectionMethods::RT, InspectionResults::ACCEPT)
            }],
            required_methods: vec![InspectionMethods::RT.to_string()],
            open_hold_count: 0,
            ..JointQcEvidence::default()
        }));
        assert!(!before.complete);

        let after = InspectionLifecycleRules::summarize(Some(&JointQcEvidence {
            inspections: vec![InspectionEvidenceInput {
                inspection_count: 3,
                closed_repair_count: 1,
                ..evidence_row(InspectionMethods::RT, InspectionResults::ACCEPT)
            }],
            required_methods: vec![InspectionMethods::RT.to_string()],
            open_hold_count: 0,
            ..JointQcEvidence::default()
        }));
        assert!(after.complete);
        assert!(!after.has_unresolved_reject_or_repair);
    }

    #[test]
    fn a_closed_repair_loop_completes_but_a_new_unrepaired_failure_does_not() {
        let closed = InspectionLifecycleRules::summarize(Some(&JointQcEvidence {
            inspections: vec![
                InspectionEvidenceInput {
                    closed_repair_count: 1,
                    ..evidence_row(InspectionMethods::RT, InspectionResults::REJECT)
                },
                evidence_row(InspectionMethods::RT, InspectionResults::ACCEPT),
            ],
            required_methods: vec![InspectionMethods::RT.to_string()],
            open_hold_count: 0,
            ..JointQcEvidence::default()
        }));
        assert!(closed.complete);
        assert!(!closed.has_unresolved_reject_or_repair);

        let reopened = InspectionLifecycleRules::summarize(Some(&JointQcEvidence {
            inspections: vec![
                evidence_row(InspectionMethods::RT, InspectionResults::ACCEPT),
                evidence_row(InspectionMethods::RT, InspectionResults::REJECT),
            ],
            required_methods: vec![InspectionMethods::RT.to_string()],
            open_hold_count: 0,
            ..JointQcEvidence::default()
        }));
        assert!(!reopened.complete);
        assert!(!reopened.methods[0].complete);
        assert!(reopened.has_unresolved_reject_or_repair);
    }

    #[test]
    fn hold_targets_are_explicit_and_release_does_not_need_a_reason() {
        let set = InspectionLifecycleRules::validate_hold(
            Some(&QcHoldInput {
                target_type: Some(QcHoldTargets::SPOOL.to_string()),
                spool_code: Some("SP-1".to_string()),
                weld_map_drawing_no: None,
                joint_no: None,
                hold_id: None,
                reason: Some("Waiting for NCR".to_string()),
            }),
            false,
        );
        assert!(set.is_empty());

        let release = InspectionLifecycleRules::validate_hold(
            Some(&QcHoldInput {
                target_type: None,
                spool_code: None,
                weld_map_drawing_no: None,
                joint_no: None,
                hold_id: Some(9),
                reason: None,
            }),
            true,
        );
        assert!(release.is_empty());
    }

    #[test]
    fn report_keys_fold_case_and_padding() {
        assert_eq!(
            InspectionLifecycleRules::normalize_report_no(Some("  RT-1  ")),
            Some("RT-1")
        );
        assert_eq!(
            InspectionLifecycleRules::normalize_report_no(Some("   ")),
            None
        );
        assert_eq!(InspectionLifecycleRules::normalize_report_no(None), None);

        assert_eq!(InspectionLifecycleRules::report_key(Some(" rt-1 ")), "rt-1");
        assert_eq!(InspectionLifecycleRules::report_key(Some("RT-1")), "rt-1");
        assert_eq!(InspectionLifecycleRules::report_key(None), "");

        assert_eq!(
            InspectionLifecycleRules::attempt_key(
                Some(" wm-1 "),
                Some(" j-1 "),
                Some(" RT "),
                date(2026, 11, 24)
            ),
            "WM-1/J-1/RT/2026-11-24"
        );
    }

    #[test]
    fn validate_request_reports_each_bad_field() {
        let errors = InspectionLifecycleRules::validate_request(Some(&InspectionRequestInput {
            weld_map_drawing_no: Some(" ".to_string()),
            joint_no: None,
            method: Some("XYZ".to_string()),
            request_date: None,
            request_no: Some("x".repeat(121)),
            inspector: Some("i".repeat(201)),
            coverage_percent: Some(Decimal::new(101, 0)),
            notes: Some("n".repeat(2001)),
        }));
        for key in [
            "weldMapDrawingNo",
            "jointNo",
            "method",
            "requestDate",
            "requestNo",
            "inspector",
            "coveragePercent",
            "notes",
        ] {
            assert!(errors.contains_key(key), "missing error key {key}");
        }
        assert_eq!(
            errors["coveragePercent"],
            "Coverage must be between 0 and 100."
        );
        assert_eq!(
            errors["requestNo"],
            "requestNo must be at most 120 characters."
        );

        let ok = InspectionLifecycleRules::validate_request(Some(&InspectionRequestInput {
            weld_map_drawing_no: Some("WM-1".to_string()),
            joint_no: Some("J-1".to_string()),
            method: Some(InspectionMethods::RT.to_string()),
            request_date: Some(date(2026, 11, 24)),
            request_no: None,
            inspector: None,
            coverage_percent: Some(Decimal::new(50, 0)),
            notes: None,
        }));
        assert!(ok.is_empty());
    }

    #[test]
    fn coverage_bounds_are_inclusive() {
        for edge in [Decimal::ZERO, Decimal::new(100, 0)] {
            let errors =
                InspectionLifecycleRules::validate_request(Some(&InspectionRequestInput {
                    weld_map_drawing_no: Some("WM-1".to_string()),
                    joint_no: Some("J-1".to_string()),
                    method: Some(InspectionMethods::RT.to_string()),
                    request_date: Some(date(2026, 11, 24)),
                    request_no: None,
                    inspector: None,
                    coverage_percent: Some(edge),
                    notes: None,
                }));
            assert!(errors.is_empty(), "coverage {edge} must be accepted");
        }
    }

    #[test]
    fn validate_defect_requires_type_location_and_bounded_measurements() {
        let errors = InspectionLifecycleRules::validate_defect(Some(&InspectionDefectInput {
            inspection_id: Some(0),
            defect_type: None,
            location: Some("   ".to_string()),
            size: Some(Decimal::new(-1, 0)),
            length: Some(Decimal::new(1_000_000_000_000_000_000i64, 3)),
            unit: Some("u".repeat(31)),
            notes: None,
        }));
        for key in [
            "inspectionId",
            "defectType",
            "location",
            "size",
            "length",
            "unit",
        ] {
            assert!(errors.contains_key(key), "missing error key {key}");
        }
        assert_eq!(
            errors["length"],
            "Measurement must be a non-negative number within the supported range."
        );
        assert_eq!(errors["unit"], "unit must be at most 30 characters.");

        // Exactly at the supported maximum is fine; the .NET port shares the
        // same 96-bit decimal boundary.
        let edge = InspectionLifecycleRules::validate_defect(Some(&InspectionDefectInput {
            inspection_id: Some(1),
            defect_type: Some("Porosity".to_string()),
            location: Some("Root".to_string()),
            size: Some(InspectionLifecycleRules::MAX_MEASUREMENT),
            length: Some(InspectionLifecycleRules::MAX_MEASUREMENT),
            unit: Some("mm".to_string()),
            notes: None,
        }));
        assert!(edge.is_empty());
    }

    #[test]
    fn validate_repair_requires_date_known_method_and_positive_refs() {
        let errors = InspectionLifecycleRules::validate_repair(Some(&QcRepairInput {
            inspection_id: Some(0),
            repair_date: None,
            welder_id: Some(0),
            wps_revision_id: Some(0),
            certificate_id: Some(0),
            required_reexam_method: Some("Magic".to_string()),
            notes: None,
        }));
        for key in [
            "inspectionId",
            "repairDate",
            "welderId",
            "wpsRevisionId",
            "certificateId",
            "requiredReexamMethod",
        ] {
            assert!(errors.contains_key(key), "missing error key {key}");
        }

        let ok = InspectionLifecycleRules::validate_repair(Some(&QcRepairInput {
            inspection_id: Some(1),
            repair_date: Some(date(2026, 11, 25)),
            welder_id: Some(1),
            wps_revision_id: Some(1),
            certificate_id: Some(1),
            required_reexam_method: Some(InspectionMethods::RT.to_string()),
            notes: None,
        }));
        assert!(ok.is_empty());
    }

    #[test]
    fn validate_hold_joint_target_requires_identity_and_set_demands_reason() {
        let ok = InspectionLifecycleRules::validate_hold(
            Some(&QcHoldInput {
                target_type: Some(QcHoldTargets::JOINT.to_string()),
                spool_code: None,
                weld_map_drawing_no: Some("WM-1".to_string()),
                joint_no: Some("J-1".to_string()),
                hold_id: None,
                reason: Some("Welding stopped".to_string()),
            }),
            false,
        );
        assert!(ok.is_empty());

        // An unknown target only earns the targetType and reason refusals: the
        // identity checks belong to the Joint branch alone (.NET skips them
        // the same way).
        let errors = InspectionLifecycleRules::validate_hold(
            Some(&QcHoldInput {
                target_type: Some("Other".to_string()),
                spool_code: None,
                weld_map_drawing_no: None,
                joint_no: None,
                hold_id: None,
                reason: None,
            }),
            false,
        );
        for key in ["targetType", "reason"] {
            assert!(errors.contains_key(key), "missing error key {key}");
        }
        assert!(!errors.contains_key("jointNo"));

        // A Joint hold reuses the full identity check.
        let joint_errors = InspectionLifecycleRules::validate_hold(
            Some(&QcHoldInput {
                target_type: Some(QcHoldTargets::JOINT.to_string()),
                spool_code: None,
                weld_map_drawing_no: Some("WM-1".to_string()),
                joint_no: Some(" ".to_string()),
                hold_id: None,
                reason: Some("Welding stopped".to_string()),
            }),
            false,
        );
        assert!(joint_errors.contains_key("jointNo"));
        assert!(!joint_errors.contains_key("weldMapDrawingNo"));

        let spool = InspectionLifecycleRules::validate_hold(
            Some(&QcHoldInput {
                target_type: Some(QcHoldTargets::SPOOL.to_string()),
                spool_code: None,
                weld_map_drawing_no: None,
                joint_no: None,
                hold_id: None,
                reason: Some("Waiting for NCR".to_string()),
            }),
            false,
        );
        assert!(spool.contains_key("spoolCode"));

        let release = InspectionLifecycleRules::validate_hold(
            Some(&QcHoldInput {
                target_type: None,
                spool_code: None,
                weld_map_drawing_no: None,
                joint_no: None,
                hold_id: Some(0),
                reason: None,
            }),
            true,
        );
        assert!(release.contains_key("holdId"));
        assert!(!release.contains_key("targetType"));
    }

    #[test]
    fn null_inputs_report_a_body_error() {
        assert!(InspectionLifecycleRules::validate_request(None).contains_key("body"));
        assert!(InspectionLifecycleRules::validate_result(None).contains_key("body"));
        assert!(InspectionLifecycleRules::validate_defect(None).contains_key("body"));
        assert!(InspectionLifecycleRules::validate_repair(None).contains_key("body"));
        assert!(InspectionLifecycleRules::validate_hold(None, false).contains_key("body"));
        assert!(InspectionLifecycleRules::validate_hold(None, true).contains_key("body"));
        assert!(!InspectionLifecycleRules::summarize(None).complete);
    }

    #[test]
    fn catalogues_match_the_dotnet_vocabularies() {
        assert_eq!(
            InspectionMethods::ALL,
            [
                "FitUp", "VT", "RT", "UT", "MT", "PT", "PMI", "PWHT", "PAUT", "MTAG"
            ]
        );
        assert!(InspectionMethods::is_known(Some("RT")));
        assert!(!InspectionMethods::is_known(Some("rt")));
        assert!(!InspectionMethods::is_known(None));
        assert!(InspectionMethods::is_ndt(InspectionMethods::PMI));
        assert!(InspectionMethods::is_ndt(InspectionMethods::MTAG));
        assert!(!InspectionMethods::is_ndt(InspectionMethods::FIT_UP));
        assert!(!InspectionMethods::is_ndt(InspectionMethods::PWHT));
        assert_eq!(
            InspectionMethods::pipeline_stage(InspectionMethods::VT),
            Some("Visual")
        );
        assert_eq!(
            InspectionMethods::pipeline_stage(InspectionMethods::FIT_UP),
            Some("FitUp")
        );
        assert_eq!(
            InspectionMethods::pipeline_stage(InspectionMethods::RT),
            Some("NDT")
        );
        assert_eq!(
            InspectionMethods::pipeline_stage(InspectionMethods::PWHT),
            None
        );
        assert_eq!(
            InspectionMethods::pipeline_stage(InspectionMethods::MTAG),
            Some("NDT")
        );

        assert_eq!(
            InspectionResults::ALL,
            ["Pending", "Accept", "Reject", "Repair", "Rework"]
        );
        assert!(InspectionResults::closes_joint(Some(
            InspectionResults::ACCEPT
        )));
        assert!(!InspectionResults::closes_joint(None));

        assert_eq!(QcHoldTargets::ALL, ["Spool", "Joint"]);
        assert!(QcHoldTargets::is_known(Some(QcHoldTargets::SPOOL)));
        assert!(!QcHoldTargets::is_known(Some("spool")));
    }
}
