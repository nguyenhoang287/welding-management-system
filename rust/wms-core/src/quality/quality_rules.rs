//! Event validation and distinct-joint metrics — the port of
//! `WMS.Domain.Quality.QualityRules`, which itself ports the legacy
//! `app/src/lib/quality.ts`.
//!
//! Rates are plain f64 divisions on small distinct counts (the .NET rule
//! casts to `double` for the same division), so the IEEE result is identical
//! on both servers.

use std::collections::HashSet;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QualityEventInput {
    pub welder_id: Option<i64>,
    pub joint_ref: Option<String>,
    pub event_type: Option<String>,
    /// An ISO "yyyy-MM-dd" string, exactly as the legacy TS source passed it —
    /// the date stays text because this rule is about the legacy wire shape.
    pub event_date: Option<String>,
    pub method: Option<String>,
    pub result: Option<String>,
    pub assignment_id: Option<i64>,
    pub notes: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct QualityMetrics {
    pub inspected: i32,
    pub repaired: i32,
    pub rejected: i32,
    /// `None` when no joint has been inspected — never render a null rate as
    /// 0%, because 0% claims a measurement nobody took.
    pub repair_rate: Option<f64>,
    pub reject_rate: Option<f64>,
}

pub struct QualityRules;

impl QualityRules {
    pub const EVENT_TYPES: [&'static str; 5] = ["NDT", "Repair", "Reject", "Observation", "Other"];

    pub fn validate(event: Option<&QualityEventInput>) -> Vec<String> {
        let mut errors = Vec::new();
        let Some(event) = event else {
            // The null body's first missing field is the welder — keep the
            // legacy message so old clients see one shape of refusal.
            errors.push("Welder is required.".into());
            return errors;
        };
        if !matches!(event.welder_id, Some(id) if id > 0) {
            errors.push("Welder is required.".into());
        }
        if event
            .joint_ref
            .as_deref()
            .is_none_or(|joint_ref| joint_ref.trim().is_empty())
        {
            errors.push("Joint reference is required.".into());
        }
        if !is_valid_iso_date(event.event_date.as_deref()) {
            errors.push("Event date must be YYYY-MM-DD.".into());
        }
        if !event
            .event_type
            .as_deref()
            .is_some_and(|event_type| Self::EVENT_TYPES.contains(&event_type))
        {
            errors.push("Event type is invalid.".into());
        }
        errors
    }

    /// Distinct joints keyed by (welderId, trimmed UPPERCASE jointRef) so
    /// multiple NDT/repair rows on the same joint do not inflate rates. The
    /// denominator is every distinct joint that appears in ANY event type —
    /// source-defined semantics (plan §13.3); narrowing it to NDT-only would
    /// be a separate reviewed decision. Rates are `None` when no joint has
    /// been inspected (never rendered as 0%).
    pub fn calculate_metrics(events: &[QualityEventInput]) -> QualityMetrics {
        let mut inspected: HashSet<String> = HashSet::new();
        let mut repaired: HashSet<String> = HashSet::new();
        let mut rejected: HashSet<String> = HashSet::new();

        for event in events {
            // .NET interpolates a null welderId as "" — an event without a
            // welder still counts somewhere, it just groups under no welder.
            let key = format!(
                "{}:{}",
                event.welder_id.map(|id| id.to_string()).unwrap_or_default(),
                event
                    .joint_ref
                    .as_deref()
                    .unwrap_or_default()
                    .trim()
                    .to_uppercase()
            );
            inspected.insert(key.clone());
            if event.event_type.as_deref() == Some("Repair") {
                repaired.insert(key.clone());
            }
            if event.event_type.as_deref() == Some("Reject") {
                rejected.insert(key);
            }
        }

        let inspected_count = inspected.len();
        QualityMetrics {
            inspected: inspected_count as i32,
            repaired: repaired.len() as i32,
            rejected: rejected.len() as i32,
            repair_rate: (inspected_count > 0)
                .then(|| repaired.len() as f64 / inspected_count as f64),
            reject_rate: (inspected_count > 0)
                .then(|| rejected.len() as f64 / inspected_count as f64),
        }
    }
}

/// Port of `CertRules.IsValidIsoDate`: exactly ten characters, yyyy-MM-dd,
/// and a real calendar day. `DateOnly` has no year zero, so 0000-.. is
/// rejected the way .NET's exact parser rejects it.
fn is_valid_iso_date(value: Option<&str>) -> bool {
    let Some(text) = value else {
        return false;
    };
    let bytes = text.as_bytes();
    if bytes.len() != 10 {
        return false;
    }
    for (index, byte) in bytes.iter().enumerate() {
        match index {
            4 | 7 => {
                if *byte != b'-' {
                    return false;
                }
            }
            _ => {
                if !byte.is_ascii_digit() {
                    return false;
                }
            }
        }
    }
    // Every byte is a digit or the two hyphens are in place, so these parses
    // cannot fail.
    let year: i32 = text[..4].parse().expect("four digit year");
    let month: u32 = text[5..7].parse().expect("two digit month");
    let day: u32 = text[8..10].parse().expect("two digit day");
    if year < 1 {
        return false;
    }
    chrono::NaiveDate::from_ymd_opt(year, month, day).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(welder: i64, joint: &str, event_type: &str) -> QualityEventInput {
        event_with_date(welder, joint, event_type, "2026-06-01")
    }

    fn event_with_date(
        welder: i64,
        joint: &str,
        event_type: &str,
        event_date: &str,
    ) -> QualityEventInput {
        QualityEventInput {
            welder_id: Some(welder),
            joint_ref: Some(joint.to_string()),
            event_type: Some(event_type.to_string()),
            event_date: Some(event_date.to_string()),
            method: None,
            result: None,
            assignment_id: None,
            notes: None,
        }
    }

    #[test]
    fn same_joint_different_case_and_space_counts_once() {
        let metrics = QualityRules::calculate_metrics(&[
            event(1, "J-001", "NDT"),
            event(1, "j-001", "Repair"),
            event(1, " j-001 ", "NDT"),
        ]);
        assert_eq!(metrics.inspected, 1);
        assert_eq!(metrics.repaired, 1);
        assert_eq!(metrics.rejected, 0);
        assert_eq!(metrics.repair_rate, Some(1.0));
    }

    #[test]
    fn same_joint_ref_but_different_welder_are_distinct() {
        let metrics =
            QualityRules::calculate_metrics(&[event(1, "J-001", "NDT"), event(2, "J-001", "NDT")]);
        assert_eq!(metrics.inspected, 2);
    }

    #[test]
    fn denominator_covers_every_event_type_not_ndt_only() {
        // Source-defined semantics: any event type puts the joint in the
        // denominator; rates are 0 (not null) once anything was inspected.
        let metrics = QualityRules::calculate_metrics(&[
            event(1, "A", "Observation"),
            event(1, "B", "Other"),
        ]);
        assert_eq!(metrics.inspected, 2);
        assert_eq!(metrics.repair_rate, Some(0.0));
        assert_eq!(metrics.reject_rate, Some(0.0));
    }

    #[test]
    fn empty_dataset_rates_are_null_not_zero() {
        let metrics = QualityRules::calculate_metrics(&[]);
        assert_eq!(metrics.inspected, 0);
        assert_eq!(metrics.repair_rate, None);
        assert_eq!(metrics.reject_rate, None);
    }

    #[test]
    fn rates_use_distinct_counts() {
        let metrics = QualityRules::calculate_metrics(&[
            event(1, "A", "NDT"),
            event(1, "B", "NDT"),
            event(1, "B", "NDT"),
            event(1, "B", "Reject"),
            event(1, "C", "NDT"),
            event(1, "C", "Repair"),
        ]);
        assert_eq!(metrics.inspected, 3);
        assert_eq!(metrics.rejected, 1);
        assert_eq!(metrics.repaired, 1);
        // Same IEEE division .NET performs — the doubles are bit-identical.
        assert_eq!(metrics.repair_rate, Some(1.0 / 3.0));
        assert_eq!(metrics.reject_rate, Some(1.0 / 3.0));
    }

    #[test]
    fn validate_matches_quality_ts() {
        let welder = QualityRules::validate(Some(&event(0, "J", "NDT")));
        assert!(welder.iter().any(|e| e == "Welder is required."));

        let joint = QualityRules::validate(Some(&event(1, "  ", "NDT")));
        assert!(joint.iter().any(|e| e == "Joint reference is required."));

        let date = QualityRules::validate(Some(&event_with_date(1, "J", "NDT", "06/01/2026")));
        assert!(date.iter().any(|e| e == "Event date must be YYYY-MM-DD."));

        let event_type = QualityRules::validate(Some(&event(1, "J", "Magic")));
        assert!(event_type.iter().any(|e| e == "Event type is invalid."));

        assert!(QualityRules::validate(Some(&event(1, "J", "NDT"))).is_empty());
    }

    #[test]
    fn iso_date_is_exact_length_and_real_calendar_day() {
        assert!(is_valid_iso_date(Some("2026-06-01")));
        assert!(is_valid_iso_date(Some("0001-01-01")));
        assert!(!is_valid_iso_date(None));
        assert!(!is_valid_iso_date(Some("")));
        assert!(!is_valid_iso_date(Some("2026-6-1")));
        assert!(!is_valid_iso_date(Some("2026-06-016")));
        assert!(!is_valid_iso_date(Some("2026/06/01")));
        assert!(!is_valid_iso_date(Some("2026-13-01")));
        assert!(!is_valid_iso_date(Some("2026-02-30")));
        assert!(!is_valid_iso_date(Some("0000-01-01")));
    }

    #[test]
    fn null_event_reports_the_legacy_welder_message() {
        assert_eq!(
            QualityRules::validate(None),
            vec!["Welder is required.".to_string()]
        );
    }

    #[test]
    fn missing_welder_still_groups_under_an_empty_id() {
        let mut first = event(1, "J-9", "NDT");
        first.welder_id = None;
        let mut second = event(1, "J-9", "Repair");
        second.welder_id = None;
        let metrics = QualityRules::calculate_metrics(&[first.clone(), second]);
        // The legacy key format keeps ":JOINT" for a null welder, so both rows
        // land on the same joint, grouped under no welder.
        assert_eq!(metrics.inspected, 1);
        assert_eq!(metrics.repaired, 1);

        // A welder that IS known forms its own key — ":J-9" and "1:J-9" never
        // merge, exactly like the .NET interpolation.
        let metrics = QualityRules::calculate_metrics(&[first.clone(), event(1, "J-9", "NDT")]);
        assert_eq!(metrics.inspected, 2);
    }
}
