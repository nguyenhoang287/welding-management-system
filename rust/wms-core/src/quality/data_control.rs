//! Pure composition rules for the QC Data Control grid.
//!
//! <para>Data Control is a read model over four owners (weld map, QC evidence,
//! NDT requests, report documents). The rules that turn those facts into the
//! four derived columns the customer sees — Status, Error, Modified and NDT
//! Technician — live here so the grid, the Weld Summary and any export agree.
//! No IO and no clock: callers pass the timestamps and names they read.</para>

use chrono::{DateTime, Utc};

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
}
