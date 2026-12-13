//! Pure composition rules for the QC Data Control grid.
//!
//! <para>Data Control is a read model over four owners (weld map, QC evidence,
//! NDT requests, report documents). The rules that turn those facts into the
//! four derived columns the customer sees — Status, Error, Modified and NDT
//! Technician — live here so the grid, the Weld Summary and any export agree.
//! No IO and no clock: callers pass the timestamps and names they read.</para>

use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;

/// The completion label in the customer's `Status` column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataControlStatus {
    Completed,
    NotComplete,
}

impl DataControlStatus {
    pub const fn from_complete(complete: bool) -> Self {
        if complete {
            Self::Completed
        } else {
            Self::NotComplete
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Completed => "Completed",
            Self::NotComplete => "Not Complete",
        }
    }
}

/// One edit timestamp from any table that makes up the row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditStamp {
    pub at: DateTime<Utc>,
    /// The display name when the writer is known; imports may have no user.
    pub by: Option<String>,
}

/// The newest edit wins. On an exact tie the later element wins, so callers
/// should append sources in a deterministic order (weld map, QC, reports).
pub fn last_edit(stamps: &[EditStamp]) -> Option<&EditStamp> {
    stamps.iter().max_by_key(|stamp| stamp.at)
}

/// The `Error Info.` text and the `Error Status` flag (0/1).
///
/// <para>A row with no issue must carry an EMPTY string and 0, not "no error":
/// the customer's workbook treats a blank cell as clean. Messages are joined
/// with `"; "` in the order the caller supplies them, so the reader sees the
/// first blocker first.</para>
pub fn error_summary(issues: &[String]) -> (String, i32) {
    if issues.is_empty() {
        (String::new(), 0)
    } else {
        (issues.join("; "), 1)
    }
}

/// NDT technician as the customer's single cell: distinct non-blank inspector
/// names in the order the caller supplies (method order), joined with `", "`.
pub fn ndt_technician(names: &[Option<String>]) -> Option<String> {
    let mut out: Vec<&str> = Vec::new();
    for name in names.iter().flatten() {
        let name = name.trim();
        if name.is_empty() {
            continue;
        }
        if !out.contains(&name) {
            out.push(name);
        }
    }
    if out.is_empty() {
        None
    } else {
        Some(out.join(", "))
    }
}

/// One NDT requirement of a joint, normalised from the customer's text cell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NdtRequirement {
    pub method: String,
    /// None means the legacy cell was ambiguous: do NOT infer a requirement.
    pub percent: Option<Decimal>,
    pub needs_review: bool,
}

/// Result of normalising one legacy percentage cell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NormalizedRequirement {
    pub percent: Option<Decimal>,
    pub needs_review: bool,
}

/// The customer workbook used 1 for full coverage (100%). Values above 1 are
/// literal percentages. Anything else is kept raw and flagged instead of being
/// silently guessed.
pub fn normalize_requirement(text: Option<&str>) -> NormalizedRequirement {
    let raw = text.map(str::trim).filter(|value| !value.is_empty());
    match raw {
        None => NormalizedRequirement {
            percent: Some(Decimal::ZERO),
            needs_review: false,
        },
        Some("0") => NormalizedRequirement {
            percent: Some(Decimal::ZERO),
            needs_review: false,
        },
        Some("1") => NormalizedRequirement {
            percent: Some(Decimal::new(100, 0)),
            needs_review: false,
        },
        Some(value) => match value.parse::<Decimal>().ok() {
            Some(percent)
                if percent > Decimal::ZERO
                    && percent <= Decimal::new(100, 0)
                    && percent.fract() == Decimal::ZERO =>
            {
                NormalizedRequirement {
                    percent: Some(percent),
                    needs_review: false,
                }
            }
            _ => NormalizedRequirement {
                percent: None,
                needs_review: true,
            },
        },
    }
}

/// The inspection method that closes one requirement method.
///
/// <para>`LAM` is lamination UT: the customer workbook carries it as its own
/// percentage column, but there is no `LAM` inspection catalogue entry — the
/// evidence is recorded as `UT`. Mapping here (not in each reader) is what
/// keeps the Data Control grid, the QC summary and the Weld Summary agreeing
/// on which inspections a joint needs. `PWHT` is both a requirement and an
/// evidence method, so it maps to itself.</para>
pub fn inspection_method(requirement_method: &str) -> Option<&'static str> {
    match requirement_method {
        "LAM" | "UT" => Some("UT"),
        "PAUT" => Some("PAUT"),
        "RT" => Some("RT"),
        "MT" => Some("MT"),
        "PT" => Some("PT"),
        "PWHT" => Some("PWHT"),
        _ => None,
    }
}

