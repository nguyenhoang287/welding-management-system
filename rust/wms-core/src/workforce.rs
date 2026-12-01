//! Pure workforce rules: task deadline buckets and attachment metadata validation.
//!
//! <para>No clock, database or filesystem is read here. The caller supplies the
//! local calendar day, matching `TaskDueRules.Bucket(dueDate, todayIso)` in .NET;
//! this keeps a test stable overnight and gives every reader one rule.</para>

use std::collections::BTreeMap;

use chrono::NaiveDate;
use sha2::{Digest, Sha256};
use wms_contract::workforce::TaskDueBucket;

pub const NEXT_7_DAYS_WINDOW: i64 = 7;
pub const DUE_FORMAT_HINT: &str = "Use a date like 2026-09-26 or 26/09/2026.";

pub struct TaskDueRules;

impl TaskDueRules {
    /// Parse ISO or the day-first forms accepted by `TaskDueRules.TryParseDueDate`.
    /// Invalid text is refused rather than guessed as another calendar day.
    pub fn try_parse_due_date(typed: Option<&str>) -> Option<NaiveDate> {
        let text = typed?.trim();
        if text.is_empty() {
            return None;
        }
        // TryParseExact("yyyy-MM-dd") refuses 2026-9-26; chrono %Y-%m-%d does
        // not. Enforce the padded shape before handing it to chrono.
        let padded = text.len() == 10
            && text.as_bytes()[4] == b'-'
            && text.as_bytes()[7] == b'-'
            && text
                .bytes()
                .enumerate()
                .all(|(index, byte)| index == 4 || index == 7 || byte.is_ascii_digit());
        if padded {
            if let Ok(date) = NaiveDate::parse_from_str(text, "%Y-%m-%d") {
                return Some(date);
            }
        }
        // DateOnly's `d`/`M` accept both one- and two-digit components.
        for format in ["%d/%m/%Y", "%d-%m-%Y", "%d.%m.%Y"] {
            if let Ok(date) = NaiveDate::parse_from_str(text, format) {
                return Some(date);
            }
        }
        // .NET's `yyyy` pattern is forgiving about a two-digit year. Its observed
        // calendar interpretation for 03/04/26 is year 26, not 2026; preserve that
        // behaviour instead of silently moving a task by two millennia.
        for separator in ['/', '-', '.'] {
            if let Some((year, month, day)) = parse_short_year_day_first(text, separator) {
                return NaiveDate::from_ymd_opt(year, month, day);
            }
        }
        None
    }

    /// The one deadline bucket. An unreadable deadline is never called overdue:
    /// it is not evidence that the task is late.
    pub fn bucket(due_date: Option<NaiveDate>, today: NaiveDate) -> TaskDueBucket {
        let Some(due) = due_date else {
            return TaskDueBucket::NoDate;
        };
        if due < today {
            TaskDueBucket::Overdue
        } else if due == today {
            TaskDueBucket::Today
        } else if (due - today).num_days() <= NEXT_7_DAYS_WINDOW {
            TaskDueBucket::Next7Days
        } else {
            TaskDueBucket::NoDate
        }
    }

    pub fn bucket_text(due_date: Option<&str>, today_iso: &str) -> TaskDueBucket {
        if due_date.is_none_or(|value| value.trim().is_empty()) {
            return TaskDueBucket::NoDate;
        }
        let (Some(due), Some(today)) = (
            NaiveDate::parse_from_str(due_date.unwrap_or_default().trim(), "%Y-%m-%d").ok(),
            NaiveDate::parse_from_str(today_iso.trim(), "%Y-%m-%d").ok(),
        ) else {
            return TaskDueBucket::Unreadable;
        };
        Self::bucket(Some(due), today)
    }

    pub fn is_overdue(due_date: Option<NaiveDate>, today: NaiveDate) -> bool {
        Self::bucket(due_date, today) == TaskDueBucket::Overdue
    }

    pub fn days_between(today: NaiveDate, due_date: Option<NaiveDate>) -> i64 {
        due_date.map(|due| (due - today).num_days()).unwrap_or(0)
    }

    pub fn rank(bucket: TaskDueBucket) -> i32 {
        match bucket {
            TaskDueBucket::Overdue => 0,
            TaskDueBucket::Today => 1,
            TaskDueBucket::Next7Days => 2,
            TaskDueBucket::Unreadable => 3,
            TaskDueBucket::NoDate => 4,
        }
    }
}

