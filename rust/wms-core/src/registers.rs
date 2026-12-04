//! The pure write rules of the four model-B registers — welder, certificate,
//! drawing, project.
//!
//! <para>Ported from `WMS.Domain` (`WelderName`, `CccdRules`, `CertRules`,
//! `OriginText`, `DrawingRules`) and the width rule of `ProjectsService`. No IO
//! lives here: every function answers "may this row be written, and what is
//! wrong with it", so the Rust server and any other client run exactly the law
//! the .NET server runs. The tests are ported from `WMS.Domain.Tests`.</para>

use std::collections::BTreeMap;

use chrono::{Datelike, Local, NaiveDate};

// ------------------------------------------------------------- welder name

/// The ONLY path a new person's name may take into the database — the port of
/// `WelderName.NormalizeName`. NFD-decompose, strip combining marks, map đ/Đ
/// (they have no canonical decomposition), collapse whitespace, uppercase.
///
/// <para>.NET strips the whole `NonSpacingMark` category. Every mark the
/// Vietnamese alphabet can produce — and every mark of Latin-script languages
/// generally — decomposes into the Combining Diacritical Marks block
/// (U+0300–U+036F, horn U+031B included); the marks outside that block belong
/// to scripts whose characters this roster's normalization would leave
/// untouched in their base form anyway. Stripping this block is what the rule
/// does for every input the register accepts.</para>
pub fn normalize_welder_name(raw: &str) -> String {
    use unicode_normalization::UnicodeNormalization;

    let stripped: String = raw
        .nfd()
        .filter(|ch| !('\u{0300}'..='\u{036F}').contains(ch))
        .collect();
    // .NET recomposes to FormC before the đ mapping; after the strip nothing is
    // left to recompose, but the step is kept so the pipeline stays readable
    // against the source it ports.
    let recomposed = stripped.nfc().collect::<String>();
    recomposed
        .replace('đ', "d")
        .replace('Đ', "D")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_uppercase()
}

// ----------------------------------------------------------- welder status

pub const WELDER_STATUS_ACTIVE: &str = "Active";
pub const WELDER_STATUS_INACTIVE: &str = "Inactive";
pub const WELDER_STATUS_BLACKLIST: &str = "Blacklist";
pub const WELDER_STATUS_DEFAULT: &str = WELDER_STATUS_ACTIVE;

/// The three states a welder can be in. An unknown state is refused rather
/// than stored: a status nobody recognises silently drops out of every filter.
pub fn is_known_welder_status(value: Option<&str>) -> bool {
    matches!(
        value,
        Some(WELDER_STATUS_ACTIVE) | Some(WELDER_STATUS_INACTIVE) | Some(WELDER_STATUS_BLACKLIST)
    )
}

// ------------------------------------------------------------------- cccd

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CccdSeverity {
    Ok,
    Warn,
    Error,
}

/// The verdict on one ID number — the port of `CccdRules.Inspect`. ADVISORY
/// only: a malformed number never blocks the write, it explains itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CccdCheck {
    pub raw: String,
    pub structurally_valid: bool,
    pub province_code: Option<String>,
    pub birth_year: Option<i32>,
    pub conflicts: Vec<String>,
    pub derivable: Vec<String>,
    pub severity: CccdSeverity,
}

impl CccdCheck {
    /// Anything not shaped like a 12-digit CCCD (empty, 9-digit CMND, passport)
    /// is "unknown" and passes — pre-2021 CMND numbers have no such structure.
    fn unknown(raw: &str) -> Self {
        Self {
            raw: raw.to_string(),
            structurally_valid: false,
            province_code: None,
            birth_year: None,
            conflicts: Vec::new(),
            derivable: Vec::new(),
            severity: CccdSeverity::Ok,
        }
    }
}

pub const CCCD_LENGTH: usize = 12;

pub fn looks_like_cccd(value: Option<&str>) -> bool {
    let value = value.unwrap_or_default().trim();
    value.len() == CCCD_LENGTH && value.bytes().all(|byte| byte.is_ascii_digit())
}

/// Century/gender digit → (century, sex). The digit-4 table of the real CCCD.
fn century_sex(digit: u8) -> Option<(i32, &'static str)> {
    match digit {
        0 => Some((19, "male")),
        1 => Some((19, "female")),
        2 => Some((20, "male")),
        3 => Some((20, "female")),
        4 => Some((21, "male")),
        5 => Some((21, "female")),
        _ => None,
    }
}

