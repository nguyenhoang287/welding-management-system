//! The pure rules of the WPS register.
//!
//! <para>A WPS is a head (`wps_document`, the number) with revisions under it.
//! Each revision is a complete document. At most one revision per head is
//! `Approved`; approving a new one obsoletes the previous one. No IO lives
//! here: the server and any client run the same law.</para>

use std::collections::BTreeMap;

use chrono::NaiveDate;

pub const WPS_STATUS_DRAFT: &str = "Draft";
pub const WPS_STATUS_APPROVED: &str = "Approved";
pub const WPS_STATUS_OBSOLETE: &str = "Obsolete";

pub fn is_known_status(value: &str) -> bool {
    matches!(
        value,
        WPS_STATUS_DRAFT | WPS_STATUS_APPROVED | WPS_STATUS_OBSOLETE
    )
}

/// Canonical process text: uppercase, one separator (`/`), no spaces, no
/// duplicates. `"gtaw / fcaw"` and `"FCAW+GTAW"` both become `"GTAW/FCAW"`,
/// so a filter never depends on how a person typed the combination.
pub fn normalize_process(raw: &str) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    for part in raw.split(|c: char| c == '/' || c == '+' || c == ',' || c.is_whitespace()) {
        let part = part.trim().to_uppercase();
        if !part.is_empty() && !parts.contains(&part) {
            parts.push(part);
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("/"))
    }
}

/// The revision shown for one head in the register list: an approved one when
/// it exists, otherwise the newest. Ties cannot happen on id.
pub fn display_revision(revisions: &[(i64, &str)]) -> Option<i64> {
    revisions
        .iter()
        .filter(|(_, status)| *status == WPS_STATUS_APPROVED)
        .max_by_key(|(id, _)| *id)
        .or_else(|| revisions.iter().max_by_key(|(id, _)| *id))
        .map(|(id, _)| *id)
}

/// A revision is editable only while it is a draft. An approved document is
/// superseded by a new revision, never edited in place.
pub fn can_edit(status: &str) -> bool {
    status == WPS_STATUS_DRAFT
}

pub fn can_approve(status: &str) -> bool {
    status == WPS_STATUS_DRAFT
}

pub fn can_obsolete(status: &str) -> bool {
    status == WPS_STATUS_APPROVED
}

pub struct WpsDocumentFields<'a> {
    pub wps_no: Option<&'a str>,
}

pub fn document_validate(fields: WpsDocumentFields<'_>) -> BTreeMap<String, String> {
    let mut errors = BTreeMap::new();
    if fields.wps_no.map(str::trim).unwrap_or("").is_empty() {
        errors.insert("wpsNo".into(), "WPS number is required.".into());
    }
    errors
}

pub struct WpsRevisionFields<'a> {
    pub revision: Option<&'a str>,
    pub title: Option<&'a str>,
    pub status: Option<&'a str>,
    pub issued_date: Option<NaiveDate>,
    pub approval_date: Option<NaiveDate>,
    pub effective_date: Option<NaiveDate>,
}

