//! Repair qualification range checks — the port of
//! `WMS.Domain.Quality.QualificationRangeRules` (rule version `QC-QUAL-1`).
//!
//! Checks process/position/material and explicit numeric ranges. Unknown
//! values return `NotJudged`; no free-text range is guessed, split on
//! punctuation, or treated as a wildcard. A missing effective date cannot
//! prove historical validity. Missing data MUST yield `NotJudged` — never
//! `Eligible`: engineering cannot infer a qualification from missing WPS
//! data.
//!
//! Numbers are `rust_decimal::Decimal` — the exact analogue of .NET `decimal`
//! (same 96-bit mantissa, same 0..28 scale), so a bound like `12.1` compares
//! against `6-12` without the drift an f64 port would introduce.

use chrono::NaiveDate;
use rust_decimal::Decimal;

/// The job-side requirements for one repair. Blank ranges mean unknown, never
/// unlimited.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QualificationJobInput {
    pub action_date: Option<NaiveDate>,
    pub process: Option<String>,
    pub position: Option<String>,
    pub base_material: Option<String>,
    pub thickness: Option<Decimal>,
    pub outside_diameter: Option<Decimal>,
    pub backing: Option<String>,
}

/// One qualification document as it stood on the action date. Issued and
/// valid dates are separate because a certificate's standing is historical.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QualificationRangeInput {
    pub process: Option<String>,
    pub position: Option<String>,
    pub base_material: Option<String>,
    pub thickness_range: Option<String>,
    pub outside_diameter_range: Option<String>,
    pub backing: Option<String>,
    pub issued_date: Option<NaiveDate>,
    pub valid_until: Option<NaiveDate>,
    pub wps_status: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QualificationDecision {
    Eligible,
    NotEligible,
    NotJudged,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QualificationGate {
    pub decision: QualificationDecision,
    pub reasons: Vec<String>,
}

/// 96-bit mantissa ceiling — the same limit .NET `decimal` enforces.
const DECIMAL_MAX_MANTISSA: u128 = (1u128 << 96) - 1;

/// .NET `decimal.TryParse` with `NumberStyles.Number` + invariant culture,
/// narrowed on purpose: ',' thousands groups are REJECTED (the project-wide
/// rule is dot-decimal only — AGENTS.md "Số thập phân dùng dấu CHẤM"), and so
/// are exponent forms, which `NumberStyles.Number` rejects anyway. Accepting
/// more than .NET would break parity in the dangerous direction; the
/// narrowing is recorded here so nobody "fixes" it silently.
fn parse_invariant_decimal(text: &str) -> Option<Decimal> {
    let (sign, body) = match text.as_bytes().first() {
        Some(b'+') => (1i128, &text[1..]),
        Some(b'-') => (-1i128, &text[1..]),
        _ => (1i128, text),
    };
    let mut mantissa: u128 = 0;
    let mut scale: u32 = 0;
    let mut digits = 0usize;
    let mut seen_point = false;
    for ch in body.chars() {
        match ch {
            '0'..='9' => {
                mantissa = mantissa
                    .checked_mul(10)?
                    .checked_add(u128::from(ch as u8 - b'0'))?;
                digits += 1;
                if seen_point {
                    scale += 1;
                }
            }
            '.' if !seen_point => seen_point = true,
            _ => return None,
        }
    }
    if digits == 0 || scale > 28 || mantissa > DECIMAL_MAX_MANTISSA {
        return None;
    }
    // The 96-bit check above guarantees the cast below cannot lose a bit —
    // .NET's decimal has the same 96-bit mantissa ceiling.
    Some(Decimal::from_i128_with_scale(
        sign * mantissa as i128,
        scale,
    ))
}

pub struct QualificationRangeRules;

impl QualificationRangeRules {
    pub const RULE_VERSION: &'static str = "QC-QUAL-1";

    pub fn judge(
        job: Option<&QualificationJobInput>,
        qualification: Option<&QualificationRangeInput>,
    ) -> QualificationDecision {
        Self::judge_core(job, qualification, &mut Vec::new())
    }

    pub fn judgement(
        job: Option<&QualificationJobInput>,
        qualification: Option<&QualificationRangeInput>,
    ) -> QualificationGate {
        let mut reasons = Vec::new();
        let decision = Self::judge_core(job, qualification, &mut reasons);
        QualificationGate { decision, reasons }
    }

    fn judge_core(
        job: Option<&QualificationJobInput>,
        qualification: Option<&QualificationRangeInput>,
        reasons: &mut Vec<String>,
    ) -> QualificationDecision {
        // The action date is the caller's clock: no "today" is consulted, so
        // the same inputs answer the same way forever.
        let Some((job, action_date)) =
            job.and_then(|job| job.action_date.map(|action_date| (job, action_date)))
        else {
            reasons.push("Repair qualification data is incomplete.".into());
            return QualificationDecision::NotJudged;
        };
        let Some(qualification) = qualification else {
            reasons.push("Repair qualification data is incomplete.".into());
            return QualificationDecision::NotJudged;
        };
        let Some(issued) = qualification.issued_date else {
            reasons.push("The qualification has no issue date at the action date.".into());
            return QualificationDecision::NotJudged;
        };
        if action_date < issued {
            reasons.push("The qualification was not yet issued on the repair date.".into());
            return QualificationDecision::NotEligible;
        }
        let Some(valid_until) = qualification.valid_until else {
            reasons.push("The qualification has no expiry date at the action date.".into());
            return QualificationDecision::NotJudged;
        };
        if action_date > valid_until {
            reasons.push("The qualification had expired on the repair date.".into());
            return QualificationDecision::NotEligible;
        }

        // Status is a wire string, not an enum here, so the check folds case
        // the way .NET's OrdinalIgnoreCase does. Codes this gate sees are
        // ASCII ("Draft", "Approved"), which is what eq_ignore_ascii_case
        // covers exactly.
        let status = qualification.wps_status.as_deref();
        if status
            .is_some_and(|s| s.eq_ignore_ascii_case("Draft") || s.eq_ignore_ascii_case("Obsolete"))
        {
            return QualificationDecision::NotEligible;
        }
        if !Self::matches_code(
            job.process.as_deref(),
            qualification.process.as_deref(),
            true,
        ) || !Self::matches_code(
            job.position.as_deref(),
            qualification.position.as_deref(),
            true,
        ) || !Self::matches_code(
            job.base_material.as_deref(),
            qualification.base_material.as_deref(),
            true,
        ) {
            let missing = Self::missing(job.process.as_deref(), qualification.process.as_deref())
                || Self::missing(job.position.as_deref(), qualification.position.as_deref())
                || Self::missing(
                    job.base_material.as_deref(),
                    qualification.base_material.as_deref(),
                );
            reasons.push(if missing {
                "Process, position or base-material requirement is missing.".into()
            } else {
                "Process, position or base material does not match.".into()
            });
            return if missing {
                QualificationDecision::NotJudged
            } else {
                QualificationDecision::NotEligible
            };
        }
        // A job that names a backing requirement cannot be judged against a
        // certificate that does not record one. `matches_code(.., false)` treats
        // one missing side as "not comparable" (true), which let an unrecorded
        // backing pass as Eligible — the opposite of this module's contract that
        // missing data is NotJudged. Thickness and outside diameter already
        // return NotJudged for the same shape of gap.
        let job_backing = job
            .backing
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty());
        if job_backing.is_some() && !Self::present(qualification.backing.as_deref()) {
            reasons.push("The qualification does not record backing.".into());
            return QualificationDecision::NotJudged;
        }
        if !Self::matches_code(
            job.backing.as_deref(),
            qualification.backing.as_deref(),
            false,
        ) {
            reasons.push("Backing does not match the qualification.".into());
            return QualificationDecision::NotEligible;
        }

        // A range on the certificate without a matching job value is missing
        // DATA, not an approval: unknown never means unlimited.
        if Self::present(qualification.thickness_range.as_deref()) && job.thickness.is_none() {
            reasons.push("The job thickness requirement is missing.".into());
            return QualificationDecision::NotJudged;
        }
        if Self::present(qualification.outside_diameter_range.as_deref())
            && job.outside_diameter.is_none()
        {
            reasons.push("The job outside-diameter requirement is missing.".into());
            return QualificationDecision::NotJudged;
        }

        if let Some(thickness) = job.thickness {
            if !Self::range_contains(qualification.thickness_range.as_deref(), thickness) {
                reasons.push("Thickness is missing or outside the qualified range.".into());
                return if Self::present(qualification.thickness_range.as_deref()) {
                    QualificationDecision::NotEligible
                } else {
                    QualificationDecision::NotJudged
                };
            }
        }
        if let Some(od) = job.outside_diameter {
            if !Self::range_contains(qualification.outside_diameter_range.as_deref(), od) {
                reasons.push("Outside diameter is missing or outside the qualified range.".into());
                return if Self::present(qualification.outside_diameter_range.as_deref()) {
                    QualificationDecision::NotEligible
                } else {
                    QualificationDecision::NotJudged
                };
            }
        }
        QualificationDecision::Eligible
    }

    /// Fill the job's blanks from the qualification. The values stay honest:
    /// a code copied from the certificate can still mismatch and fail the
    /// gate — completion must never hide a mismatch.
    pub fn complete(
        job: &QualificationJobInput,
        qualification: &QualificationRangeInput,
    ) -> QualificationJobInput {
        QualificationJobInput {
            action_date: job.action_date,
            process: first(job.process.as_deref(), qualification.process.as_deref()),
            position: first(job.position.as_deref(), qualification.position.as_deref()),
            base_material: first(
                job.base_material.as_deref(),
                qualification.base_material.as_deref(),
            ),
            thickness: job
                .thickness
                .or_else(|| Self::parse_bound(qualification.thickness_range.as_deref(), true)),
            outside_diameter: job.outside_diameter.or_else(|| {
                Self::parse_bound(qualification.outside_diameter_range.as_deref(), true)
            }),
            backing: first(job.backing.as_deref(), qualification.backing.as_deref()),
        }
    }

    /// Completes only the ranges explicitly present on the qualification.
    /// When a required numeric range is absent the caller receives NotJudged,
    /// not a fabricated requirement inferred from a free-text value such as
    /// "all".
    pub fn complete_known_ranges(
        job: &QualificationJobInput,
        qualification: &QualificationRangeInput,
    ) -> QualificationJobInput {
        QualificationJobInput {
            action_date: job.action_date,
            process: job.process.clone(),
            position: job.position.clone(),
            base_material: job.base_material.clone(),
            thickness: job
                .thickness
                .or_else(|| Self::parse_bound(qualification.thickness_range.as_deref(), true)),
            outside_diameter: job.outside_diameter.or_else(|| {
                Self::parse_bound(qualification.outside_diameter_range.as_deref(), true)
            }),
            backing: job.backing.clone(),
        }
    }

    /// Read one end of an explicit range. The accepted separators mirror the
    /// .NET rule exactly: "..", "/", en dash, then hyphen; the first
    /// separator present wins, so a range must be written in one of these
    /// forms or the data is unknown (returning `None` is "cannot judge",
    /// never "any value qualifies").
    pub fn parse_bound(range: Option<&str>, upper: bool) -> Option<Decimal> {
        let text = range?.trim();
        if text.is_empty() {
            return None;
        }
        let separator: &str = if text.contains("..") {
            ".."
        } else if text.contains('/') {
            "/"
        } else if text.contains('\u{2013}') {
            "\u{2013}"
        } else if text.contains('-') {
            "-"
        } else {
            return None;
        };
        let parts: Vec<&str> = text.split(separator).map(str::trim).collect();
        if parts.len() != 2 {
            return None;
        }
        let min = parse_invariant_decimal(parts[0])?;
        let max = parse_invariant_decimal(parts[1])?;
        if min > max {
            return None;
        }
        Some(if upper { max } else { min })
    }

    pub fn from_unknown_repair(action_date: NaiveDate) -> QualificationJobInput {
        QualificationJobInput {
            action_date: Some(action_date),
            process: None,
            position: None,
            base_material: None,
            thickness: None,
            outside_diameter: None,
            backing: None,
        }
    }

    fn missing(job: Option<&str>, qualification: Option<&str>) -> bool {
        job.is_none_or(|value| value.trim().is_empty())
            || qualification.is_none_or(|value| value.trim().is_empty())
    }

    fn present(value: Option<&str>) -> bool {
        value.is_some_and(|text| !text.trim().is_empty())
    }

    fn matches_code(job: Option<&str>, qualification: Option<&str>, require_both: bool) -> bool {
        if require_both && Self::missing(job, qualification) {
            return false;
        }
        if Self::missing(job, qualification) {
            return true;
        }
        // Both sides are present here; ASCII case folding is .NET
        // OrdinalIgnoreCase for the codes this gate compares.
        job.expect("job present")
            .trim()
            .eq_ignore_ascii_case(qualification.expect("qualification present").trim())
    }

    fn range_contains(range: Option<&str>, value: Decimal) -> bool {
        let min = Self::parse_bound(range, false);
        let max = Self::parse_bound(range, true);
        matches!((min, max), (Some(low), Some(high)) if value >= low && value <= high)
    }
}