fn parse_short_year_day_first(text: &str, separator: char) -> Option<(i32, u32, u32)> {
    let mut parts = text.split(separator);
    let day = parts.next()?.parse::<u32>().ok()?;
    let month = parts.next()?.parse::<u32>().ok()?;
    let year = parts.next()?.parse::<i32>().ok()?;
    (parts.next().is_none() && (0..100).contains(&year)).then_some((year, month, day))
}

/// Task field validation, split so create and update can supply their current
/// values without duplicating the title and priority rules.
pub fn validate_task(
    title: Option<&str>,
    priority: Option<&str>,
) -> Result<(String, String), BTreeMap<String, String>> {
    let title = title.unwrap_or_default().trim();
    let priority = priority.unwrap_or("Normal").trim();
    let mut errors = BTreeMap::new();
    if title.is_empty() {
        errors.insert("title".into(), "Title is required.".into());
    }
    if !matches!(priority, "High" | "Normal" | "Low") {
        errors.insert(
            "priority".into(),
            "Priority must be High, Normal or Low.".into(),
        );
    }
    if errors.is_empty() {
        Ok((title.to_string(), priority.to_string()))
    } else {
        Err(errors)
    }
}

/// Parse and validate the inclusive ISO deadline range used by the Tasks list.
pub fn validate_task_range(
    from: Option<&str>,
    to: Option<&str>,
) -> Result<(Option<NaiveDate>, Option<NaiveDate>), BTreeMap<String, String>> {
    let mut errors = BTreeMap::new();
    let mut parse = |field: &str, value: Option<&str>| -> Option<NaiveDate> {
        let value = value.filter(|value| !value.trim().is_empty())?;
        match NaiveDate::parse_from_str(value.trim(), "%Y-%m-%d") {
            Ok(date) => Some(date),
            Err(_) => {
                errors.insert(
                    field.to_string(),
                    format!("{field} must be a valid date in YYYY-MM-DD format."),
                );
                None
            }
        }
    };
    let due_from = parse("from", from);
    let due_to = parse("to", to);
    if let (Some(from), Some(to)) = (due_from, due_to) {
        if from > to {
            errors.insert(
                "from".into(),
                "The start of the range must not be after its end.".into(),
            );
        }
    }
    if errors.is_empty() {
        Ok((due_from, due_to))
    } else {
        Err(errors)
    }
}

/// Metadata-only attachment validation. File bytes and blob storage are not
/// involved: a hash names existing immutable bytes and a path names a legacy file.
pub fn validate_attachment_create(
    welder_id: Option<i64>,
    certificate_id: Option<i64>,
    blob_sha256: Option<&str>,
    rel_path: Option<&str>,
) -> Result<(Option<String>, Option<String>), BTreeMap<String, String>> {
    let blob = clean(blob_sha256);
    let path = clean(rel_path);
    let mut errors = BTreeMap::new();
    if welder_id.is_none() && certificate_id.is_none() {
        errors.insert(
            "welderId".into(),
            "An attachment must belong to a welder or a certificate.".into(),
        );
    }
    if blob.is_none() && path.is_none() {
        errors.insert(
            "blobSha256".into(),
            "An attachment needs a blob hash or a relative path — there is no file without one of them."
                .into(),
        );
    }
    if blob.as_deref().is_some_and(|value| !is_sha256_hex(value)) {
        errors.insert(
            "blobSha256".into(),
            "The blob hash must be a SHA-256 in hexadecimal.".into(),
        );
    }
    if errors.is_empty() {
        Ok((blob, path))
    } else {
        Err(errors)
    }
}

/// Update keeps the .NET field-name quirk: its hash refusal is keyed by
/// `blobHash`, not the request/DTO field `blobSha256`.
pub fn validate_attachment_update_hash(
    blob_sha256: Option<&str>,
) -> Result<Option<String>, BTreeMap<String, String>> {
    let blob = clean(blob_sha256);
    if blob.as_deref().is_some_and(|value| !is_sha256_hex(value)) {
        Err([(
            "blobHash".into(),
            "The blob hash must be a SHA-256 in hexadecimal.".into(),
        )]
        .into_iter()
        .collect())
    } else {
        Ok(blob)
    }
}

pub fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64
        && value.bytes().all(|byte| {
            byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte) || (b'A'..=b'F').contains(&byte)
        })
}

/// `EvidenceRules.SanitizeFileBase`: strip a PDF suffix, fold unsafe runs to a
/// dash, then append six hex digits of the ORIGINAL value when folding changed
/// it. The digest is load-bearing: `ABC/1` and `ABC-1` must not share one path.
/// The caller supplies the all-unsafe fallback, keeping this rule clock-free.
pub fn sanitize_file_base(name: &str) -> String {
    sanitize_file_base_with_fallback(name, "cert")
}

