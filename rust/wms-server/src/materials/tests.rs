use super::*;
use serde_json::json;

#[test]
fn an_audit_snapshot_keeps_a_numeric_value_beyond_json_integer_precision() {
    let text = r#"{"qty":123456789012345678901234567890.123456789}"#;
    let parsed: Value = serde_json::from_str(text).expect("snapshot parses");
    assert_eq!(
        parsed["qty"].as_number().expect("number").to_string(),
        "123456789012345678901234567890.123456789"
    );
}

#[test]
fn the_mutation_envelope_is_the_wire_shape_the_client_reads() {
    let body = MutationBody::committed(
        "abc123".into(),
        serde_json::json!({ "id": 412, "version": 1 }),
    );
    let value = serde_json::to_value(&body).unwrap();
    assert_eq!(value["outcome"], "Committed");
    assert_eq!(value["operationId"], "abc123");
    assert_eq!(value["data"]["id"], 412);
    // Nulls and empties are WRITTEN, not dropped — the .NET serializer
    // includes them and the shadow comparison treats absence as different.
    assert_eq!(value["fieldErrors"], json!({}));
    assert_eq!(value["warnings"], json!([]));
    assert_eq!(value["recoveryAction"], Value::Null);
    assert_eq!(value["userMessage"], Value::Null);
}

#[test]
fn the_operation_id_is_32_lowercase_hex_digits() {
    let id = new_operation_id();
    assert_eq!(id.len(), 32);
    assert!(
        id.chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
    );
    assert!(!id.contains('-'));
}

#[test]
fn a_present_value_replaces_and_an_absent_one_leaves_the_row_alone() {
    assert_eq!(merged(Some("  H-2 "), Some("H-1")), Some("H-2".into()));
    assert_eq!(merged(None, Some("H-1")), Some("H-1".into()));
    // An explicitly EMPTY string clears the value: the request carried the
    // field, and empty means the caller wants it gone.
    assert_eq!(merged(Some(""), Some("H-1")), None);
    assert_eq!(merged(Some("   "), Some("H-1")), None);
    assert_eq!(merged(None, None), None);
    assert_eq!(merged(Some("H-2"), None), Some("H-2".into()));
}

#[test]
fn clean_turns_empty_into_nothing() {
    assert_eq!(clean(&Some("  MTC-1 ".into())), Some("MTC-1"));
    assert_eq!(clean(&Some("   ".into())), None);
    assert_eq!(clean(&None), None);
}

#[test]
fn the_qty_rule_reads_only_the_sign() {
    let qty = Decimal::new(-5, 0);
    assert_eq!(
        qty_sign(Some(qty)),
        Some(wms_core::materials::QtySign::Negative)
    );
    let qty = Decimal::new(0, 0);
    assert_eq!(
        qty_sign(Some(qty)),
        Some(wms_core::materials::QtySign::NonNegative)
    );
    assert_eq!(qty_sign(None), None);
}

fn field_set() -> Value {
    json!({
        "Material": {
            "hiddenColumns": [],
            "customFields": [
                { "key": "maSon", "label": "Mã sơn", "type": "Text", "order": 0 },
                { "key": "soLot", "label": "Số lô", "type": "Number", "order": 1 },
                { "key": "hanSuDung", "label": "Hạn dùng", "type": "Date", "order": 2 }
            ]
        }
    })
}

#[test]
fn the_extra_rule_refuses_what_the_project_never_defined() {
    let set = field_set();

    let errors = validate_extra(
        Some(&set),
        Some(&serde_json::from_str(r#"{ "maSon": "ABC", "unknown": 1 }"#).unwrap()),
    );
    assert_eq!(errors.len(), 1);
    assert_eq!(
        errors["extra.unknown"],
        "'unknown' is not a column this project has defined."
    );

    // Types are checked: a number must be a number, a date must parse.
    let errors = validate_extra(
        Some(&set),
        Some(&serde_json::from_str(r#"{ "soLot": "twelve", "hanSuDung": "03/04/2026" }"#).unwrap()),
    );
    assert_eq!(
        errors["extra.soLot"],
        "'soLot' holds a number; that value is not one."
    );
    assert_eq!(
        errors["extra.hanSuDung"],
        "'hanSuDung' holds a date (yyyy-MM-dd); '03/04/2026' is not one."
    );

    let errors = validate_extra(
        Some(&set),
        Some(&serde_json::from_str(r#"{ "hanSuDung": 5 }"#).unwrap()),
    );
    assert_eq!(
        errors["extra.hanSuDung"],
        "'hanSuDung' holds a date written as text."
    );

    // Exactly the shapes the set allows pass.
    let errors = validate_extra(
        Some(&set),
        Some(
            &serde_json::from_str(
                r#"{ "maSon": "ABC", "soLot": 12, "hanSuDung": "2026-02-28", "other": null }"#,
            )
            .unwrap(),
        ),
    );
    assert_eq!(errors.len(), 1); // only "other" is undefined
    assert!(errors.contains_key("extra.other"));

    // An absent extra is nothing to check, and an empty object is nothing.
    assert!(validate_extra(Some(&set), None).is_empty());
    assert!(validate_extra(Some(&set), Some(&serde_json::Map::new())).is_empty());
}

#[test]
fn a_missing_field_set_means_no_custom_columns() {
    // A project that never touched the field-set screen has an empty
    // default, so every extra key is refused — a rule cannot read a set
    // that is not there.
    let errors = validate_extra(
        None,
        Some(&serde_json::from_str(r#"{ "maSon": "ABC" }"#).unwrap()),
    );
    assert_eq!(
        errors["extra.maSon"],
        "'maSon' is not a column this project has defined."
    );
    let errors = validate_extra(
        Some(&json!({})),
        Some(&serde_json::from_str(r#"{ "maSon": "ABC" }"#).unwrap()),
    );
    assert!(errors.contains_key("extra.maSon"));
}

#[test]
fn a_date_must_be_a_whole_iso_day() {
    assert!(is_iso_date("2026-02-28"));
    assert!(is_iso_date("2024-02-29"));
    // chrono would take the short forms; .NET's TryParseExact does not.
    assert!(!is_iso_date("2026-2-8"));
    assert!(!is_iso_date("2026-02-8"));
    assert!(!is_iso_date("26-02-08"));
    // And the calendar still applies.
    assert!(!is_iso_date("2026-02-30"));
    assert!(!is_iso_date("2026-13-01"));
}

#[test]
fn an_empty_extra_object_stores_null_like_the_reference() {
    assert_eq!(extra_value(None), None);
    assert_eq!(extra_value(Some(&serde_json::Map::new())), None);
    let extra: serde_json::Map<String, Value> = serde_json::from_str(r#"{"maSon":"ABC"}"#).unwrap();
    assert_eq!(extra_value(Some(&extra)), Some(json!({"maSon":"ABC"})));
}

#[test]
fn a_duplicate_heat_is_always_reported_on_the_heat_field() {
    assert_eq!(heat_field_of("idx_material_item_heat"), "heatNo");
    // Even an index the map does not know names the heat — the table has
    // exactly one unique key, and a misnamed one is still that one.
    assert_eq!(heat_field_of("idx_material_item_something_new"), "heatNo");
}

#[test]
fn a_qty_reaches_the_wire_as_a_number() {
    assert_eq!(decimal_to_json(Decimal::new(125, 1)), json!(12.5));
    assert_eq!(decimal_to_json(Decimal::new(7, 0)), json!(7));
}
