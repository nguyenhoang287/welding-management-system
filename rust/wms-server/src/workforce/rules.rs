use super::*;

// -------------------------------------------------------------- pure-rule port
//
// These private adapters preserve the canonical .NET workforce rules until their
// public signatures are added to wms-contract/wms-core. They accept typed dates
// and produce typed results; SQL only fetches evidence. Once the shared module is
// extended, these bodies become one-line calls and the parity tests stay unchanged.

#[derive(Debug, Clone)]
pub(super) struct EmploymentPeriod {
    pub(super) id: Option<i64>,
    pub(super) welder_id: Option<i64>,
    pub(super) start: Option<NaiveDate>,
    pub(super) end: Option<NaiveDate>,
    pub(super) status: Option<String>,
    pub(super) employment_type: Option<String>,
    pub(super) role: Option<String>,
    pub(super) grade: Option<String>,
    pub(super) notes: Option<String>,
}

impl EmploymentPeriod {
    pub(super) fn from_row(row: &EmploymentRow) -> Self {
        Self {
            id: Some(row.id),
            welder_id: Some(row.welder_id),
            start: Some(row.start_date),
            end: row.end_date,
            status: Some(row.status.clone()),
            employment_type: Some(row.employment_type.clone()),
            role: row.role.clone(),
            grade: row.grade.clone(),
            notes: row.notes.clone(),
        }
    }

    fn readable(&self) -> bool {
        self.start.is_some()
            && self
                .end
                .is_none_or(|end| self.start.is_some_and(|start| end >= start))
    }

    fn covers(&self, day: NaiveDate) -> bool {
        self.start.is_some_and(|start| start <= day) && self.end.is_none_or(|end| day <= end)
    }
}

#[derive(Debug, Clone)]
pub struct AvailabilityBlockRuleInput {
    pub start: Option<NaiveDate>,
    pub end: Option<NaiveDate>,
    pub status: Option<String>,
    pub kind: String,
    pub reason: String,
}

impl AvailabilityBlockRuleInput {
    fn readable(&self) -> bool {
        self.start.is_some()
            && self
                .end
                .is_none_or(|end| self.start.is_some_and(|start| end >= start))
    }
}

pub(super) fn overlaps(
    left_start: Option<NaiveDate>,
    left_end: Option<NaiveDate>,
    right_start: Option<NaiveDate>,
    right_end: Option<NaiveDate>,
) -> bool {
    let (Some(left_start), Some(right_start)) = (left_start, right_start) else {
        return false;
    };
    left_start <= right_end.unwrap_or(NaiveDate::MAX)
        && right_start <= left_end.unwrap_or(NaiveDate::MAX)
}

pub(super) fn text_check(
    errors: &mut Vec<String>,
    value: Option<&str>,
    label: &str,
    max_chars: usize,
    required: bool,
) {
    let Some(value) = value else {
        if required {
            errors.push(format!("{label} is required."));
        }
        return;
    };
    let trimmed = value.trim();
    if required && trimmed.is_empty() {
        errors.push(format!("{label} is required."));
        return;
    }
    if trimmed.chars().count() > max_chars {
        errors.push(format!(
            "{label} must be {} characters or fewer.",
            if max_chars == 2000 {
                "2,000".to_string()
            } else {
                max_chars.to_string()
            }
        ));
    }
}

pub(super) fn validate_employment(period: &EmploymentPeriod) -> Vec<String> {
    let mut errors = Vec::new();
    if period.welder_id.is_some_and(|id| id <= 0) {
        errors.push("Welder must be a positive integer.".into());
    }
    let Some(start) = period.start else {
        errors.push("Start date is required.".into());
        return errors;
    };
    if period.end.is_some_and(|end| end < start) {
        errors.push("End date must be on or after start date.".into());
    }
    if period
        .status
        .as_deref()
        .is_some_and(|status| !matches!(status, "Active" | "Ended"))
    {
        errors.push("Employment status must be Active or Ended.".into());
    }
    if period
        .employment_type
        .as_deref()
        .is_some_and(|kind| !matches!(kind, "Employee" | "Subcontractor" | "Unspecified"))
    {
        errors.push("Employment type must be Employee, Subcontractor or Unspecified.".into());
    }
    text_check(&mut errors, period.role.as_deref(), "Role", 120, false);
    text_check(&mut errors, period.grade.as_deref(), "Grade", 80, false);
    text_check(&mut errors, period.notes.as_deref(), "Notes", 2000, false);
    errors
}

