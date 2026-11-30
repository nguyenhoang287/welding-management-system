//! Pure rules for a bill-of-material row — the port of
//! `WMS.Domain.Materials.MaterialRules`.
//!
//! <para>A BOM row is a heat of material: the heat number is the key trace
//! reports run backwards on, so it is required and length-capped here; its
//! uniqueness per project is the schema's job, never this function's. The
//! quantity is a stock figure, so negative stock is refused. Everything else
//! is a length cap.</para>
//!
//! <para>These rules are copied from the .NET Domain VERBATIM — same limits,
//! same messages, same keys — so a write the Rust server refuses is one the
//! .NET server refuses too. The wire keys are the client's field names
//! (camelCase), exactly as .NET's dictionary does it.</para>

use std::collections::BTreeMap;

/// The sign of the quantity is the only thing the rule reads off it. A caller
/// holding a wider number type (`Decimal`, `Number`) reduces it here, so this
/// module stays free of any numeric dependency and the rule stays pure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QtySign {
    Negative,
    NonNegative,
}

const MAX_HEAT_LENGTH: usize = 120;
const MAX_SHORT_LENGTH: usize = 120;
const MAX_DESCRIPTION_LENGTH: usize = 400;
const MAX_UNIT_LENGTH: usize = 20;
const MAX_LOCATION_LENGTH: usize = 120;

/// Everything wrong with a material row about to be written. The keys are the
/// client field names; empty means acceptable.
// Mirror the .NET positional rule's argument list rather than hide several
// independent optional values inside a bag the caller can populate incorrectly.
#[allow(clippy::too_many_arguments)]
pub fn validate(
    heat_no: Option<&str>,
    qty: Option<QtySign>,
    unit: Option<&str>,
    mtc_no: Option<&str>,
    description: Option<&str>,
    grade: Option<&str>,
    spec: Option<&str>,
    size: Option<&str>,
    location: Option<&str>,
) -> BTreeMap<String, String> {
    let mut errors = BTreeMap::new();

    let heat = heat_no.unwrap_or_default().trim();
    if heat.is_empty() {
        errors.insert(
            "heatNo".into(),
            "Heat number is required — it is what a trace runs on.".into(),
        );
    } else if heat.chars().count() > MAX_HEAT_LENGTH {
        errors.insert(
            "heatNo".into(),
            format!("Heat number must be {MAX_HEAT_LENGTH} characters or fewer."),
        );
    }

    if qty == Some(QtySign::Negative) {
        errors.insert("qty".into(), "The quantity cannot be negative.".into());
    }

    if unit.unwrap_or_default().trim().chars().count() > MAX_UNIT_LENGTH {
        errors.insert(
            "unit".into(),
            format!("Unit must be {MAX_UNIT_LENGTH} characters or fewer."),
        );
    }

    for (field, value, max) in [
        ("mtcNo", mtc_no, MAX_SHORT_LENGTH),
        ("description", description, MAX_DESCRIPTION_LENGTH),
        ("grade", grade, MAX_SHORT_LENGTH),
        ("spec", spec, MAX_SHORT_LENGTH),
        ("size", size, MAX_SHORT_LENGTH),
        ("location", location, MAX_LOCATION_LENGTH),
    ] {
        if value.unwrap_or_default().trim().chars().count() > max {
            errors.insert(
                field.into(),
                format!("The field must be {max} characters or fewer."),
            );
        }
    }

    errors
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty() -> BTreeMap<String, String> {
        BTreeMap::new()
    }

    #[test]
    fn a_heat_number_is_required() {
        let errors = validate(None, None, None, None, None, None, None, None, None);
        assert_eq!(errors.len(), 1);
        assert_eq!(
            errors["heatNo"],
            "Heat number is required — it is what a trace runs on."
        );

        // Whitespace alone is the same as nothing.
        let errors = validate(Some("   "), None, None, None, None, None, None, None, None);
        assert_eq!(
            errors["heatNo"],
            "Heat number is required — it is what a trace runs on."
        );
    }

    #[test]
    fn a_long_heat_number_is_capped() {
        let heat = "h".repeat(121);
        let errors = validate(Some(&heat), None, None, None, None, None, None, None, None);
        assert_eq!(
            errors["heatNo"],
            "Heat number must be 120 characters or fewer."
        );
        let heat = "h".repeat(120);
        assert_eq!(
            validate(Some(&heat), None, None, None, None, None, None, None, None),
            empty()
        );
    }

    #[test]
    fn negative_stock_is_a_typo_nobody_may_store() {
        let errors = validate(
            Some("H-1"),
            Some(QtySign::Negative),
            None,
            None,
            None,
            None,
            None,
            None,
            None,
        );
        assert_eq!(errors["qty"], "The quantity cannot be negative.");
        assert_eq!(
            validate(
                Some("H-1"),
                Some(QtySign::NonNegative),
                None,
                None,
                None,
                None,
                None,
                None,
                None
            ),
            empty()
        );
    }

    #[test]
    fn every_text_field_is_length_capped() {
        let long_unit = "u".repeat(21);
        let errors = validate(
            Some("H-1"),
            None,
            Some(&long_unit),
            None,
            None,
            None,
            None,
            None,
            None,
        );
        assert_eq!(errors["unit"], "Unit must be 20 characters or fewer.");

        // mtcNo, description, grade, spec and size share the 120 cap; the
        // description alone may run to 400; location stops at 120.
        let long_120 = "x".repeat(121);
        let long_400 = "x".repeat(401);
        let mut errors = validate(
            Some("H-1"),
            None,
            None,
            Some(&long_120),
            Some(&long_400),
            Some(&long_120),
            Some(&long_120),
            Some(&long_120),
            Some(&long_120),
        );
        assert_eq!(
            errors.remove("mtcNo").unwrap(),
            "The field must be 120 characters or fewer."
        );
        assert_eq!(
            errors.remove("description").unwrap(),
            "The field must be 400 characters or fewer."
        );
        for key in ["grade", "spec", "size", "location"] {
            assert_eq!(
                errors.remove(key).unwrap(),
                "The field must be 120 characters or fewer."
            );
        }
        assert!(errors.is_empty());

        // Exactly at every cap is acceptable.
        let ok_120 = "x".repeat(120);
        let ok_400 = "x".repeat(400);
        let ok_unit = "u".repeat(20);
        assert_eq!(
            validate(
                Some(&ok_120),
                None,
                Some(&ok_unit),
                Some(&ok_120),
                Some(&ok_400),
                Some(&ok_120),
                Some(&ok_120),
                Some(&ok_120),
                Some(&ok_120)
            ),
            empty()
        );
    }
}