/// The production variant of [`sanitize_file_base`]. .NET names an all-unsafe
/// input with its current Unix milliseconds; that clock belongs at this server
/// edge, not in the pure domain rule.
pub fn sanitize_file_base_with_fallback(name: &str, fallback: &str) -> String {
    // Byte slicing is only safe on a char boundary. A Vietnamese name such as
    // "Nguyễn Văn A" has a multi-byte character exactly where the suffix check
    // lands, and `name[len - 4..]` panicked the whole request. `get` makes a
    // non-boundary simply "no .pdf suffix".
    let raw = match name.len().checked_sub(4).and_then(|cut| name.get(cut..)) {
        Some(tail) if tail.eq_ignore_ascii_case(".pdf") => &name[..name.len() - 4],
        _ => name,
    };
    let mut folded = String::new();
    let mut in_unsafe_run = false;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-') {
            folded.push(ch);
            in_unsafe_run = false;
        } else if !in_unsafe_run {
            folded.push('-');
            in_unsafe_run = true;
        }
    }
    let folded = folded.trim_matches('-');
    // "." and ".." survive the safe-character run untouched, but a relative
    // path made only of dots is exactly what a later `base.join(rel_path)`
    // must never receive. It is not a name; use the caller's fallback.
    if folded.is_empty() || folded.chars().all(|ch| ch == '.') {
        fallback.to_string()
    } else if folded == raw {
        folded.to_string()
    } else {
        let digest = Sha256::digest(raw.as_bytes());
        format!("{folded}-{}", hex::encode(&digest[..3]))
    }
}

/// `EvidenceRules.PhotoBaseFor`: identity number when known, roster id otherwise.
pub fn photo_base_for(welder_id: i64, id_number: Option<&str>) -> String {
    id_number
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("W-{welder_id}"))
}