pub fn revision_validate(fields: WpsRevisionFields<'_>) -> BTreeMap<String, String> {
    let mut errors = BTreeMap::new();
    if fields.revision.map(str::trim).unwrap_or("").is_empty() {
        errors.insert("revision".into(), "Revision is required.".into());
    }
    if fields.title.map(str::trim).unwrap_or("").is_empty() {
        errors.insert("title".into(), "Title is required.".into());
    }
    if let Some(status) = fields.status
        && !is_known_status(status)
    {
        errors.insert("status".into(), format!("Unknown WPS status '{status}'."));
    }

    // Dates are optional, but when two are present they must tell a possible
    // story: a document cannot be approved before it was issued, nor take
    // effect before its approval.
    if let (Some(issued), Some(approval)) = (fields.issued_date, fields.approval_date)
        && issued > approval
    {
        errors.insert(
            "approvalDate".into(),
            "The approval date cannot be before the issue date.".into(),
        );
    }
    if let (Some(approval), Some(effective)) = (fields.approval_date, fields.effective_date)
        && approval > effective
    {
        errors.insert(
            "effectiveDate".into(),
            "The effective date cannot be before the approval date.".into(),
        );
    }
    if let (Some(issued), Some(effective)) = (fields.issued_date, fields.effective_date)
        && issued > effective
    {
        errors.insert(
            "effectiveDate".into(),
            "The effective date cannot be before the issue date.".into(),
        );
    }
    errors
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(year: i32, month: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(year, month, day).unwrap()
    }

    #[test]
    fn process_combinations_normalise_to_one_spelling() {
        assert_eq!(
            normalize_process("gtaw / fcaw").as_deref(),
            Some("GTAW/FCAW")
        );
        assert_eq!(normalize_process("FCAW+GTAW").as_deref(), Some("FCAW/GTAW"));
        assert_eq!(
            normalize_process("SMAW, FCAW").as_deref(),
            Some("SMAW/FCAW")
        );
        assert_eq!(normalize_process("saw").as_deref(), Some("SAW"));
        assert_eq!(normalize_process("  "), None);
        // A repeated process is one process.
        assert_eq!(normalize_process("FCAW/fcaw").as_deref(), Some("FCAW"));
    }

    #[test]
    fn the_register_shows_the_approved_revision_even_when_a_draft_is_newer() {
        assert_eq!(display_revision(&[(1, "Approved"), (2, "Draft")]), Some(1));
        assert_eq!(
            display_revision(&[(1, "Approved"), (2, "Approved")]),
            Some(2)
        );
        assert_eq!(display_revision(&[(1, "Obsolete"), (3, "Draft")]), Some(3));
        assert_eq!(display_revision(&[]), None);
    }

    #[test]
    fn only_a_draft_can_be_edited_or_approved() {
        assert!(can_edit("Draft"));
        assert!(!can_edit("Approved"));
        assert!(!can_edit("Obsolete"));
        assert!(can_approve("Draft"));
        assert!(!can_approve("Approved"));
        assert!(can_obsolete("Approved"));
        assert!(!can_obsolete("Draft"));
    }

    #[test]
    fn a_wps_needs_a_number_and_a_revision_needs_identity() {
        assert!(document_validate(WpsDocumentFields { wps_no: Some("  ") }).contains_key("wpsNo"));
        assert!(
            document_validate(WpsDocumentFields {
                wps_no: Some("WPS-1")
            })
            .is_empty()
        );

        let errors = revision_validate(WpsRevisionFields {
            revision: Some(" "),
            title: None,
            status: Some("Weird"),
            issued_date: None,
            approval_date: None,
            effective_date: None,
        });
        assert!(errors.contains_key("revision"));
        assert!(errors.contains_key("title"));
        assert!(errors.contains_key("status"));
    }

    #[test]
    fn dates_must_be_possible_in_order() {
        let errors = revision_validate(WpsRevisionFields {
            revision: Some("A"),
            title: Some("T"),
            status: None,
            issued_date: Some(date(2026, 2, 1)),
            approval_date: Some(date(2026, 1, 1)),
            effective_date: Some(date(2026, 3, 1)),
        });
        assert!(errors.contains_key("approvalDate"));

        let errors = revision_validate(WpsRevisionFields {
            revision: Some("A"),
            title: Some("T"),
            status: None,
            issued_date: None,
            approval_date: Some(date(2026, 3, 1)),
            effective_date: Some(date(2026, 2, 1)),
        });
        assert!(errors.contains_key("effectiveDate"));

        assert!(
            revision_validate(WpsRevisionFields {
                revision: Some("A"),
                title: Some("T"),
                status: None,
                issued_date: Some(date(2026, 1, 1)),
                approval_date: Some(date(2026, 2, 1)),
                effective_date: Some(date(2026, 3, 1)),
            })
            .is_empty()
        );
    }
}
