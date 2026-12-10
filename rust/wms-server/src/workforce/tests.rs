use super::*;

fn day(month: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, month, day).unwrap()
}

#[test]
fn workforce_dtos_keep_the_dotnet_wire_names() {
    let stamp = DateTime::from_timestamp(1_700_000_000, 0).unwrap();

    let employment = serde_json::to_value(employment_dto(
        &EmploymentRow {
            id: 1,
            org_id: 1,
            welder_id: 7,
            start_date: day(1, 1),
            end_date: None,
            status: "Active".into(),
            employment_type: "Employee".into(),
            role: None,
            role_title: None,
            grade: None,
            notes: None,
            created_at: stamp,
            created_by: None,
            updated_at: stamp,
            updated_by: Some(3),
            version: 1,
        },
        day(3, 1),
    ))
    .unwrap();
    assert_eq!(employment["welderId"], 7);
    assert_eq!(employment["startDate"], "2026-01-01");
    assert_eq!(employment["endDate"], Value::Null);
    assert_eq!(employment["employmentType"], "Employee");
    assert_eq!(employment["coversToday"], true);
    assert_eq!(employment["createdBy"], Value::Null);
    assert_eq!(employment["updatedBy"], 3);
    assert!(employment.get("start_date").is_none());

    let availability = serde_json::to_value(availability_dto(
        &AvailabilityRow {
            id: 2,
            org_id: 1,
            welder_id: 7,
            start_date: day(2, 1),
            end_date: Some(day(2, 28)),
            kind: "Warning".into(),
            status: None,
            reason: "A reason".into(),
            notes: None,
            created_at: stamp,
            created_by: None,
            updated_at: stamp,
            updated_by: None,
            version: 2,
        },
        "Available",
    ))
    .unwrap();
    assert_eq!(availability["welderId"], 7);
    assert_eq!(availability["endDate"], "2026-02-28");
    assert_eq!(availability["todayStatus"], "Available");
    assert_eq!(availability["status"], Value::Null);
    assert_eq!(availability["version"], 2);

    let training = serde_json::to_value(training_dto(
        &TrainingRow {
            id: 3,
            org_id: 1,
            welder_id: 7,
            training_type: "SMAW".into(),
            provider: None,
            completed_date: day(1, 10),
            valid_until: None,
            certificate_ref: None,
            notes: None,
            created_at: stamp,
            created_by: None,
            updated_at: stamp,
            updated_by: None,
            version: 1,
        },
        day(3, 1),
    ))
    .unwrap();
    assert_eq!(training["welderId"], 7);
    assert_eq!(training["trainingType"], "SMAW");
    assert_eq!(training["completedDate"], "2026-01-10");
    assert_eq!(training["validUntil"], Value::Null);
    assert!(training["status"].as_str().is_some());
    assert!(training.get("training_type").is_none());
}

fn period(start: NaiveDate, end: Option<NaiveDate>) -> EmploymentPeriod {
    EmploymentPeriod {
        id: None,
        welder_id: Some(1),
        start: Some(start),
        end,
        status: Some("Active".into()),
        employment_type: Some("Employee".into()),
        role: None,
        grade: None,
        notes: None,
    }
}

fn block(start: NaiveDate, end: Option<NaiveDate>, kind: &str) -> AvailabilityBlockRuleInput {
    AvailabilityBlockRuleInput {
        start: Some(start),
        end,
        status: None,
        kind: kind.into(),
        reason: "A reason".into(),
    }
}

#[test]
fn inclusive_employment_timeline_allows_adjacent_but_not_overlapping_periods() {
    let mut adjacent = vec![period(day(1, 1), Some(day(1, 31))), period(day(2, 1), None)];
    assert!(validate_employment_timeline(&adjacent).is_empty());
    adjacent[1].start = Some(day(1, 31));
    assert!(
        validate_employment_timeline(&adjacent)
            .iter()
            .any(|error| error.contains("overlap"))
    );
}

#[test]
fn only_one_employment_period_may_be_open_ended() {
    let periods = vec![period(day(1, 1), None), period(day(2, 1), None)];
    assert!(
        validate_employment_timeline(&periods)
            .iter()
            .any(|error| error.contains("Only one"))
    );
}

#[test]
fn unavailable_beats_warning_and_reasons_are_distinct() {
    let blocks = vec![
        block(day(3, 1), Some(day(3, 31)), "Warning"),
        block(day(3, 10), Some(day(3, 20)), "Unavailable"),
        block(day(3, 11), Some(day(3, 12)), "Unavailable"),
    ];
    let (status, reasons) = resolve_availability(&blocks, day(3, 15));
    assert_eq!(status, "Unavailable");
    assert_eq!(reasons, vec!["A reason"]);
}

#[test]
fn training_status_uses_inclusive_expiring_boundary() {
    assert_eq!(training_status(None, day(3, 1)), "No Expiry");
    assert_eq!(training_status(Some(day(2, 28)), day(3, 1)), "Expired");
    assert_eq!(
        training_status(Some(day(3, 31)), day(3, 1)),
        "Expiring Soon"
    );
    assert_eq!(training_status(Some(day(4, 1)), day(3, 1)), "Current");
}

#[test]
fn readiness_refuses_missing_qualification_but_empty_employment_is_not_a_reason() {
    let (status, reasons, _) = assess_readiness(day(3, 1), "Active", &[], &[], &[], true);
    // .NET treats the empty employment result as a dimension that was not
    // supplied; the missing qualification is the factual refusal.
    assert_eq!(status, "Not ready");
    assert!(
        reasons
            .iter()
            .any(|reason| reason.contains("qualification"))
    );
    assert!(
        reasons
            .iter()
            .all(|reason| !reason.contains("No employment"))
    );

    let (status, reasons, warnings) = assess_readiness(
        day(3, 1),
        "Active",
        &[period(day(1, 1), None)],
        &[],
        &[],
        true,
    );
    assert_eq!(status, "Not ready");
    assert!(
        reasons
            .iter()
            .any(|reason| reason.contains("qualification"))
    );
    assert!(warnings.is_empty());
}

#[test]
fn readiness_with_complete_positive_evidence_is_ready() {
    // A readable block outside the requested day keeps the availability
    // dimension free; the covering employment and active certificate are the
    // positive evidence .NET uses for Ready.
    let (status, reasons, warnings) = assess_readiness(
        day(3, 1),
        "Active",
        &[period(day(1, 1), None)],
        &[block(day(1, 1), Some(day(1, 31)), "Available")],
        &["Active".into()],
        true,
    );
    assert_eq!(status, "Ready");
    assert!(reasons.is_empty());
    assert!(warnings.is_empty());
}

#[test]
fn invalid_query_day_is_refused_instead_of_guessed() {
    let error = parse_day(Some("not-a-day")).unwrap_err();
    assert_eq!(error.code, "validation_failed");
    assert!(error.field_errors.as_ref().unwrap().contains_key("on"));
}