/// Inspect an ID number, optionally cross-checking against a DOB (ISO date or
/// bare year). Only a number that LOOKS like a 12-digit CCCD and then
/// disagrees with itself is worth an error; other document kinds are "unknown"
/// and warned about never.
pub fn cccd_inspect(value: Option<&str>, dob: Option<&str>) -> CccdCheck {
    let raw = value.unwrap_or_default().trim().to_string();
    if !looks_like_cccd(Some(&raw)) {
        return CccdCheck::unknown(&raw);
    }

    let century_sex_digit = raw.as_bytes()[3] - b'0';
    let province_code = raw[..3].to_string();
    let two_digit_year: i32 = raw[4..6].parse().expect("two digits parse");

    let Some((century, _sex)) = century_sex(century_sex_digit) else {
        return CccdCheck {
            structurally_valid: false,
            province_code: Some(province_code),
            conflicts: vec![format!(
                "digit 4 ({century_sex_digit}) is not a known century/gender code"
            )],
            severity: CccdSeverity::Warn,
            raw,
            birth_year: None,
            derivable: Vec::new(),
        };
    };

    let birth_year = century * 100 + two_digit_year;
    let check = CccdCheck {
        raw,
        structurally_valid: true,
        province_code: Some(province_code),
        birth_year: Some(birth_year),
        conflicts: Vec::new(),
        derivable: Vec::new(),
        severity: CccdSeverity::Ok,
    };

    let Some(dob_year) = parse_dob_year(dob) else {
        return CccdCheck {
            derivable: vec![format!(
                "birth year {birth_year} (exact day/month still needed)"
            )],
            ..check
        };
    };

    if dob_year != birth_year {
        return CccdCheck {
            conflicts: vec![format!(
                "CCCD encodes birth year {birth_year} but DOB says {dob_year}"
            )],
            severity: CccdSeverity::Error,
            ..check
        };
    }
    check
}

fn parse_dob_year(dob: Option<&str>) -> Option<i32> {
    let dob = dob?.trim();
    // `get` rather than a byte slice: four bytes can end inside a multi-byte
    // character ("20年"), and indexing there panics. A non-ASCII date has no
    // four-digit year to read, so None is the honest answer.
    let year: i32 = dob.get(..4)?.parse().ok()?;
    (1900..=2100).contains(&year).then_some(year)
}

// ----------------------------------------------------------------- origins

pub const ORIGIN_PRE_QUALIFIED: &str = "Pre-Qualified";
pub const ORIGIN_NEW_QUALIFIED: &str = "New Qualified";
pub const ORIGIN_RE_QUALIFIED: &str = "Re-Qualified";
pub const ORIGIN_DEFAULT: &str = ORIGIN_NEW_QUALIFIED;

/// The normaliser `OriginText` compares through: lowercase, then every run of
/// `.`, whitespace, `_` or `-` collapses to one space. "Pre-Qualified",
/// "Pre. Qualified" and "pre qualified" are therefore one label.
fn normalise_origin(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut in_run = false;
    for ch in value.trim().chars() {
        if matches!(ch, '.' | '_' | '-' | ' ' | '\t' | '\n' | '\r') {
            in_run = true;
        } else {
            // Only separate two words. A leading separator used to push a space
            // into an empty buffer, so "-Pre-Qualified" normalised to
            // " pre qualified" — no canonical label matched, and the caller's
            // default silently turned a Pre-Qualified certificate into a New
            // Qualified one (and applied the wrong validity rule).
            if in_run && !out.is_empty() {
                out.push(' ');
            }
            in_run = false;
            out.extend(ch.to_lowercase());
        }
    }
    out
}

/// The canonical DB label, or `None` when the text says nothing this app
/// knows. The caller decides the fallback (`ORIGIN_DEFAULT`), exactly like the
/// `?? OriginText.Default` the .NET service applies.
pub fn origin_canonical(value: Option<&str>) -> Option<&'static str> {
    let key = normalise_origin(value?);
    match key.as_str() {
        "pre qualified" => Some(ORIGIN_PRE_QUALIFIED),
        "re qualified" => Some(ORIGIN_RE_QUALIFIED),
        "new qualified" => Some(ORIGIN_NEW_QUALIFIED),
        _ => None,
    }
}

// ------------------------------------------------------------ cert rules

pub const CERT_EXPIRING_SOON_DAYS: i32 = 30;
pub const CERT_VALIDITY_DAYS: i32 = 180;

/// `DateOnly.AddYears` on the .NET side clamps 29 Feb to 28 Feb (reviewed
/// deviation D03 from the TS source, which rolls it to 1 Mar).
pub fn cert_add_years(date: NaiveDate, years: i32) -> NaiveDate {
    let target_year = date.year() + years;
    match date.with_year(target_year) {
        Some(same_day) => same_day,
        None => {
            // The only day `with_year` can refuse is 29 Feb in a non-leap
            // target year; the rule clamps it to 28 Feb (D03).
            NaiveDate::from_ymd_opt(target_year, 2, 28).expect("28 Feb is always a date")
        }
    }
}

pub fn cert_add_days(date: NaiveDate, days: i64) -> NaiveDate {
    date + chrono::Duration::days(days)
}

/// The Valid Until the policy requires for a qualification EARNED here: date
/// of test + 180 days, exactly.
pub fn cert_policy_valid_until(date_of_test: NaiveDate) -> NaiveDate {
    cert_add_days(date_of_test, i64::from(CERT_VALIDITY_DAYS))
}

