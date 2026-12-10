use super::*;
use serde_json::{Value, json};

#[tokio::test]
async fn qc_write_refusals_use_the_shared_422_envelope() {
    use axum::body::to_bytes;

    let cases = [
        (
            ApiError::rejected_by_rule("No active qualification is available."),
            "rejected_by_rule",
            "No active qualification is available.",
            None,
        ),
        (
            ApiError::unique_violation(Some("reportNo"), "Report number RT-1 already exists."),
            "unique_violation",
            "Report number RT-1 already exists.",
            Some("reportNo"),
        ),
    ];
    for (error, code, message, field) in cases {
        let response = error.into_response();
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 64 * 1024).await.unwrap();
        let json: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(status, axum::http::StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(json["error"]["code"], code);
        assert_eq!(json["error"]["message"], message);
        assert_eq!(json["error"]["rowErrors"], Value::Null);
        assert_eq!(json["error"]["conflict"], Value::Null);
        match field {
            Some(name) => assert_eq!(json["error"]["fieldErrors"][name], message),
            None => assert_eq!(json["error"]["fieldErrors"], Value::Null),
        }
    }
}

#[test]
fn the_wire_request_bodies_deserialize_the_contract_shape() {
    let result: RecordInspectionResultRequest = serde_json::from_value(json!({
        "inspectionId": 7, "inspectionDate": "2026-11-24",
        "reportNo": "RT-1", "result": "Reject", "inspector": "Inspector A"
    }))
    .expect("result request");
    assert_eq!(result.inspection_id, 7);
    assert_eq!(result.result, InspectionResult::Reject);

    let repair: CreateRepairRequest = serde_json::from_value(json!({
        "inspectionId": 7, "repairDate": "2026-11-25",
        "requiredReexamMethod": "RT", "thickness": 12.0
    }))
    .expect("repair request");
    assert_eq!(repair.required_reexam_method, InspectionMethod::RT);

    let hold: SetHoldRequest = serde_json::from_value(json!({
        "targetType": "Joint", "weldMapDrawingNo": "WM-1",
        "jointNo": "J-1", "reason": "Waiting for NCR"
    }))
    .expect("hold request");
    assert_eq!(hold.target_type, "Joint");
}

#[test]
fn catalogue_labels_round_trip_through_the_db_spelling() {
    for method in InspectionMethod::ALL {
        assert_eq!(method_of_db(method_label(method)), Some(method));
    }
    for result in [
        InspectionResult::Pending,
        InspectionResult::Accept,
        InspectionResult::Reject,
        InspectionResult::Repair,
        InspectionResult::Rework,
    ] {
        assert_eq!(result_of_db(result_label(result)), Some(result));
    }
    assert_eq!(method_of_db("Fit-up"), None);
}

#[test]
fn the_requirements_line_is_stored_after_the_human_notes() {
    let snapshot = requirement_snapshot(
        Some("SMAW"),
        Some("3G"),
        Some("S355"),
        Some(Decimal::new(12, 0)),
        None,
        Some("Backing"),
    );
    let stored = format!("reground root pass\n{snapshot}");
    assert_eq!(
        strip_job_requirements(Some(&stored)).as_deref(),
        Some("reground root pass")
    );
    // No human notes: the row stores "\n{...}", and the DTO reads null,
    // never a lone JSON object a person could be thought to have typed.
    assert_eq!(strip_job_requirements(Some(&format!("\n{snapshot}"))), None);
    assert_eq!(strip_job_requirements(None), None);

    // The stored line parses back into the job input, dated at the repair.
    let job = parse_job_requirements(
        Some(&stored),
        NaiveDate::from_ymd_opt(2026, 11, 28).unwrap(),
    );
    assert_eq!(job.process.as_deref(), Some("SMAW"));
    assert_eq!(job.position.as_deref(), Some("3G"));
    assert_eq!(job.base_material.as_deref(), Some("S355"));
    assert_eq!(job.thickness, Some(Decimal::new(12, 0)));
    assert_eq!(job.outside_diameter, None);
    assert_eq!(job.backing.as_deref(), Some("Backing"));
    assert_eq!(
        job.action_date,
        Some(NaiveDate::from_ymd_opt(2026, 11, 28).unwrap())
    );
}

