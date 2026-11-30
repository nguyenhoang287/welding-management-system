//! Pure rules for the per-project Drawing/Material field sets.
//!
//! <para>A project stores one JSON block per entity in project.field_sets.
//! The stored block is configuration, not a contract: a corrupt or hand-edited
//! block reads as 'not configured' instead of taking the screen down, and a PUT
//! replaces only that entity's block so a column edit cannot wipe the other
//! entity's columns. Every rule here is copied from EntityFieldSetRules; the
//! server writes the refusal with those exact messages so both servers answer
//! an editor the same way.</para>

use std::collections::BTreeMap;

use serde_json::Value;

use crate::imports::{CustomFieldDef, EntityFieldSet};

pub const DRAWING_ENTITY: &str = EntityFieldSet::DRAWING;
pub const MATERIAL_ENTITY: &str = EntityFieldSet::MATERIAL;
pub const ENTITIES: [&str; 2] = [DRAWING_ENTITY, MATERIAL_ENTITY];

const DRAWING_CANONICAL: [&str; 8] = [
    "number",
    "revision",
    "title",
    "discipline",
    "status",
    "issueDate",
    "receivedDate",
    "notes",
];
const MATERIAL_CANONICAL: [&str; 11] = [
    "heatNo",
    "mtcNo",
    "description",
    "grade",
    "spec",
    "size",
    "qty",
    "unit",
    "receivedDate",
    "location",
    "notes",
];
const MAX_CUSTOM_FIELDS: usize = 40;
const MAX_HIDDEN_COLUMNS: usize = 20;
const MAX_KEY_LENGTH: usize = 64;
const MAX_LABEL_LENGTH: usize = 120;

/// The stored spelling is canonical. The URL may use any case, just as the
/// .NET service accepts any case, but the response and the stored key stay the
/// one spelling every reader expects.
pub fn canonical_entity(raw: &str) -> Option<&'static str> {
    ENTITIES
        .iter()
        .copied()
        .find(|entity| entity.eq_ignore_ascii_case(raw.trim()))
}

fn canonical_columns(entity: &str) -> &'static [&'static str] {
    if entity.eq_ignore_ascii_case(DRAWING_ENTITY) {
        &DRAWING_CANONICAL
    } else {
        &MATERIAL_CANONICAL
    }
}

fn anchor_column(entity: &str) -> &'static str {
    if entity.eq_ignore_ascii_case(DRAWING_ENTITY) {
        "number"
    } else {
        "heatNo"
    }
}

fn is_key_shaped(key: &str) -> bool {
    let bytes = key.as_bytes();
    !bytes.is_empty()
        && bytes[0].is_ascii_alphabetic()
        && bytes[1..]
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || *byte == b'_')
}

/// The .NET EntityFieldSetRules.Validate, with the same field keys and the
/// same sentences. A message that drifted would make the two servers disagree
/// in front of an operator editing columns.
pub fn validate(entity: &str, set: &EntityFieldSet) -> BTreeMap<String, String> {
    let mut errors = BTreeMap::new();
    let canonical = canonical_columns(entity);
    let anchor = anchor_column(entity);

    let mut hidden_seen: Vec<&str> = Vec::new();
    for hidden in &set.hidden_columns {
        if hidden_seen
            .iter()
            .any(|seen| seen.eq_ignore_ascii_case(hidden))
        {
            errors.insert("hiddenColumns".into(), "A column is hidden twice.".into());
            break;
        }
        hidden_seen.push(hidden);
    }
    for hidden in &set.hidden_columns {
        if !canonical
            .iter()
            .any(|name| name.eq_ignore_ascii_case(hidden))
        {
            errors
                .entry("hiddenColumns".into())
                .or_insert_with(|| format!("'{hidden}' is not a column of {entity}."));
        } else if hidden.eq_ignore_ascii_case(anchor) {
            errors.entry("hiddenColumns".into()).or_insert_with(|| {
                format!("The '{anchor}' column cannot be hidden - it is what a row is known by.")
            });
        }
    }
    if set.hidden_columns.len() > MAX_HIDDEN_COLUMNS {
        errors
            .entry("hiddenColumns".into())
            .or_insert_with(|| format!("At most {MAX_HIDDEN_COLUMNS} columns can be hidden."));
    }

    let mut seen_keys: Vec<String> = Vec::new();
    for field in &set.custom_fields {
        let key = field.key.trim();
        if key.is_empty() {
            errors
                .entry("customFields".into())
                .or_insert_with(|| "A custom column needs a key.".into());
        } else if key.chars().count() > MAX_KEY_LENGTH {
            errors.entry("customFields".into()).or_insert_with(|| {
                format!("The key '{key}' is longer than {MAX_KEY_LENGTH} characters.")
            });
        } else if !is_key_shaped(key) {
            errors.entry("customFields".into()).or_insert_with(|| {
                format!(
                    "The key '{key}' must start with a letter and hold only letters, digits and underscores."
                )
            });
        } else if canonical.iter().any(|name| name.eq_ignore_ascii_case(key)) {
            errors
                .entry("customFields".into())
                .or_insert_with(|| format!("'{key}' is already a column of {entity}."));
        } else if seen_keys.iter().any(|seen| seen.eq_ignore_ascii_case(key)) {
            errors
                .entry("customFields".into())
                .or_insert_with(|| format!("The key '{key}' is used twice."));
        } else {
            seen_keys.push(key.to_string());
        }

        let label = field.label.trim();
        if label.is_empty() {
            errors.entry("customFields".into()).or_insert_with(|| {
                format!("The column '{key}' needs a label to show in the header.")
            });
        } else if label.chars().count() > MAX_LABEL_LENGTH {
            errors.entry("customFields".into()).or_insert_with(|| {
                format!("The label of '{key}' is longer than {MAX_LABEL_LENGTH} characters.")
            });
        }

        if !matches!(
            field.field_type.as_str(),
            CustomFieldDef::TEXT | CustomFieldDef::NUMBER | CustomFieldDef::DATE
        ) {
            errors.entry("customFields".into()).or_insert_with(|| {
                format!(
                    "The column '{key}' has type '{}'; it must be Text, Number or Date.",
                    field.field_type
                )
            });
        }
        if field.order < 0 {
            errors.entry("customFields".into()).or_insert_with(|| {
                format!("The column '{key}' cannot sit before the first column.")
            });
        }
    }
    if set.custom_fields.len() > MAX_CUSTOM_FIELDS {
        errors.entry("customFields".into()).or_insert_with(|| {
            format!("At most {MAX_CUSTOM_FIELDS} custom columns fit on one entity.")
        });
    }
    errors
}

