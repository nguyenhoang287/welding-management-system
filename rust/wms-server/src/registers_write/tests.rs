use super::*;
use crate::materials::MutationBody;
use serde_json::json;

#[test]
fn the_mutation_envelope_reuses_the_write_pilots_wire_shape() {
    let mut body = MutationBody::committed(new_operation_id(), json!({ "id": 412 }));
    body.warnings
        .push("ID number: CCCD encodes birth year 2000 but DOB says 1995".into());
    let value = serde_json::to_value(&body).unwrap();
    assert_eq!(value["outcome"], "Committed");
    assert_eq!(value["warnings"].as_array().unwrap().len(), 1);
    assert_eq!(value["fieldErrors"], json!({}));
    assert_eq!(value["recoveryAction"], Value::Null);
}

#[test]
fn the_operation_id_is_32_lowercase_hex_digits() {
    let id = new_operation_id();
    assert_eq!(id.len(), 32);
    assert!(!id.contains('-'));
}

#[test]
fn a_present_value_replaces_and_an_absent_one_leaves_the_row_alone() {
    assert_eq!(merged(Some("  B "), Some("A")), Some("B".into()));
    assert_eq!(merged(None, Some("A")), Some("A".into()));
    assert_eq!(merged(Some(""), Some("A")), None);
    assert_eq!(merged(None, None), None);
}

#[test]
fn clean_turns_empty_into_nothing() {
    assert_eq!(clean(&Some("  MTC ".into())), Some("MTC"));
    assert_eq!(clean(&Some("   ".into())), None);
    assert_eq!(clean(&None), None);
}

#[test]
fn an_empty_extra_object_stores_null_like_the_reference() {
    assert_eq!(extra_value(None), None);
    assert_eq!(extra_value(Some(&serde_json::Map::new())), None);
    let extra: serde_json::Map<String, Value> = serde_json::from_str(r#"{"area":"A"}"#).unwrap();
    assert_eq!(extra_value(Some(&extra)), Some(json!({"area":"A"})));
}

#[test]
fn a_welder_request_without_a_name_is_the_domain_refusal_not_a_binder_error() {
    let (errors, warnings) = welder_validation(Some("   "), None, None, Some("Active"));
    assert_eq!(errors["name"], "Name is required.");
    assert!(warnings.is_empty());
}

#[test]
fn a_future_dob_and_an_unknown_status_are_field_refusals() {
    let tomorrow = wms_core::registers::today_local() + chrono::Duration::days(1);
    let (errors, _) = welder_validation(Some("A B"), Some(tomorrow), None, Some("Archive"));
    assert_eq!(errors["dob"], "The date of birth cannot be in the future.");
    assert!(errors["status"].starts_with("Status must be Active, Inactive or Blacklist"));
}

#[test]
fn an_id_number_that_disagrees_with_the_dob_warns_and_never_blocks() {
    // 001 2 00 … — digit 4 is the 20xx century code and the year digits are
    // "00", so the number encodes birth year 2000; the DOB says 1995.
    let (errors, warnings) = welder_validation(
        Some("Van A"),
        Some(chrono::NaiveDate::from_ymd_opt(1995, 5, 5).unwrap()),
        Some("001200456789"),
        Some("Active"),
    );
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].starts_with("ID number: CCCD encodes birth year 2000"));
}

#[test]
fn a_non_cccd_identity_is_not_warned_about() {
    let (_, warnings) = welder_validation(Some("Van A"), None, Some("0123456789"), Some("Active"));
    assert!(warnings.is_empty());
}

#[test]
fn the_policy_default_fills_valid_until_for_a_qualification_earned_here() {
    let request = CreateCertificateRequest {
        discipline: Some("DW".into()),
        process: Some("GTAW".into()),
        position: Some("6G".into()),
        code: Some("ASME IX".into()),
        date_of_test: Some(chrono::NaiveDate::from_ymd_opt(2026, 1, 15).unwrap()),
        valid_until: None,
        base_metal: None,
        od_range: None,
        thickness_range: None,
        backing: None,
        consumable_range: None,
        expiry_date: None,
        issuer_cert_no: None,
        wqt_ref: None,
        issued_in_project: None,
        origin: None,
        qualified_position: None,
        note: None,
    };
    let date_of_test = request.date_of_test.unwrap();
    let (valid_until, warnings, errors) =
        resolve_valid_until(&request, date_of_test, wms_core::registers::ORIGIN_DEFAULT);
    assert!(errors.is_empty());
    assert_eq!(
        valid_until.expect("policy fills the date").to_string(),
        "2026-07-14"
    );
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].contains("180 days"));
}

#[test]
fn a_pre_qualified_certificate_must_carry_its_own_valid_until() {
    let request = CreateCertificateRequest {
        discipline: Some("DW".into()),
        process: Some("GTAW".into()),
        position: Some("6G".into()),
        code: Some("ASME IX".into()),
        date_of_test: Some(chrono::NaiveDate::from_ymd_opt(2026, 1, 15).unwrap()),
        valid_until: None,
        base_metal: None,
        od_range: None,
        thickness_range: None,
        backing: None,
        consumable_range: None,
        expiry_date: None,
        issuer_cert_no: None,
        wqt_ref: None,
        issued_in_project: None,
        origin: Some("Pre-Qualified".into()),
        qualified_position: None,
        note: None,
    };
    let (valid_until, _, errors) = resolve_valid_until(
        &request,
        request.date_of_test.unwrap(),
        wms_core::registers::ORIGIN_PRE_QUALIFIED,
    );
    assert!(valid_until.is_none());
    assert_eq!(
        errors["validUntil"],
        "Valid until must be a valid date in YYYY-MM-DD format."
    );
}