/// A `Pre-Qualified` certificate was earned elsewhere, and this system's
/// opinion of it does not change it.
pub fn cert_is_policy_measured(origin: Option<&str>) -> bool {
    origin != Some(ORIGIN_PRE_QUALIFIED)
}

/// Why a Valid Until does not satisfy the policy, or `None` when it does. The
/// date-before-the-test case is answered FIRST: telling somebody their expiry
/// is "not 180 days after the test" when it is actually before the test sends
/// them off to fix the wrong thing.
pub fn cert_valid_until_problem(
    date_of_test: NaiveDate,
    valid_until: NaiveDate,
    origin: Option<&str>,
) -> Option<String> {
    if valid_until < date_of_test {
        return Some("Valid until must be on or after the date of test.".into());
    }
    if !cert_is_policy_measured(origin) {
        return None;
    }
    let expected = cert_policy_valid_until(date_of_test);
    (valid_until != expected).then(|| {
        format!(
            "Valid until must be {} days after the date of test ({}).",
            CERT_VALIDITY_DAYS,
            expected.format("%Y-%m-%d")
        )
    })
}

/// `to − from`, in whole calendar days.
pub fn cert_days_between(from: NaiveDate, to: NaiveDate) -> i64 {
    (to - from).num_days()
}

/// Certificate-number prefix → issuing body validity, read off the real
/// certificates: INY-CER = Bureau Veritas +3y, VTU = Lloyd's Register +2y.
/// A suggestion for new input only — never a reason to edit an existing expiry.
pub fn cert_issuer_validity_years(cert_no: Option<&str>) -> Option<(&'static str, i32)> {
    let s = cert_no.unwrap_or_default().trim().to_uppercase();
    if s.starts_with("INY-CER") {
        return Some(("Bureau Veritas", 3));
    }
    if s.starts_with("VTU") {
        return Some(("Lloyd's Register", 2));
    }
    None
}

/// The standing of a certificate row, in the precedence the SQL CASE of the
/// read endpoints applies: Superseded > Expired > Expiring Soon > Active. The
/// write path serves the same labels so a freshly written row answers with the
/// status its own list will show.
pub fn cert_computed_status(
    valid_until: NaiveDate,
    superseded_by: Option<i64>,
    today: NaiveDate,
) -> &'static str {
    if superseded_by.is_some() {
        return "Superseded";
    }
    let days = cert_days_between(today, valid_until);
    if days < 0 {
        "Expired"
    } else if days <= i64::from(CERT_EXPIRING_SOON_DAYS) {
        "Expiring Soon"
    } else {
        "Active"
    }
}

/// The local calendar day the write path computes standings on — the same
/// clock the read endpoints' SQL uses (`Local.now()`), so a row written and
/// then listed cannot disagree about what day it is.
pub fn today_local() -> NaiveDate {
    Local::now().date_naive()
}

// ---------------------------------------------------------- drawing rules

pub const DRAWING_STATUS_CURRENT: &str = "Current";
pub const DRAWING_STATUS_SUPERSEDED: &str = "Superseded";
pub const DRAWING_STATUS_VOID: &str = "Void";
pub const DRAWING_STATUS_FOR_CONSTRUCTION: &str = "ForConstruction";
pub const DRAWING_STATUS_FOR_REVIEW: &str = "ForReview";

pub const DRAWING_STATUSES: [&str; 5] = [
    DRAWING_STATUS_CURRENT,
    DRAWING_STATUS_SUPERSEDED,
    DRAWING_STATUS_VOID,
    DRAWING_STATUS_FOR_CONSTRUCTION,
    DRAWING_STATUS_FOR_REVIEW,
];

const MAX_NUMBER_LENGTH: usize = 120;
const MAX_REVISION_LENGTH: usize = 32;
const MAX_TITLE_LENGTH: usize = 200;
const MAX_DISCIPLINE_LENGTH: usize = 60;
const MAX_NOTES_LENGTH: usize = 2000;

pub struct DrawingFields<'a> {
    pub number: Option<&'a str>,
    pub revision: Option<&'a str>,
    pub title: Option<&'a str>,
    pub discipline: Option<&'a str>,
    pub status: Option<&'a str>,
    pub notes: Option<&'a str>,
    pub supersedes_id: Option<i64>,
    pub self_id: i64,
}