pub fn clean(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn iso_due_date_requires_padded_month_and_day() {
        assert!(TaskDueRules::try_parse_due_date(Some("2026-09-26")).is_some());
        assert!(TaskDueRules::try_parse_due_date(Some("2026-9-26")).is_none());
        assert!(TaskDueRules::try_parse_due_date(Some("26/09/2026")).is_some());
    }

    fn date(day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 11, day).unwrap()
    }

    #[test]
    fn due_bucket_boundaries_match_dotnet() {
        let today = date(29);
        assert_eq!(TaskDueRules::bucket(None, today), TaskDueBucket::NoDate);
        assert_eq!(
            TaskDueRules::bucket(Some(date(28)), today),
            TaskDueBucket::Overdue
        );
        assert_eq!(
            TaskDueRules::bucket(Some(today), today),
            TaskDueBucket::Today
        );
        assert_eq!(
            TaskDueRules::bucket(Some(date(30)), today),
            TaskDueBucket::Next7Days
        );
        let december_sixth = NaiveDate::from_ymd_opt(2026, 12, 6).unwrap();
        assert_eq!(
            TaskDueRules::bucket(Some(december_sixth), today),
            TaskDueBucket::Next7Days
        );
        assert_eq!(
            TaskDueRules::bucket(Some(date(6)), today),
            TaskDueBucket::Overdue
        );
        let seven_days_later = today + chrono::Duration::days(7);
        assert_eq!(
            TaskDueRules::bucket(Some(seven_days_later), today),
            TaskDueBucket::Next7Days
        );
        assert_eq!(
            TaskDueRules::bucket(Some(seven_days_later + chrono::Duration::days(1)), today),
            TaskDueBucket::NoDate
        );
    }

    #[test]
    fn unreadable_dates_are_not_overdue() {
        assert_eq!(
            TaskDueRules::bucket_text(Some("29/11/2026"), "2026-11-29"),
            TaskDueBucket::Unreadable
        );
        assert_eq!(
            TaskDueRules::bucket_text(Some("2026-11-28"), "29/11/2026"),
            TaskDueBucket::Unreadable
        );
        assert_eq!(
            TaskDueRules::bucket_text(None, "2026-11-29"),
            TaskDueBucket::NoDate
        );
        assert_eq!(
            TaskDueRules::bucket_text(Some("2026-11-28"), "2026-11-29"),
            TaskDueBucket::Overdue
        );
    }

    #[test]
    fn day_first_input_is_accepted_but_never_guessed() {
        for text in ["2026-11-29", "29/11/2026", "29-11-2026", "29.11.2026"] {
            let parsed = TaskDueRules::try_parse_due_date(Some(text));
            assert_eq!(
                parsed.map(|date| date.format("%Y-%m-%d").to_string()),
                Some("2026-11-29".into()),
                "day-first input: {text}"
            );
        }
        assert_eq!(
            TaskDueRules::try_parse_due_date(Some("03/04/2026")),
            NaiveDate::from_ymd_opt(2026, 4, 3)
        );
        assert_eq!(
            TaskDueRules::try_parse_due_date(Some("03/04/26")),
            NaiveDate::from_ymd_opt(26, 4, 3)
        );
        for text in ["", "31/02/2026", "nonsense"] {
            assert_eq!(TaskDueRules::try_parse_due_date(Some(text)), None);
        }
    }

    #[test]
    fn task_validation_and_range_errors_name_the_field() {
        let errors = validate_task(Some("  "), Some("urgent")).unwrap_err();
        assert_eq!(errors["title"], "Title is required.");
        assert_eq!(errors["priority"], "Priority must be High, Normal or Low.");
        assert_eq!(
            validate_task(Some(" Work "), Some(" High ")).unwrap(),
            ("Work".into(), "High".into())
        );

        assert_eq!(
            validate_task_range(Some("2026-11-01"), Some("2026-11-29"))
                .unwrap()
                .1,
            Some(date(29))
        );
        assert!(
            validate_task_range(Some("bad"), None)
                .unwrap_err()
                .contains_key("from")
        );
        assert!(
            validate_task_range(Some("2026-11-30"), Some("2026-11-01"))
                .unwrap_err()
                .contains_key("from")
        );
    }

    #[test]
    fn attachment_hash_validation_keeps_the_update_field_quirk() {
        let hash = "0123456789abcdef".repeat(4);
        assert!(is_sha256_hex(&hash));
        assert!(is_sha256_hex(&hash.to_uppercase()));
        assert!(!is_sha256_hex("0123"));
        assert!(!is_sha256_hex(&"g".repeat(64)));
        let create = validate_attachment_create(None, None, Some("bad"), None).unwrap_err();
        assert!(create.contains_key("welderId"));
        assert!(create.contains_key("blobSha256"));
        let update = validate_attachment_update_hash(Some("bad")).unwrap_err();
        assert_eq!(update.keys().collect::<Vec<_>>(), vec!["blobHash"]);
    }

    #[test]
    fn safe_paths_keep_distinct_lossy_inputs_distinct() {
        assert_eq!(sanitize_file_base("cert-12.PdF"), "cert-12");
        assert_eq!(sanitize_file_base("a/-b"), "a--b-6e0660");
        assert_eq!(
            sanitize_file_base_with_fallback("///", "cert-123"),
            "cert-123"
        );
        // Dot-only names are the one relative path the safe-character set kept.
        assert_eq!(
            sanitize_file_base_with_fallback("..", "cert-123"),
            "cert-123"
        );
        assert_eq!(
            sanitize_file_base_with_fallback(".", "cert-123"),
            "cert-123"
        );
        assert_eq!(
            sanitize_file_base_with_fallback("...", "cert-123"),
            "cert-123"
        );
        assert_eq!(
            sanitize_file_base("../../secret.pdf"),
            "..-..-secret-7cc50a"
        );
        assert_ne!(sanitize_file_base("ABC/1"), sanitize_file_base("ABC-1"));
        assert!(!sanitize_file_base("ABC/1").contains('/'));
        assert_eq!(photo_base_for(12, Some(" 001234 ")), "001234");
        assert_eq!(photo_base_for(12, None), "W-12");
    }

    #[test]
    fn a_multibyte_name_is_folded_not_panicked() {
        // The four-character suffix check used to slice by BYTE. The cut landed
        // inside 'ă' for this very ordinary Vietnamese name.
        let folded = sanitize_file_base("Nguyễn Văn A");
        assert!(folded.starts_with("Nguy-n-V-n-A-"), "{folded}");
        assert!(folded.is_ascii(), "{folded}");
        let other = sanitize_file_base("Chứng chỉ A");
        assert!(other.starts_with("Ch-ng-ch-A-"), "{other}");
        // A real .pdf suffix on a multibyte name still strips cleanly, so the
        // digest is taken over the same base as the suffix-free call.
        assert_eq!(
            sanitize_file_base("Nguyễn Văn A.pdf"),
            sanitize_file_base("Nguyễn Văn A")
        );
    }
}
