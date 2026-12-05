//! Pure QC (quality control) business rules — the Rust port of
//! `WMS.Domain.Quality` (Milestone 3).
//!
//! The module mirrors the .NET static classes one-to-one: same catalogue
//! strings, same limits, same error keys, same messages — a write the Rust
//! server refuses is one the .NET server refuses too, and a summary the Rust
//! server derives matches the .NET one.
//!
//! Everything here is a pure function: no IO, no implicit clock. Callers pass
//! dates (`chrono::NaiveDate` = .NET `DateOnly`) and measurements
//! (`rust_decimal::Decimal` = .NET `decimal`) explicitly. `QcImportParser`
//! (Excel IO) is intentionally not ported — file parsing stays a service
//! concern.
//!
//! Error dictionaries use the client's camelCase field names as keys and come
//! back as `BTreeMap<String, String>` so repeated calls observe one
//! deterministic order (the .NET `Dictionary` relies on insertion order, which
//! the wire never promised; consumers read keys, not positions).

pub mod data_control;
pub mod job_approval;
pub mod lifecycle;
pub mod qualification;
pub mod quality_rules;

pub use data_control::{
    CompletionInput, DataControlStatus, EditStamp, MethodVerdict, NdtRequirement,
    NormalizedRequirement, completion_and_issues, error_summary, inspection_method, last_edit,
    ndt_technician, normalize_requirement, required_methods,
};
pub use job_approval::{
    JobApprovalDecision, JobApprovalInput, JobApprovalRules, JobApprovalSnapshotJoint,
    JobApprovalTargetInput,
};
pub use lifecycle::{
    InspectionDefectInput, InspectionEvidenceInput, InspectionLifecycleRules, InspectionMethods,
    InspectionRequestInput, InspectionResultInput, InspectionResults, JointQcEvidence,
    JointQcSummary, QcHoldInput, QcHoldTargets, QcMethodSummary, QcRepairInput,
};
pub use qualification::{
    QualificationDecision, QualificationGate, QualificationJobInput, QualificationRangeInput,
    QualificationRangeRules,
};
pub use quality_rules::{QualityEventInput, QualityMetrics, QualityRules};