/// A stored block that is not an object, or one whose entity block cannot be
/// deserialised, is the same as 'never configured'. A single bad blob must not
/// make a register unreadable.
pub fn parse_stored(stored: Option<&Value>, entity: &str) -> EntityFieldSet {
    let Some(Value::Object(root)) = stored else {
        return EntityFieldSet::default();
    };
    let block = root
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(entity))
        .map(|(_, value)| value);
    let Some(block) = block else {
        return EntityFieldSet::default();
    };
    serde_json::from_value(block.clone()).unwrap_or_default()
}

/// Copy every other entity's block verbatim before writing this one. Replacing
/// the whole JSONB column from just one form is how a drawing column edit used
/// to wipe the material columns on the same project.
pub fn replace_block(stored: Option<&Value>, entity: &str, set: &EntityFieldSet) -> Value {
    let mut root = match stored {
        Some(Value::Object(map)) => map.clone(),
        _ => serde_json::Map::new(),
    };
    root.retain(|key, _| !key.eq_ignore_ascii_case(entity));
    root.insert(
        entity.to_string(),
        serde_json::to_value(set).expect("a field set is always serialisable"),
    );
    Value::Object(root)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field(key: &str, label: &str, field_type: &str, order: i32) -> CustomFieldDef {
        CustomFieldDef {
            key: key.into(),
            label: label.into(),
            field_type: field_type.into(),
            order,
        }
    }

    #[test]
    fn entity_names_are_case_insensitive_but_stored_canonically() {
        assert_eq!(canonical_entity("drawing"), Some(DRAWING_ENTITY));
        assert_eq!(canonical_entity(" MATERIAL "), Some(MATERIAL_ENTITY));
        assert_eq!(canonical_entity("weldmap"), None);
    }

    #[test]
    fn the_anchor_column_cannot_be_hidden() {
        let set = EntityFieldSet {
            hidden_columns: vec!["number".into()],
            custom_fields: vec![],
        };
        let errors = validate(DRAWING_ENTITY, &set);
        assert!(errors["hiddenColumns"].contains("cannot be hidden"));
    }

    #[test]
    fn custom_keys_are_checked_against_the_entity_columns() {
        // The .NET rule keeps the FIRST problem per field key. Asking for three
        // in one set would only ever surface one, so each shape gets its own set.
        let reserved = EntityFieldSet {
            hidden_columns: vec![],
            custom_fields: vec![field("revision", "Rev", "Text", 0)],
        };
        assert!(validate(DRAWING_ENTITY, &reserved)["customFields"].contains("already a column"));

        let malformed = EntityFieldSet {
            hidden_columns: vec![],
            custom_fields: vec![field("1bad", "Bad", "Text", 1)],
        };
        assert!(
            validate(DRAWING_ENTITY, &malformed)["customFields"]
                .contains("must start with a letter")
        );

        let wrong_type = EntityFieldSet {
            hidden_columns: vec![],
            custom_fields: vec![field("PaintCode", "Ma son", "Colour", 2)],
        };
        assert!(
            validate(DRAWING_ENTITY, &wrong_type)["customFields"]
                .contains("must be Text, Number or Date")
        );
    }

    #[test]
    fn replacing_one_block_keeps_the_other_entity() {
        let stored = serde_json::json!({
            "Drawing": { "hiddenColumns": ["notes"], "customFields": [] },
            "Material": { "hiddenColumns": ["location"], "customFields": [] }
        });
        let next = EntityFieldSet {
            hidden_columns: vec!["title".into()],
            custom_fields: vec![],
        };
        let replaced = replace_block(Some(&stored), DRAWING_ENTITY, &next);
        assert_eq!(replaced["Drawing"]["hiddenColumns"][0], "title");
        assert_eq!(replaced["Material"]["hiddenColumns"][0], "location");
    }

    #[test]
    fn a_corrupt_block_reads_as_unconfigured() {
        let broken = serde_json::json!({ "Drawing": { "hiddenColumns": "not an array" } });
        assert_eq!(
            parse_stored(Some(&broken), DRAWING_ENTITY),
            EntityFieldSet::default()
        );
        assert_eq!(
            parse_stored(None, DRAWING_ENTITY),
            EntityFieldSet::default()
        );
    }
}