/// Methods that must have an Accept result before a joint is complete.
/// An ambiguous requirement is never promoted into a required method, and two
/// requirements closing on the same inspection method (LAM + UT) list it once.
pub fn required_methods(requirements: &[NdtRequirement]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for requirement in requirements {
        if requirement.needs_review
            || !requirement
                .percent
                .is_some_and(|percent| percent > Decimal::ZERO)
        {
            continue;
        }
        let Some(method) = inspection_method(&requirement.method) else {
            continue;
        };
        let label = method.to_string();
        if !out.contains(&label) {
            out.push(label);
        }
    }
    out
}

/// Verdict of the latest attempt of one method, with the facts the completion
/// rule needs. Pure: no IO, no clock.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MethodVerdict {
    pub method: String,
    pub accepted: bool,
    pub pending: bool,
    pub has_report: bool,
    pub date: Option<NaiveDate>,
}

#[derive(Debug, Clone, Default)]
pub struct CompletionInput {
    pub required: Vec<String>,
    pub verdicts: Vec<MethodVerdict>,
    pub fit_up: Option<MethodVerdict>,
    pub visual: Option<MethodVerdict>,
    pub open_holds: i32,
    pub missing_wps: bool,
    pub wps_unlinked: bool,
    pub missing_position: bool,
    pub missing_location: bool,
    pub open_repair: bool,
    /// LAM is a UT lamination check: an accepted UT examination proves the
    /// technique, but the customer's deliverable is the Lamination report
    /// document. Required when the numeric LAM requirement is above zero.
    pub lamination_report_missing: bool,
}

fn verdict_of<'a>(verdicts: &'a [MethodVerdict], method: &str) -> Option<&'a MethodVerdict> {
    verdicts.iter().find(|item| item.method == method)
}