#[test]
fn a_stated_valid_until_must_match_the_policy_exactly() {
    let mut request = CreateCertificateRequest {
        discipline: Some("DW".into()),
        process: Some("GTAW".into()),
        position: Some("6G".into()),
        code: Some("ASME IX".into()),
        date_of_test: Some(chrono::NaiveDate::from_ymd_opt(2026, 1, 15).unwrap()),
        valid_until: Some(chrono::NaiveDate::from_ymd_opt(2026, 7, 15).unwrap()),
        base_metal: None,
        od_range: None,
        thickness_range: None,
        backing: None,
        consumable_range: None,
        expiry_date: None,
        issuer_cert_no: None,
        wqt_ref: None,
        issued_in_project: None,
        origin: None,
        qualified_position: None,
        note: None,
    };
    let (_, _, errors) = resolve_valid_until(
        &request,
        request.date_of_test.unwrap(),
        wms_core::registers::ORIGIN_DEFAULT,
    );
    assert!(errors["validUntil"].contains("180 days after the date of test (2026-07-14)"));

    request.valid_until = Some(chrono::NaiveDate::from_ymd_opt(2025, 1, 15).unwrap());
    let (_, _, errors) = resolve_valid_until(
        &request,
        request.date_of_test.unwrap(),
        wms_core::registers::ORIGIN_DEFAULT,
    );
    assert_eq!(
        errors["validUntil"],
        "Valid until must be on or after the date of test."
    );
}

#[test]
fn the_expiry_suggestion_comes_from_the_issuing_body_only_for_a_new_number() {
    let request = CreateCertificateRequest {
        discipline: Some("DW".into()),
        process: Some("GTAW".into()),
        position: Some("6G".into()),
        code: Some("ASME IX".into()),
        date_of_test: Some(chrono::NaiveDate::from_ymd_opt(2026, 2, 28).unwrap()),
        valid_until: None,
        base_metal: None,
        od_range: None,
        thickness_range: None,
        backing: None,
        consumable_range: None,
        expiry_date: None,
        issuer_cert_no: Some("INY-CER.26.1126".into()),
        wqt_ref: None,
        issued_in_project: None,
        origin: Some("Pre-Qualified".into()),
        qualified_position: None,
        note: None,
    };
    let mut warnings = Vec::new();
    let expiry = resolve_expiry_date(&request, request.date_of_test.unwrap(), &mut warnings);
    assert_eq!(
        expiry.map(|date| date.to_string()).as_deref(),
        Some("2029-02-28")
    );
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].contains("Bureau Veritas"));

    // A stated expiry is a fact, never rewritten.
    let mut stated = request.clone();
    stated.expiry_date = Some(chrono::NaiveDate::from_ymd_opt(2030, 1, 1).unwrap());
    let mut warnings = Vec::new();
    assert_eq!(
        resolve_expiry_date(&stated, stated.date_of_test.unwrap(), &mut warnings)
            .map(|date| date.to_string()),
        Some("2030-01-01".into())
    );
    assert!(warnings.is_empty());

    // A number the rule does not know suggests nothing.
    let mut unknown = request.clone();
    unknown.issuer_cert_no = Some("OTHER-1".into());
    let mut warnings = Vec::new();
    assert!(resolve_expiry_date(&unknown, unknown.date_of_test.unwrap(), &mut warnings).is_none());
    assert!(warnings.is_empty());
}

#[test]
fn a_default_day_of_test_is_refused_like_the_reference_binds_it() {
    assert!(date_is_default(
        chrono::NaiveDate::from_ymd_opt(1, 1, 1).unwrap()
    ));
    assert!(!date_is_default(
        chrono::NaiveDate::from_ymd_opt(2026, 1, 15).unwrap()
    ));
}

#[test]
fn a_duplicate_certificate_number_is_reported_on_the_number_field() {
    let error = certificate_unique_error("uq_certificate_org_issuer", Some("INY-1"));
    assert_eq!(error.status, axum::http::StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(error.code, "unique_violation");
    assert!(error.message.contains("INY-1"));
}

#[test]
fn a_duplicate_drawing_number_is_reported_on_the_number_field() {
    let error = drawing_unique_error("idx_drawing_number_rev");
    assert_eq!(error.code, "unique_violation");
    assert!(error.field_errors.as_ref().unwrap().contains_key("number"));
}

#[test]
fn a_duplicate_project_code_is_reported_on_the_code_field() {
    let error = project_unique_error("idx_project_code");
    assert_eq!(error.code, "unique_violation");
    assert!(error.field_errors.as_ref().unwrap().contains_key("code"));
}

#[test]
fn a_duplicate_identity_number_is_reported_on_the_id_field() {
    let error = welder_unique_error("uq_welder_org_id_number");
    assert!(
        error
            .field_errors
            .as_ref()
            .unwrap()
            .contains_key("idNumber")
    );
    let legacy = welder_unique_error("idx_welder_idnumber");
    assert!(legacy.field_errors.is_some());
}

#[test]
fn the_project_row_maps_the_summary_shape_the_client_reads() {
    let row = ProjectRow {
        timezone: "Asia/Ho_Chi_Minh".into(),
        id: 9,
        org_id: 1,
        code: "W2M".into(),
        name: "Name".into(),
        client: "Client".into(),
        location: "Loc".into(),
        site: "Site".into(),
        id_prefix: "W2M".into(),
        id_width: 5,
        cert_no_prefix: "C".into(),
        cert_no_width: 6,
        updated_at: chrono::DateTime::<chrono::Utc>::UNIX_EPOCH,
        updated_by: Some(3),
        version: 2,
    };
    let summary = to_summary(&row);
    assert_eq!(summary.id_width, 5);
    assert_eq!(summary.cert_no_width, 6);
    assert_eq!(summary.version, 2);
}