pub(super) fn validate_employment_timeline(periods: &[EmploymentPeriod]) -> Vec<String> {
    let mut errors = Vec::new();
    for (index, period) in periods.iter().enumerate() {
        errors.extend(
            validate_employment(period)
                .into_iter()
                .map(|error| format!("Employment {}: {error}", index + 1)),
        );
    }
    let mut indexed: Vec<_> = periods.iter().enumerate().collect();
    indexed.sort_by_key(|(_, period)| (period.start, period.id.unwrap_or(0)));
    for left in 0..indexed.len() {
        for right in (left + 1)..indexed.len() {
            let (left_index, left_period) = indexed[left];
            let (right_index, right_period) = indexed[right];
            if overlaps(
                left_period.start,
                left_period.end,
                right_period.start,
                right_period.end,
            ) {
                errors.push(format!(
                    "Employment periods {} and {} overlap.",
                    left_index + 1,
                    right_index + 1
                ));
            }
        }
    }
    if periods.iter().filter(|period| period.end.is_none()).count() > 1 {
        errors.push("Only one employment period may be open-ended.".into());
    }
    errors
        .into_iter()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

pub(super) fn validate_availability(block: &AvailabilityBlockRuleInput) -> Vec<String> {
    let mut errors = Vec::new();
    let Some(start) = block.start else {
        errors.push("Start date must be a valid date in YYYY-MM-DD format.".into());
        return errors;
    };
    if block.end.is_some_and(|end| end < start) {
        errors.push("End date must be on or after start date.".into());
    }
    if block
        .status
        .as_deref()
        .is_some_and(|status| !matches!(status, "On Leave" | "Unavailable"))
    {
        errors.push("Availability status must be On Leave or Unavailable.".into());
    }
    if !matches!(block.kind.as_str(), "Unavailable" | "Warning") {
        errors.push("Availability kind must be Unavailable or Warning.".into());
    }
    text_check(&mut errors, Some(&block.reason), "Reason", 500, true);
    errors
}

pub(super) fn resolve_availability(
    blocks: &[AvailabilityBlockRuleInput],
    on: NaiveDate,
) -> (String, Vec<String>) {
    let touching: Vec<_> = blocks
        .iter()
        .filter(|block| overlaps(block.start, block.end, Some(on), Some(on)))
        .collect();
    let unavailable: Vec<_> = touching
        .iter()
        .copied()
        .filter(|block| {
            block.kind == "Unavailable"
                || matches!(block.status.as_deref(), Some("On Leave" | "Unavailable"))
        })
        .collect();
    let has_unavailable = !unavailable.is_empty();
    let has_touching = !touching.is_empty();
    let relevant = if has_unavailable {
        unavailable
    } else {
        touching
            .into_iter()
            .filter(|block| block.kind == "Warning")
            .collect::<Vec<_>>()
    };
    let status = if has_unavailable {
        "Unavailable"
    } else if has_touching {
        "Warning"
    } else {
        "Available"
    };
    let reasons = relevant
        .iter()
        .map(|block| block.reason.trim())
        .filter(|reason| !reason.is_empty())
        .map(str::to_string)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    (status.to_string(), reasons)
}

pub(super) fn validate_training(
    welder_id: i64,
    training_type: Option<&str>,
    provider: Option<&str>,
    completed: Option<NaiveDate>,
    valid_until: Option<NaiveDate>,
    certificate_ref: Option<&str>,
    notes: Option<&str>,
) -> Vec<String> {
    let mut errors = Vec::new();
    if welder_id <= 0 {
        errors.push("Welder id is required.".into());
    }
    text_check(&mut errors, training_type, "Training type", 200, true);
    text_check(&mut errors, provider, "Provider", 200, false);
    text_check(
        &mut errors,
        certificate_ref,
        "Certificate reference",
        200,
        false,
    );
    text_check(&mut errors, notes, "Notes", 2000, false);
    let Some(completed) = completed else {
        errors.push("Completed date must be a valid date in YYYY-MM-DD format.".into());
        return errors;
    };
    if valid_until.is_some_and(|until| until < completed) {
        errors.push("Valid until must be on or after completed date.".into());
    }
    errors
}

pub(super) fn training_status(valid_until: Option<NaiveDate>, today: NaiveDate) -> String {
    let Some(until) = valid_until else {
        return "No Expiry".into();
    };
    let days = (until - today).num_days();
    if days < 0 {
        "Expired"
    } else if days <= 30 {
        "Expiring Soon"
    } else {
        "Current"
    }
    .into()
}

pub(super) fn assess_readiness(
    on: NaiveDate,
    welder_status: &str,
    periods: &[EmploymentPeriod],
    blocks: &[AvailabilityBlockRuleInput],
    certificates: &[String],
    require_qualification: bool,
) -> (String, Vec<String>, Vec<String>) {
    let mut reasons = Vec::new();
    let mut warnings = Vec::new();
    match welder_status {
        "Blacklist" => reasons.push("The welder is blacklisted.".into()),
        "Inactive" => reasons.push("The welder profile is inactive.".into()),
        _ => {}
    }

    // .NET treats an empty repository result as "the employment dimension was
    // not supplied", not as proof that the welder has no employment. A period
    // list that exists but has readable rows covering no day is a real refusal.
    if !periods.is_empty() {
        let unreadable = periods.iter().filter(|period| !period.readable()).count();
        if unreadable > 0 {
            warnings.push(unreadable_note(unreadable, "employment period"));
        }
        let usable: Vec<_> = periods.iter().filter(|period| period.readable()).collect();
        if !usable.is_empty() && !usable.iter().any(|period| period.covers(on)) {
            reasons.push("No employment period covers the requested date.".into());
        }
    }

    let unreadable_blocks = blocks.iter().filter(|block| !block.readable()).count();
    if unreadable_blocks > 0 {
        warnings.push(unreadable_note(unreadable_blocks, "availability block"));
    }
    let usable_blocks: Vec<_> = blocks
        .iter()
        .filter(|block| block.readable())
        .cloned()
        .collect();
    let (availability, availability_reasons) = resolve_availability(&usable_blocks, on);
    if availability == "Unavailable" {
        reasons.extend(
            availability_reasons
                .into_iter()
                .map(|reason| format!("Unavailable: {reason}")),
        );
    } else if availability == "Warning" {
        warnings.extend(
            availability_reasons
                .into_iter()
                .map(|reason| format!("Availability warning: {reason}")),
        );
    }

    if require_qualification {
        let usable: Vec<_> = certificates
            .iter()
            .filter(|status| matches!(status.as_str(), "Active" | "Expiring Soon"))
            .collect();
        if usable.is_empty() {
            reasons.push("No active qualification is available.".into());
        }
        if usable
            .iter()
            .any(|status| status.as_str() == "Expiring Soon")
        {
            warnings.push("A qualification is expiring soon.".into());
        }
        if certificates.iter().any(|status| status == "Invalid data") {
            warnings.push("A certificate has invalid data and needs review.".into());
        }
    }

    let reasons = deduplicate(reasons);
    let warnings = deduplicate(warnings);
    // ReadinessRules.Assess has exactly three operational labels. Missing
    // qualification is a factual refusal; damaged readable evidence is a warning.
    // QC qualification is the separate NotJudged gate and must not leak here.
    let status = if !reasons.is_empty() {
        "Not ready"
    } else if !warnings.is_empty() {
        "Ready with warning"
    } else {
        "Ready"
    };
    (status.into(), reasons, warnings)
}

pub(super) fn unreadable_note(count: usize, noun: &str) -> String {
    format!(
        "{count} {noun}{} an unreadable date and {} left out of this check. Fix the date in the welder profile.",
        if count == 1 { " has" } else { "s have" },
        if count == 1 { "was" } else { "were" }
    )
}

pub(super) fn deduplicate(values: Vec<String>) -> Vec<String> {
    values
        .into_iter()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}