/// One source of truth for Status and Error Info: a row can never be Completed
/// while the same rule would put a message into Error Info.
pub fn completion_and_issues(input: &CompletionInput) -> (DataControlStatus, Vec<String>) {
    let mut issues: Vec<String> = Vec::new();
    let mut push = |message: String| {
        if !issues.contains(&message) {
            issues.push(message);
        }
    };

    if input.missing_wps {
        push("Missing WPS".to_string());
    }
    if input.wps_unlinked {
        push("WPS not linked to a revision".to_string());
    }
    if input.missing_position {
        push("Missing weld position".to_string());
    }
    if input.missing_location {
        push("Missing location".to_string());
    }

    for (label, verdict) in [
        ("Fit-up", input.fit_up.as_ref()),
        ("Visual", input.visual.as_ref()),
    ] {
        match verdict {
            None => push(format!("Missing {label}")),
            Some(item) if item.accepted => {}
            Some(item) if item.pending => push(format!("{label} pending")),
            Some(_) => push(format!("{label} rejected")),
        }
    }

    let fit_up_date = input.fit_up.as_ref().and_then(|item| item.date);
    for method in &input.required {
        match verdict_of(&input.verdicts, method) {
            None => push(format!("Missing {method}")),
            Some(item) if item.accepted => {
                if !item.has_report {
                    push(format!("{method} missing report no"));
                }
            }
            Some(item) if item.pending => push(format!("{method} pending")),
            Some(_) => push(format!("{method} rejected")),
        }
        if let (Some(date), Some(base)) = (
            verdict_of(&input.verdicts, method).and_then(|item| item.date),
            fit_up_date,
        ) && date < base
        {
            push(format!("{method} date before Fit-up"));
        }
    }

    if input.open_repair {
        push("Open repair".to_string());
    }
    if input.lamination_report_missing {
        push("Missing lamination report".to_string());
    }
    if input.open_holds > 0 {
        push(format!("Open hold {}", input.open_holds));
    }

    let complete = !input.required.is_empty() && issues.is_empty();
    (DataControlStatus::from_complete(complete), issues)
}
#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn stamp(day: u32, by: &str) -> EditStamp {
        EditStamp {
            at: Utc.with_ymd_and_hms(2026, 12, day, 8, 0, 0).unwrap(),
            by: Some(by.to_string()),
        }
    }

    #[test]
    fn status_uses_the_customer_words() {
        assert_eq!(DataControlStatus::from_complete(true).label(), "Completed");
        assert_eq!(
            DataControlStatus::from_complete(false).label(),
            "Not Complete"
        );
    }

    #[test]
    fn the_newest_edit_wins_and_ties_keep_the_later_source() {
        let stamps = [stamp(1, "A"), stamp(3, "C"), stamp(3, "D")];
        assert_eq!(last_edit(&stamps).and_then(|s| s.by.as_deref()), Some("D"));
        assert!(last_edit(&[]).is_none());
    }

    #[test]
    fn error_status_is_one_only_when_a_message_exists() {
        assert_eq!(error_summary(&[]), (String::new(), 0));
        assert_eq!(
            error_summary(&["Missing MT".into(), "UT rejected".into()]),
            ("Missing MT; UT rejected".to_string(), 1)
        );
    }

    #[test]
    fn technicians_are_trimmed_deduplicated_and_keep_method_order() {
        let names = [
            Some("  T.V.THAI ".to_string()),
            None,
            Some("".to_string()),
            Some("N. Hoang".to_string()),
            Some("T.V.THAI".to_string()),
        ];
        assert_eq!(
            ndt_technician(&names).as_deref(),
            Some("T.V.THAI, N. Hoang")
        );
        assert_eq!(ndt_technician(&[None, Some(" ".into())]), None);
    }
    #[test]
    fn legacy_one_normalises_to_full_coverage() {
        assert_eq!(
            normalize_requirement(Some("1")),
            NormalizedRequirement {
                percent: Some(Decimal::new(100, 0)),
                needs_review: false,
            }
        );
        assert_eq!(
            normalize_requirement(Some("10")).percent,
            Some(Decimal::new(10, 0))
        );
        assert_eq!(normalize_requirement(None).percent, Some(Decimal::ZERO));
        assert!(normalize_requirement(Some("0.5")).needs_review);
        assert!(normalize_requirement(Some("101")).needs_review);
    }

    #[test]
    fn ambiguous_requirement_never_becomes_a_required_method() {
        let requirements = vec![
            NdtRequirement {
                method: "UT".into(),
                percent: Some(Decimal::new(100, 0)),
                needs_review: false,
            },
            NdtRequirement {
                method: "RT".into(),
                percent: None,
                needs_review: true,
            },
            NdtRequirement {
                method: "MT".into(),
                percent: Some(Decimal::ZERO),
                needs_review: false,
            },
        ];
        assert_eq!(required_methods(&requirements), vec!["UT".to_string()]);
    }

    #[test]
    fn lamination_is_evidence_by_ut_and_never_a_method_of_its_own() {
        let requirements = vec![
            NdtRequirement {
                method: "LAM".into(),
                percent: Some(Decimal::new(100, 0)),
                needs_review: false,
            },
            NdtRequirement {
                method: "UT".into(),
                percent: Some(Decimal::new(20, 0)),
                needs_review: false,
            },
            NdtRequirement {
                method: "PWHT".into(),
                percent: Some(Decimal::new(100, 0)),
                needs_review: false,
            },
        ];
        // LAM closes on UT evidence, so both requirements name ONE method and
        // the result must not repeat it; PWHT is evidence in its own right.
        assert_eq!(
            required_methods(&requirements),
            vec!["UT".to_string(), "PWHT".to_string()]
        );
        assert_eq!(inspection_method("LAM"), Some("UT"));
        assert_eq!(inspection_method("UT"), Some("UT"));
        assert_eq!(inspection_method("MTAG"), None);
    }

    fn verdict(method: &str, result: &str, has_report: bool) -> MethodVerdict {
        MethodVerdict {
            method: method.into(),
            accepted: result == "Accept",
            pending: result == "Pending",
            has_report,
            date: None,
        }
    }

    #[test]
    fn status_and_error_info_come_from_the_same_rule() {
        let incomplete = CompletionInput {
            required: vec!["UT".into()],
            verdicts: vec![verdict("UT", "Accept", true)],
            fit_up: Some(verdict("FitUp", "Accept", true)),
            visual: None,
            ..CompletionInput::default()
        };
        let (status, issues) = completion_and_issues(&incomplete);
        assert_eq!(status, DataControlStatus::NotComplete);
        assert!(issues.iter().any(|issue| issue == "Missing Visual"));

        let complete = CompletionInput {
            visual: Some(verdict("Visual", "Accept", true)),
            ..incomplete
        };
        let (status, issues) = completion_and_issues(&complete);
        assert_eq!(status, DataControlStatus::Completed);
        assert!(issues.is_empty());
    }

    #[test]
    fn any_reported_blocker_prevents_completion() {
        let mut fit_up = verdict("FitUp", "Accept", true);
        fit_up.date = chrono::NaiveDate::from_ymd_opt(2026, 12, 2);
        let clean = CompletionInput {
            required: vec!["UT".into()],
            verdicts: vec![verdict("UT", "Accept", true)],
            fit_up: Some(fit_up),
            visual: Some(verdict("Visual", "Accept", true)),
            ..CompletionInput::default()
        };
        for (case, expected) in [
            (
                CompletionInput {
                    missing_wps: true,
                    ..clean.clone()
                },
                "Missing WPS",
            ),
            (
                CompletionInput {
                    missing_position: true,
                    ..clean.clone()
                },
                "Missing weld position",
            ),
            (
                CompletionInput {
                    missing_location: true,
                    ..clean.clone()
                },
                "Missing location",
            ),
            (
                CompletionInput {
                    verdicts: vec![MethodVerdict {
                        date: chrono::NaiveDate::from_ymd_opt(2026, 12, 1),
                        ..verdict("UT", "Accept", true)
                    }],
                    ..clean.clone()
                },
                "UT date before Fit-up",
            ),
        ] {
            let (status, issues) = completion_and_issues(&case);
            assert_eq!(status, DataControlStatus::NotComplete, "{expected}");
            assert_eq!(issues, vec![expected]);
        }
    }

    #[test]
    fn an_unlinked_wps_is_reported_but_does_not_hide_the_other_issues() {
        let input = CompletionInput {
            required: vec!["UT".into()],
            verdicts: vec![verdict("UT", "Accept", true)],
            fit_up: Some(verdict("FitUp", "Accept", true)),
            visual: Some(verdict("Visual", "Accept", true)),
            wps_unlinked: true,
            ..CompletionInput::default()
        };
        let (status, issues) = completion_and_issues(&input);
        assert_eq!(status, DataControlStatus::NotComplete);
        assert!(
            issues
                .iter()
                .any(|issue| issue == "WPS not linked to a revision")
        );
    }

    #[test]
    fn a_hold_or_open_repair_blocks_completion_even_when_all_methods_accept() {
        let mut input = CompletionInput {
            required: vec!["UT".into()],
            verdicts: vec![verdict("UT", "Accept", true)],
            fit_up: Some(verdict("FitUp", "Accept", true)),
            visual: Some(verdict("Visual", "Accept", true)),
            ..CompletionInput::default()
        };
        input.open_holds = 1;
        input.open_repair = true;
        let (status, issues) = completion_and_issues(&input);
        assert_eq!(status, DataControlStatus::NotComplete);
        assert!(issues.iter().any(|issue| issue == "Open hold 1"));
        assert!(issues.iter().any(|issue| issue == "Open repair"));
    }

    #[test]
    fn a_required_lamination_needs_its_report_document_as_well_as_the_ut_accept() {
        // LAM is a UT lamination check: the UT accept proves the examination,
        // the Lamination report document is what the customer receives. A joint
        // whose LAM percentage is above zero cannot be Completed without it.
        let mut input = CompletionInput {
            required: vec!["UT".into()],
            verdicts: vec![verdict("UT", "Accept", true)],
            fit_up: Some(verdict("FitUp", "Accept", true)),
            visual: Some(verdict("Visual", "Accept", true)),
            lamination_report_missing: true,
            ..CompletionInput::default()
        };
        let (status, issues) = completion_and_issues(&input);
        assert_eq!(status, DataControlStatus::NotComplete);
        assert!(
            issues
                .iter()
                .any(|issue| issue == "Missing lamination report"),
            "{issues:?}"
        );

        input.lamination_report_missing = false;
        let (status, issues) = completion_and_issues(&input);
        assert_eq!(status, DataControlStatus::Completed);
        assert!(issues.is_empty(), "{issues:?}");
    }
}