/// Everything wrong with a drawing about to be written. The keys are the
/// client field names; empty means the row is acceptable. A revision may not
/// supersede ITSELF — longer cycles are the caller's, because they need the
/// stored chain.
pub fn drawing_validate(fields: DrawingFields<'_>) -> BTreeMap<String, String> {
    let DrawingFields {
        number,
        revision,
        title,
        discipline,
        status,
        notes,
        supersedes_id,
        self_id,
    } = fields;
    let mut errors = BTreeMap::new();

    let the_number = number.unwrap_or_default().trim();
    if the_number.is_empty() {
        errors.insert("number".into(), "Number is required.".into());
    } else if the_number.chars().count() > MAX_NUMBER_LENGTH {
        errors.insert(
            "number".into(),
            format!("Number must be {MAX_NUMBER_LENGTH} characters or fewer."),
        );
    }

    let rev = revision.unwrap_or_default().trim();
    if rev.chars().count() > MAX_REVISION_LENGTH {
        errors.insert(
            "revision".into(),
            format!("Revision must be {MAX_REVISION_LENGTH} characters or fewer."),
        );
    }

    if title.unwrap_or_default().trim().chars().count() > MAX_TITLE_LENGTH {
        errors.insert(
            "title".into(),
            format!("Title must be {MAX_TITLE_LENGTH} characters or fewer."),
        );
    }

    if discipline.unwrap_or_default().trim().chars().count() > MAX_DISCIPLINE_LENGTH {
        errors.insert(
            "discipline".into(),
            format!("Discipline must be {MAX_DISCIPLINE_LENGTH} characters or fewer."),
        );
    }

    let the_status = status.unwrap_or(DRAWING_STATUS_CURRENT).trim();
    if !DRAWING_STATUSES.contains(&the_status) {
        errors.insert(
            "status".into(),
            format!("Status must be one of: {}.", DRAWING_STATUSES.join(", ")),
        );
    }

    if notes.unwrap_or_default().trim().chars().count() > MAX_NOTES_LENGTH {
        errors.insert(
            "notes".into(),
            format!("Notes must be {MAX_NOTES_LENGTH} characters or fewer."),
        );
    }

    if let Some(target) = supersedes_id
        && self_id != 0
        && target == self_id
    {
        errors.insert(
            "supersedesId".into(),
            "A revision cannot supersede itself.".into(),
        );
    }

    errors
}

// ---------------------------------------------------------- project rules

/// The body of "create a project": the code is the identity every other table
/// points at, and a container built casually is a container somebody has to
/// dismantle with real data inside it.
pub fn project_validate_code(code: Option<&str>) -> BTreeMap<String, String> {
    let mut errors = BTreeMap::new();
    let code = code.unwrap_or_default().trim();
    if code.is_empty() {
        errors.insert("code".into(), "Code is required.".into());
    } else if code.chars().count() > 40 {
        errors.insert("code".into(), "Code must be 40 characters or fewer.".into());
    }
    errors
}

/// The auto-numbering widths: an entry id is `id_prefix` + a zero-padded
/// counter `id_width` digits wide, and a certificate number the same way.
pub fn project_validate_widths(
    id_width: Option<i32>,
    cert_no_width: Option<i32>,
) -> BTreeMap<String, String> {
    let mut errors = BTreeMap::new();
    if let Some(width) = id_width
        && !(1..=12).contains(&width)
    {
        errors.insert(
            "idWidth".into(),
            "The id width must be between 1 and 12 digits.".into(),
        );
    }
    if let Some(width) = cert_no_width
        && !(1..=12).contains(&width)
    {
        errors.insert(
            "certNoWidth".into(),
            "The certificate number width must be between 1 and 12 digits.".into(),
        );
    }
    errors
}

// ---------------------------------------------- custom field values (extra)

/// The custom values of one row, checked against the project's field set — the
/// port of `EntityFieldSetRules.ValidateExtra`. `entity` is the canonical block
/// name ("Material", "Drawing"). A key the set does not define is refused: the
/// row's extra values are not a place to smuggle untyped data past the
/// definitions. Empty errors means the values are acceptable.
pub fn validate_extra(
    field_sets: Option<&serde_json::Value>,
    entity: &str,
    extra: Option<&serde_json::Map<String, serde_json::Value>>,
) -> BTreeMap<String, String> {
    use serde_json::Value;

    let mut errors = BTreeMap::new();
    let Some(extra) = extra else {
        return errors;
    };
    if extra.is_empty() {
        return errors;
    }

    // First definition wins: a stored blob can carry two custom defs differing
    // only by case, and a rule that crashed on that would take the write down
    // with it (500 instead of an envelope).
    let mut defined: BTreeMap<String, String> = BTreeMap::new();
    if let Some(fields) = field_sets
        .and_then(|sets| sets.get(entity))
        .and_then(|block| block.get("customFields"))
        .and_then(Value::as_array)
    {
        for field in fields {
            let Some(key) = field.get("key").and_then(Value::as_str) else {
                continue;
            };
            let type_ = field
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("Text")
                .to_string();
            defined.entry(key.to_lowercase()).or_insert(type_);
        }
    }

    for (key, value) in extra {
        let Some(type_) = defined.get(&key.to_lowercase()) else {
            errors.insert(
                format!("extra.{key}"),
                format!("'{key}' is not a column this project has defined."),
            );
            continue;
        };
        match type_.as_str() {
            "Number" if !value.is_number() && !value.is_null() => {
                errors.insert(
                    format!("extra.{key}"),
                    format!("'{key}' holds a number; that value is not one."),
                );
            }
            "Date" if value.is_string() && !is_iso_date(value.as_str().unwrap_or_default()) => {
                errors.insert(
                    format!("extra.{key}"),
                    format!(
                        "'{key}' holds a date (yyyy-MM-dd); '{}' is not one.",
                        value.as_str().unwrap_or_default()
                    ),
                );
            }
            "Date" if !value.is_string() && !value.is_null() => {
                errors.insert(
                    format!("extra.{key}"),
                    format!("'{key}' holds a date written as text."),
                );
            }
            _ => {}
        }
    }
    errors
}