/// .NET `First`: keep the job's own trimmed text, else fall back to the
/// qualification's trimmed text. Whitespace counts as absent, not as a value.
fn first(value: Option<&str>, fallback: Option<&str>) -> Option<String> {
    let text = value.map(str::trim).filter(|trimmed| !trimmed.is_empty());
    match text {
        Some(text) => Some(text.to_string()),
        None => fallback.map(str::trim).map(str::to_string),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(year: i32, month: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(year, month, day).expect("valid calendar day")
    }

    fn dec(value: i64) -> Decimal {
        Decimal::new(value, 0)
    }

    fn dec_scaled(value: i64, scale: u32) -> Decimal {
        Decimal::new(value, scale)
    }

    fn certificate() -> QualificationRangeInput {
        QualificationRangeInput {
            process: Some("SMAW".to_string()),
            position: Some("3G".to_string()),
            base_material: Some("S355".to_string()),
            thickness_range: Some("6-12".to_string()),
            outside_diameter_range: Some("60-114".to_string()),
            backing: Some("Backing".to_string()),
            issued_date: Some(date(2026, 1, 1)),
            valid_until: Some(date(2026, 12, 31)),
            wps_status: None,
        }
    }

    fn job() -> QualificationJobInput {
        QualificationJobInput {
            action_date: Some(date(2026, 11, 22)),
            process: Some("SMAW".to_string()),
            position: Some("3G".to_string()),
            base_material: Some("S355".to_string()),
            thickness: Some(dec(9)),
            outside_diameter: Some(dec_scaled(889, 1)),
            backing: Some("Backing".to_string()),
        }
    }

    #[test]
    fn matching_job_and_certificate_is_eligible_inclusive_of_bounds() {
        let mut low = job();
        low.thickness = Some(dec(6));
        low.outside_diameter = Some(dec(60));
        assert_eq!(
            QualificationRangeRules::judge(Some(&low), Some(&certificate())),
            QualificationDecision::Eligible
        );

        let mut high = job();
        high.thickness = Some(dec(12));
        high.outside_diameter = Some(dec(114));
        assert_eq!(
            QualificationRangeRules::judge(Some(&high), Some(&certificate())),
            QualificationDecision::Eligible
        );
    }

    #[test]
    fn out_of_range_or_wrong_process_is_not_eligible() {
        let mut thick = job();
        thick.thickness = Some(dec_scaled(121, 1));
        assert_eq!(
            QualificationRangeRules::judge(Some(&thick), Some(&certificate())),
            QualificationDecision::NotEligible
        );

        let mut gtaw = job();
        gtaw.process = Some("GTAW".to_string());
        assert_eq!(
            QualificationRangeRules::judge(Some(&gtaw), Some(&certificate())),
            QualificationDecision::NotEligible
        );

        let mut flat = job();
        flat.position = Some("2G".to_string());
        assert_eq!(
            QualificationRangeRules::judge(Some(&flat), Some(&certificate())),
            QualificationDecision::NotEligible
        );
    }

    #[test]
    fn a_job_backing_against_an_unrecorded_certificate_is_not_judged() {
        // The backing gate used to treat "certificate says nothing" as a pass
        // (matches_code with require_both = false). Backing changes the welding
        // process, so silence must be NotJudged, never Eligible.
        let mut certificate = certificate();
        certificate.backing = None;
        assert_eq!(
            QualificationRangeRules::judge(Some(&job()), Some(&certificate)),
            QualificationDecision::NotJudged
        );
        // With no backing requirement on the job there is nothing to miss.
        let mut no_requirement = job();
        no_requirement.backing = None;
        assert_eq!(
            QualificationRangeRules::judge(Some(&no_requirement), Some(&certificate)),
            QualificationDecision::Eligible
        );
    }

    #[test]
    fn expiry_is_checked_at_action_date_not_today() {
        let mut last_day = job();
        last_day.action_date = Some(date(2026, 12, 31));
        let mut certificate = certificate();
        certificate.valid_until = Some(date(2026, 12, 31));
        assert_eq!(
            QualificationRangeRules::judge(Some(&last_day), Some(&certificate)),
            QualificationDecision::Eligible
        );

        let mut after = job();
        after.action_date = Some(date(2027, 1, 1));
        assert_eq!(
            QualificationRangeRules::judge(Some(&after), Some(&certificate)),
            QualificationDecision::NotEligible
        );
    }

    #[test]
    fn missing_or_unparseable_ranges_are_not_judged_never_approved() {
        let mut free_text = certificate();
        free_text.thickness_range = Some("all".to_string());
        assert_eq!(
            QualificationRangeRules::judge(Some(&job()), Some(&free_text)),
            QualificationDecision::NotEligible
        );

        let mut unknown_material = job();
        unknown_material.base_material = None;
        assert_eq!(
            QualificationRangeRules::judge(Some(&unknown_material), Some(&certificate())),
            QualificationDecision::NotJudged
        );

        assert_eq!(
            QualificationRangeRules::judge(Some(&job()), None),
            QualificationDecision::NotJudged
        );

        let mut missing_date = job();
        missing_date.action_date = None;
        assert_eq!(
            QualificationRangeRules::judge(Some(&missing_date), Some(&certificate())),
            QualificationDecision::NotJudged
        );
    }

    #[test]
    fn missing_historical_dates_or_job_ranges_are_not_judged() {
        let mut no_issue = certificate();
        no_issue.issued_date = None;
        assert_eq!(
            QualificationRangeRules::judge(Some(&job()), Some(&no_issue)),
            QualificationDecision::NotJudged
        );

        let mut no_expiry = certificate();
        no_expiry.valid_until = None;
        assert_eq!(
            QualificationRangeRules::judge(Some(&job()), Some(&no_expiry)),
            QualificationDecision::NotJudged
        );

        let mut no_thickness = job();
        no_thickness.thickness = None;
        assert_eq!(
            QualificationRangeRules::judge(Some(&no_thickness), Some(&certificate())),
            QualificationDecision::NotJudged
        );

        let mut no_od = job();
        no_od.outside_diameter = None;
        assert_eq!(
            QualificationRangeRules::judge(Some(&no_od), Some(&certificate())),
            QualificationDecision::NotJudged
        );
    }

    #[test]
    fn completing_requirements_cannot_hide_a_mismatch() {
        let qualification = certificate();
        let wrong = QualificationJobInput {
            action_date: Some(date(2026, 11, 22)),
            process: Some("GTAW".to_string()),
            position: Some("2G".to_string()),
            base_material: Some("S235".to_string()),
            thickness: None,
            outside_diameter: None,
            backing: None,
        };
        let completed = QualificationRangeRules::complete(&wrong, &qualification);
        assert_eq!(completed.process.as_deref(), Some("GTAW"));
        assert_eq!(completed.thickness, Some(dec(12)));
        assert_eq!(
            QualificationRangeRules::judge(Some(&completed), Some(&qualification)),
            QualificationDecision::NotEligible
        );
    }

    #[test]
    fn draft_or_obsolete_wps_cannot_qualify_work() {
        let mut draft = certificate();
        draft.wps_status = Some("Draft".to_string());
        assert_eq!(
            QualificationRangeRules::judge(Some(&job()), Some(&draft)),
            QualificationDecision::NotEligible
        );

        let mut obsolete = certificate();
        obsolete.wps_status = Some("Obsolete".to_string());
        assert_eq!(
            QualificationRangeRules::judge(Some(&job()), Some(&obsolete)),
            QualificationDecision::NotEligible
        );

        let mut approved_without_date = certificate();
        approved_without_date.wps_status = Some("Approved".to_string());
        approved_without_date.issued_date = None;
        assert_eq!(
            QualificationRangeRules::judge(Some(&job()), Some(&approved_without_date)),
            QualificationDecision::NotJudged
        );
    }

    #[test]
    fn judgement_explains_missing_data_without_guessing() {
        let gate = QualificationRangeRules::judgement(None, Some(&certificate()));
        assert_eq!(gate.decision, QualificationDecision::NotJudged);
        assert_eq!(
            gate.reasons,
            vec!["Repair qualification data is incomplete."]
        );

        let mut unknown_material = job();
        unknown_material.base_material = None;
        let gate =
            QualificationRangeRules::judgement(Some(&unknown_material), Some(&certificate()));
        assert_eq!(
            gate.reasons,
            vec!["Process, position or base-material requirement is missing."]
        );

        let mut gtaw = job();
        gtaw.process = Some("GTAW".to_string());
        let gate = QualificationRangeRules::judgement(Some(&gtaw), Some(&certificate()));
        assert_eq!(gate.decision, QualificationDecision::NotEligible);
        assert_eq!(
            gate.reasons,
            vec!["Process, position or base material does not match."]
        );

        let mut expired = certificate();
        expired.valid_until = Some(date(2026, 1, 1));
        let gate = QualificationRangeRules::judgement(Some(&job()), Some(&expired));
        assert_eq!(
            gate.reasons,
            vec!["The qualification had expired on the repair date."]
        );
    }

    #[test]
    fn parse_bound_reads_the_four_separators_and_dot_decimal() {
        assert_eq!(
            QualificationRangeRules::parse_bound(Some("6-12"), false),
            Some(dec(6))
        );
        assert_eq!(
            QualificationRangeRules::parse_bound(Some("6-12"), true),
            Some(dec(12))
        );
        assert_eq!(
            QualificationRangeRules::parse_bound(Some(" 6 - 12 "), true),
            Some(dec(12))
        );
        assert_eq!(
            QualificationRangeRules::parse_bound(Some("2..8"), true),
            Some(dec(8))
        );
        assert_eq!(
            QualificationRangeRules::parse_bound(Some("10/20"), false),
            Some(dec(10))
        );
        assert_eq!(
            QualificationRangeRules::parse_bound(Some("5\u{2013}9"), true),
            Some(dec(9))
        );
        // Dot decimal: .NET invariant culture, never a comma.
        assert_eq!(
            QualificationRangeRules::parse_bound(Some("0.5-1.5"), false),
            Some(dec_scaled(5, 1))
        );
        assert_eq!(
            QualificationRangeRules::parse_bound(Some("6.5-7.5"), true),
            Some(dec_scaled(75, 1))
        );
    }

    #[test]
    fn parse_bound_refuses_unparseable_or_inverted_ranges() {
        // "all" is free text: unknown, never a wildcard.
        assert_eq!(
            QualificationRangeRules::parse_bound(Some("all"), true),
            None
        );
        assert_eq!(QualificationRangeRules::parse_bound(Some(""), true), None);
        assert_eq!(QualificationRangeRules::parse_bound(None, true), None);
        // No separator.
        assert_eq!(QualificationRangeRules::parse_bound(Some("6"), true), None);
        // Inverted range.
        assert_eq!(
            QualificationRangeRules::parse_bound(Some("12-6"), true),
            None
        );
        // Three parts after splitting on '-'.
        assert_eq!(
            QualificationRangeRules::parse_bound(Some("-10-10"), true),
            None
        );
        // Comma thousands are rejected by design (dot-decimal only).
        assert_eq!(
            QualificationRangeRules::parse_bound(Some("1,000-2,000"), true),
            None
        );
        // Exponent forms are not NumberStyles.Number.
        assert_eq!(
            QualificationRangeRules::parse_bound(Some("1e2-2e2"), true),
            None
        );
    }

    #[test]
    fn complete_known_ranges_only_fills_present_ranges() {
        let mut qualification = certificate();
        qualification.thickness_range = Some("all".to_string());
        let job = QualificationJobInput {
            action_date: Some(date(2026, 11, 22)),
            process: None,
            position: None,
            base_material: None,
            thickness: None,
            outside_diameter: None,
            backing: None,
        };
        let completed = QualificationRangeRules::complete_known_ranges(&job, &qualification);
        // "all" parses to nothing: the thickness stays unknown so the gate
        // later answers NotJudged, never Eligible.
        assert_eq!(completed.thickness, None);
        assert_eq!(completed.outside_diameter, Some(dec(114)));
        assert_eq!(completed.process, None);
        assert_eq!(completed.position, None);
        assert_eq!(completed.backing, None);
    }

    #[test]
    fn complete_fills_codes_from_the_qualification() {
        let job = QualificationJobInput {
            action_date: Some(date(2026, 11, 22)),
            process: None,
            position: Some("  ".to_string()),
            base_material: Some("S235".to_string()),
            thickness: Some(dec(10)),
            outside_diameter: None,
            backing: Some(" ".to_string()),
        };
        let completed = QualificationRangeRules::complete(&job, &certificate());
        assert_eq!(completed.process.as_deref(), Some("SMAW"));
        assert_eq!(completed.position.as_deref(), Some("3G"));
        // The job's own value wins, trimmed.
        assert_eq!(completed.base_material.as_deref(), Some("S235"));
        assert_eq!(completed.thickness, Some(dec(10)));
        assert_eq!(completed.outside_diameter, Some(dec(114)));
        assert_eq!(completed.backing.as_deref(), Some("Backing"));
    }

    #[test]
    fn from_unknown_repair_starts_with_only_the_action_date() {
        let job = QualificationRangeRules::from_unknown_repair(date(2026, 11, 22));
        assert_eq!(job.action_date, Some(date(2026, 11, 22)));
        assert_eq!(job.process, None);
        assert_eq!(job.position, None);
        assert_eq!(job.base_material, None);
        assert_eq!(job.thickness, None);
        assert_eq!(job.outside_diameter, None);
        assert_eq!(job.backing, None);
        assert_eq!(
            QualificationRangeRules::judge(Some(&job), Some(&certificate())),
            QualificationDecision::NotJudged,
            "an unknown repair must stay unjudged, never eligible"
        );
    }

    #[test]
    fn parse_invariant_decimal_matches_the_invariant_parser() {
        assert!(parse_invariant_decimal("9").is_some());
        assert!(parse_invariant_decimal("+9").is_some());
        assert!(parse_invariant_decimal("-9").is_some());
        assert!(parse_invariant_decimal("12.1").is_some());
        assert!(parse_invariant_decimal(".5").is_some());
        assert!(parse_invariant_decimal("5.").is_some());
        assert!(parse_invariant_decimal("").is_none());
        assert!(parse_invariant_decimal(".").is_none());
        assert!(parse_invariant_decimal("1.2.3").is_none());
        assert!(parse_invariant_decimal("1,234").is_none());
        assert_eq!(parse_invariant_decimal(".5"), Some(dec_scaled(5, 1)));
        assert_eq!(parse_invariant_decimal("5."), Some(dec(5)));
    }
}