#[test]
fn a_hand_edited_requirements_line_reads_as_unknown() {
    let job = parse_job_requirements(
        Some("notes\n{\"process\": NOT-JSON"),
        NaiveDate::from_ymd_opt(2026, 11, 28).unwrap(),
    );
    assert_eq!(job.process, None);
    let job = parse_job_requirements(None, NaiveDate::from_ymd_opt(2026, 11, 28).unwrap());
    assert_eq!(job.process, None);
}

#[test]
fn the_frozen_evidence_row_skips_nulls_and_keeps_the_decision() {
    let row = EvidenceRow {
        request_id: "QC-ABC".into(),
        weld_map_drawing_no: "WM-1".into(),
        joint_no: "J-1".into(),
        method: "RT".into(),
        request_date: NaiveDate::from_ymd_opt(2026, 11, 24).unwrap(),
        request_no: Some("R-1".into()),
        coverage_percent: Some(Decimal::new(50, 0)),
        result: "Accept".into(),
        inspection_date: Some(NaiveDate::from_ymd_opt(2026, 11, 26).unwrap()),
        report_no: Some("RT-1".into()),
        acceptance_standard: Some("AWS D1.1".into()),
        acceptance_clause: Some("6.9".into()),
        inspector: Some("QC".into()),
        defect_count: 2,
        total_defect_length: None,
        defect_unit: None,
        repair_id: None,
        welder_id: None,
        welder_name: None,
        wps_revision_id: None,
        wps_no: None,
        certificate_id: None,
    };
    let value = evidence_json(&row, "Eligible");
    assert_eq!(value["requestId"], "QC-ABC");
    assert_eq!(value["method"], "RT");
    assert_eq!(value["result"], "Accept");
    assert_eq!(value["defectCount"], 2);
    assert_eq!(value["coveragePercent"], 50);
    assert_eq!(value["qualificationDecision"], "Eligible");
    // WhenWritingNull on the .NET side: an absent field is absent, not a
    // JSON null a reader would have to interpret.
    assert!(value.get("totalDefectLength").is_none());
    assert!(value.get("repairId").is_none());
    assert!(value.get("welderName").is_none());
}

#[test]
fn ids_are_server_generated_in_the_reference_shape() {
    assert_eq!(new_request_id().len(), "QC-XXXXXXXXXXXXXXXX".len());
    assert!(new_request_id().starts_with("QC-"));
    assert!(new_job_no().starts_with("QCJ-"));
    assert_ne!(new_request_id(), new_request_id());
}

#[test]
fn decimal_conversions_stay_exact_for_column_scales() {
    assert_eq!(f64_of(Decimal::new(1250, 2)), 12.5);
    assert_eq!(f64_of(Decimal::new(155, 1)), 15.5);
    assert_eq!(decimal_of(12.5), Decimal::new(125, 1));
    // Beyond the 96-bit mantissa the sentinel overflows every rule cap.
    let huge = decimal_of(f64::MAX);
    assert!(huge > InspectionLifecycleRules::MAX_MEASUREMENT);
    assert!(huge > Decimal::new(100, 0));
}

#[test]
fn the_qc_import_report_is_the_register_shape_the_desktop_decodes() {
    // `WmsApi::import_file` deserialises `ImportReport` for every import
    // route. The QC port answered `rows`/`createdRequests`/`createdFacts`,
    // so a SUCCESSFUL QC import surfaced as "missing field rowCount".
    let value = serde_json::to_value(ImportReport {
        row_count: 3,
        created: 2,
        updated: 1,
        warnings: vec!["kept".into()],
    })
    .expect("serialize");
    assert_eq!(value["rowCount"], 3);
    assert_eq!(value["created"], 2);
    assert_eq!(value["updated"], 1);
    assert_eq!(value["warnings"][0], "kept");
    assert!(value.get("rows").is_none());
    assert!(value.get("createdRequests").is_none());
    assert!(value.get("createdFacts").is_none());
}