/// A date in the shape the exports write: `yyyy-MM-dd`, all ten characters.
/// chrono's own pattern parser would take "2026-2-3" — .NET's `TryParseExact`
/// refuses it, so the extra shape check keeps the two servers honest about the
/// same strings.
pub fn is_iso_date(text: &str) -> bool {
    let bytes = text.as_bytes();
    if bytes.len() != 10
        || !bytes[0..4].iter().all(u8::is_ascii_digit)
        || bytes[4] != b'-'
        || !bytes[5..7].iter().all(u8::is_ascii_digit)
        || bytes[7] != b'-'
        || !bytes[8..10].iter().all(u8::is_ascii_digit)
    {
        return false;
    }
    NaiveDate::parse_from_str(text, "%Y-%m-%d").is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // Ported from WMS.Domain.Tests/Names/NamesTests.cs
    #[test]
    fn normalize_name_matches_names_ts() {
        assert_eq!(normalize_welder_name("Nguyễn Văn Dũng"), "NGUYEN VAN DUNG");
        assert_eq!(normalize_welder_name("Đặng Thị Hằng"), "DANG THI HANG");
        // lowercase đ has no NFD decomposition either
        assert_eq!(normalize_welder_name("đặng tuyệt vời"), "DANG TUYET VOI");
        assert_eq!(normalize_welder_name("PHẠM ANH VŨ"), "PHAM ANH VU");
        assert_eq!(
            normalize_welder_name("  TRẦN   MINH  TRIẾT "),
            "TRAN MINH TRIET"
        );
        assert_eq!(normalize_welder_name("LÊ QUANG \t KHÔI"), "LE QUANG KHOI");
        assert_eq!(normalize_welder_name("123 Check"), "123 CHECK");
    }

    // ---------------------------------------------------------------- cccd

    #[test]
    fn twelve_digit_cccd_decodes_century_sex_year() {
        let check = cccd_inspect(Some("001085012345"), Some("1985-01-01"));
        assert!(check.structurally_valid);
        assert_eq!(check.province_code.as_deref(), Some("001"));
        assert_eq!(check.birth_year, Some(1985));
        assert_eq!(check.severity, CccdSeverity::Ok);
    }

    #[test]
    fn digit4_unknown_code_warns() {
        let check = cccd_inspect(Some("001923456789"), Some("1985-01-01"));
        assert_eq!(check.severity, CccdSeverity::Warn);
        assert_eq!(
            check.conflicts,
            vec!["digit 4 (9) is not a known century/gender code"]
        );
    }

    #[test]
    fn dob_mismatch_is_error() {
        let check = cccd_inspect(Some("001085012345"), Some("1990-01-01"));
        assert_eq!(check.severity, CccdSeverity::Error);
        assert!(check.conflicts[0].contains("1985"));
    }

    #[test]
    fn dob_match_is_ok_and_no_derivable() {
        let check = cccd_inspect(Some("001085012345"), Some("1985-06-15"));
        assert_eq!(check.severity, CccdSeverity::Ok);
        assert!(check.derivable.is_empty());
    }

    #[test]
    fn missing_dob_derives_birth_year() {
        let check = cccd_inspect(Some("001085012345"), None);
        assert_eq!(
            check.derivable,
            vec!["birth year 1985 (exact day/month still needed)"]
        );
    }

    #[test]
    fn non_cccd_values_are_unknown_and_pass() {
        for value in [
            None,
            Some(""),
            Some("012345678"),
            Some("0123456789"),
            Some("abcdefgh1234"),
        ] {
            let check = cccd_inspect(value, Some("1985-01-01"));
            assert!(!check.structurally_valid, "{value:?}");
            assert_eq!(check.severity, CccdSeverity::Ok);
            assert!(check.conflicts.is_empty());
        }
    }

    #[test]
    fn leading_zero_identity_is_preserved() {
        assert_eq!(cccd_inspect(Some("001085012345"), None).raw, "001085012345");
    }

    // -------------------------------------------------------------- origin

    #[test]
    fn canonical_origin_accepts_the_three_labels_in_any_spelling() {
        assert_eq!(
            origin_canonical(Some("Pre-Qualified")),
            Some(ORIGIN_PRE_QUALIFIED)
        );
        // legacy spelling with a separator run
        assert_eq!(
            origin_canonical(Some("Pre. Qualified")),
            Some(ORIGIN_PRE_QUALIFIED)
        );
        assert_eq!(
            origin_canonical(Some("pre qualified")),
            Some(ORIGIN_PRE_QUALIFIED)
        );
        assert_eq!(
            origin_canonical(Some("PRE-QUALIFIED")),
            Some(ORIGIN_PRE_QUALIFIED)
        );
        assert_eq!(
            origin_canonical(Some("New Qualified")),
            Some(ORIGIN_NEW_QUALIFIED)
        );
        assert_eq!(
            origin_canonical(Some("new_qualified")),
            Some(ORIGIN_NEW_QUALIFIED)
        );
        assert_eq!(
            origin_canonical(Some("Re-Qualified")),
            Some(ORIGIN_RE_QUALIFIED)
        );
        assert_eq!(
            origin_canonical(Some("re qualified")),
            Some(ORIGIN_RE_QUALIFIED)
        );
        // Unknown text says nothing — the CALLER applies ORIGIN_DEFAULT.
        assert_eq!(origin_canonical(Some("garbage")), None);
        assert_eq!(origin_canonical(Some("")), None);
        assert_eq!(origin_canonical(None), None);
        // A LEADING separator must not become a leading space: that made the
        // label unknown and let the caller default a Pre-Qualified certificate
        // to New Qualified, with the wrong validity rule.
        for spelling in [
            "-Pre-Qualified",
            " Pre-Qualified",
            "_Pre_Qualified",
            ".Pre.Qualified",
        ] {
            assert_eq!(
                origin_canonical(Some(spelling)),
                Some(ORIGIN_PRE_QUALIFIED),
                "{spelling}"
            );
        }
    }

    #[test]
    fn policy_measurement_depends_on_the_origin_label() {
        assert!(!cert_is_policy_measured(Some(ORIGIN_PRE_QUALIFIED)));
        assert!(cert_is_policy_measured(Some(ORIGIN_DEFAULT)));
        assert!(cert_is_policy_measured(None));
    }

    // --------------------------------------------------------- cert rules

    #[test]
    fn policy_valid_until_is_test_plus_180_days() {
        let test = NaiveDate::from_ymd_opt(2026, 1, 15).unwrap();
        assert_eq!(cert_policy_valid_until(test).to_string(), "2026-07-14");
    }

    #[test]
    fn valid_until_problem_accepts_exactly_the_policy_date() {
        let test = NaiveDate::from_ymd_opt(2026, 1, 15).unwrap();
        let policy = cert_policy_valid_until(test);
        assert_eq!(
            cert_valid_until_problem(test, policy, Some(ORIGIN_NEW_QUALIFIED)),
            None
        );
        assert_eq!(
            cert_valid_until_problem(test, policy, Some(ORIGIN_RE_QUALIFIED)),
            None
        );
        assert_eq!(cert_valid_until_problem(test, policy, None), None);
    }

    #[test]
    fn valid_until_problem_refuses_a_date_two_years_out() {
        let problem = cert_valid_until_problem(
            NaiveDate::from_ymd_opt(2026, 1, 15).unwrap(),
            NaiveDate::from_ymd_opt(2028, 1, 15).unwrap(),
            Some(ORIGIN_NEW_QUALIFIED),
        )
        .expect("a policy breach is a problem");
        assert!(problem.contains("180"));
        assert!(problem.contains("2026-07-14"));
    }

    #[test]
    fn a_date_before_the_test_names_that_problem_first() {
        let problem = cert_valid_until_problem(
            NaiveDate::from_ymd_opt(2026, 1, 15).unwrap(),
            NaiveDate::from_ymd_opt(2025, 1, 15).unwrap(),
            Some(ORIGIN_NEW_QUALIFIED),
        )
        .expect("before the test is a problem");
        assert_eq!(problem, "Valid until must be on or after the date of test.");
    }

    #[test]
    fn pre_qualified_is_not_measured_by_this_systems_policy() {
        let test = NaiveDate::from_ymd_opt(2026, 1, 15).unwrap();
        assert_eq!(
            cert_valid_until_problem(
                test,
                NaiveDate::from_ymd_opt(2028, 1, 15).unwrap(),
                Some(ORIGIN_PRE_QUALIFIED)
            ),
            None
        );
    }

    #[test]
    fn add_years_clamps_feb29_to_feb28_d03() {
        // TS setFullYear rolls 2024-02-29 +1y to 2025-03-01; native clamps.
        assert_eq!(
            cert_add_years(NaiveDate::from_ymd_opt(2024, 2, 29).unwrap(), 1).to_string(),
            "2025-02-28"
        );
        assert_eq!(
            cert_add_years(NaiveDate::from_ymd_opt(2024, 2, 29).unwrap(), 3).to_string(),
            "2027-02-28"
        );
    }

    #[test]
    fn add_years_normal_dates_unchanged() {
        assert_eq!(
            cert_add_years(NaiveDate::from_ymd_opt(2026, 3, 8).unwrap(), 3).to_string(),
            "2029-03-08"
        );
        assert_eq!(
            cert_add_years(NaiveDate::from_ymd_opt(2024, 2, 29).unwrap(), 4).to_string(),
            "2028-02-29"
        );
    }

    #[test]
    fn days_between_local_calendar() {
        let from = NaiveDate::from_ymd_opt(2026, 9, 5).unwrap();
        assert_eq!(
            cert_days_between(from, NaiveDate::from_ymd_opt(2026, 10, 5).unwrap()),
            30
        );
        assert_eq!(
            cert_days_between(from, NaiveDate::from_ymd_opt(2026, 9, 4).unwrap()),
            -1
        );
    }

    #[test]
    fn issuer_validity_years_matches_source() {
        assert_eq!(
            cert_issuer_validity_years(Some("INY-CER.26.1126")),
            Some(("Bureau Veritas", 3))
        );
        assert_eq!(
            cert_issuer_validity_years(Some("iny-cer.x")),
            Some(("Bureau Veritas", 3))
        );
        assert_eq!(
            cert_issuer_validity_years(Some("VTU 12345")),
            Some(("Lloyd's Register", 2))
        );
        assert_eq!(
            cert_issuer_validity_years(Some("vtu-77")),
            Some(("Lloyd's Register", 2))
        );
        assert_eq!(cert_issuer_validity_years(Some("OTHER-1")), None);
    }

    #[test]
    fn computed_status_keeps_the_sql_case_precedence() {
        let today = NaiveDate::from_ymd_opt(2026, 9, 5).unwrap();
        let valid = |days: i64| cert_add_days(today, days);
        // Expired yesterday / day 0 / day 30 boundary / day 31.
        assert_eq!(cert_computed_status(valid(-1), None, today), "Expired");
        assert_eq!(cert_computed_status(valid(0), None, today), "Expiring Soon");
        assert_eq!(
            cert_computed_status(valid(30), None, today),
            "Expiring Soon"
        );
        assert_eq!(cert_computed_status(valid(31), None, today), "Active");
        // Superseded beats everything, even a zero was already excluded by the caller.
        assert_eq!(
            cert_computed_status(valid(-3650), Some(9), today),
            "Superseded"
        );
        assert_eq!(cert_computed_status(valid(180), None, today), "Active");
    }

    // ------------------------------------------------------ drawing rules

    #[test]
    fn drawing_validate_refuses_an_empty_number_and_unknown_status() {
        let errors = drawing_validate(DrawingFields {
            number: Some("   "),
            revision: None,
            title: None,
            discipline: None,
            status: Some("Archive"),
            notes: None,
            supersedes_id: None,
            self_id: 0,
        });
        assert_eq!(errors["number"], "Number is required.");
        assert!(errors["status"].starts_with("Status must be one of: Current, Superseded"));
    }

    #[test]
    fn drawing_validate_keeps_the_length_ceilings() {
        let long_number = "N".repeat(121);
        let long_revision = "R".repeat(33);
        let long_title = "T".repeat(201);
        let long_discipline = "D".repeat(61);
        let long_notes = "X".repeat(2001);
        let errors = drawing_validate(DrawingFields {
            number: Some(&long_number),
            revision: Some(&long_revision),
            title: Some(&long_title),
            discipline: Some(&long_discipline),
            status: None,
            notes: Some(&long_notes),
            supersedes_id: None,
            self_id: 0,
        });
        assert_eq!(errors.len(), 5, "{errors:?}");
        assert!(errors["number"].contains("120"));
        assert!(errors["revision"].contains("32"));
        assert!(errors["title"].contains("200"));
        assert!(errors["discipline"].contains("60"));
        assert!(errors["notes"].contains("2000"));
    }

    #[test]
    fn a_drawing_cannot_supersede_itself() {
        let errors = drawing_validate(DrawingFields {
            number: Some("D-1"),
            revision: Some("A"),
            title: None,
            discipline: None,
            status: None,
            notes: None,
            supersedes_id: Some(7),
            self_id: 7,
        });
        assert_eq!(
            errors["supersedesId"],
            "A revision cannot supersede itself."
        );
        // The check needs a row to belong to: without one (self_id 0) it is silent.
        assert!(
            drawing_validate(DrawingFields {
                number: Some("D-1"),
                revision: Some("A"),
                title: None,
                discipline: None,
                status: None,
                notes: None,
                supersedes_id: Some(7),
                self_id: 0,
            })
            .is_empty()
        );
    }

    #[test]
    fn a_well_formed_drawing_is_silent_and_defaults_to_current() {
        assert!(
            drawing_validate(DrawingFields {
                number: Some(" D-1 "),
                revision: Some(" A "),
                title: None,
                discipline: None,
                status: Some("Current"),
                notes: None,
                supersedes_id: Some(3),
                self_id: 0,
            })
            .is_empty()
        );
    }

    // ----------------------------------------------------- project rules

    #[test]
    fn project_code_is_required_and_capped_at_40() {
        assert_eq!(
            project_validate_code(Some("   "))["code"],
            "Code is required."
        );
        assert_eq!(project_validate_code(None)["code"], "Code is required.");
        let long = "C".repeat(41);
        assert_eq!(
            project_validate_code(Some(&long))["code"],
            "Code must be 40 characters or fewer."
        );
        assert!(project_validate_code(Some("W2M-DEMO")).is_empty());
    }

    #[test]
    fn project_widths_live_between_1_and_12() {
        let errors = project_validate_widths(Some(0), Some(13));
        assert_eq!(
            errors["idWidth"],
            "The id width must be between 1 and 12 digits."
        );
        assert_eq!(
            errors["certNoWidth"],
            "The certificate number width must be between 1 and 12 digits."
        );
        assert!(project_validate_widths(Some(1), Some(12)).is_empty());
        assert!(project_validate_widths(None, None).is_empty());
    }

    // ----------------------------------------------- custom field values

    #[test]
    fn the_extra_rule_refuses_what_the_project_never_defined() {
        let set = json!({
            "Drawing": {
                "customFields": [
                    { "key": "area", "type": "Text" },
                    { "key": "tonnage", "type": "Number" },
                    { "key": "issued", "type": "Date" }
                ]
            }
        });

        let extra = serde_json::from_str(r#"{ "area": "A", "unknown": 1 }"#).unwrap();
        let errors = validate_extra(Some(&set), "Drawing", Some(&extra));
        assert_eq!(
            errors["extra.unknown"],
            "'unknown' is not a column this project has defined."
        );

        let extra =
            serde_json::from_str(r#"{ "tonnage": "twelve", "issued": "03/04/2026" }"#).unwrap();
        let errors = validate_extra(Some(&set), "Drawing", Some(&extra));
        assert_eq!(
            errors["extra.tonnage"],
            "'tonnage' holds a number; that value is not one."
        );
        assert_eq!(
            errors["extra.issued"],
            "'issued' holds a date (yyyy-MM-dd); '03/04/2026' is not one."
        );

        let extra = serde_json::from_str(r#"{ "issued": 5 }"#).unwrap();
        let errors = validate_extra(Some(&set), "Drawing", Some(&extra));
        assert_eq!(
            errors["extra.issued"],
            "'issued' holds a date written as text."
        );

        // Exactly the shapes the set allows pass; a null is an explicit clear.
        let extra = serde_json::from_str(
            r#"{ "area": "A", "tonnage": 12, "issued": "2026-02-28", "other": null }"#,
        )
        .unwrap();
        let errors = validate_extra(Some(&set), "Drawing", Some(&extra));
        assert_eq!(errors.len(), 1); // only "other" is undefined
        assert!(errors.contains_key("extra.other"));

        // An absent extra is nothing to check, and an empty object is nothing.
        assert!(validate_extra(Some(&set), "Drawing", None).is_empty());
        assert!(validate_extra(Some(&set), "Drawing", Some(&serde_json::Map::new())).is_empty());
    }

    #[test]
    fn a_missing_field_set_means_no_custom_columns() {
        let extra = serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(
            r#"{ "maSon": "ABC" }"#,
        )
        .unwrap();
        let errors = validate_extra(None, "Drawing", Some(&extra));
        assert_eq!(
            errors["extra.maSon"],
            "'maSon' is not a column this project has defined."
        );
        let errors = validate_extra(Some(&json!({})), "Drawing", Some(&extra));
        assert!(errors.contains_key("extra.maSon"));
    }

    #[test]
    fn a_date_must_be_a_whole_iso_day() {
        assert!(is_iso_date("2026-02-28"));
        assert!(is_iso_date("2024-02-29"));
        // chrono would take the short forms; .NET's TryParseExact does not.
        assert!(!is_iso_date("2026-2-8"));
        assert!(!is_iso_date("26-02-08"));
        // And the calendar still applies.
        assert!(!is_iso_date("2026-02-30"));
        assert!(!is_iso_date("2026-13-01"));
    }

    // ------------------------------------------------------- welder status

    #[test]
    fn welder_status_has_exactly_three_states() {
        assert!(is_known_welder_status(Some("Active")));
        assert!(is_known_welder_status(Some("Inactive")));
        assert!(is_known_welder_status(Some("Blacklist")));
        assert!(!is_known_welder_status(Some("archive")));
        assert!(!is_known_welder_status(Some("")));
        assert!(!is_known_welder_status(None));
        assert_eq!(WELDER_STATUS_DEFAULT, "Active");
    }
}
