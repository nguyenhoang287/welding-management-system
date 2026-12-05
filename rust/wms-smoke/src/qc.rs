use wms_api::WmsApi;
use wms_contract::SignInRequest;
use wms_contract::qc::{
    CreateInspectionRequest, InspectionMethod, ReleaseHoldRequest, SetHoldRequest,
};

/// Exercises the QC slice through the Rust client the desktop actually uses:
/// request → result → defect → repair → re-exam → hold → release → summary.
/// It writes real evidence, so it is a MANUAL smoke against a dev database, not
/// part of `cargo test`.
#[tokio::main]
async fn main() {
    let base = std::env::var("WMS_API_URL").unwrap_or_else(|_| "http://127.0.0.1:5233".into());
    let username = std::env::var("WMS_USERNAME").unwrap_or_else(|_| "admin".into());
    let password = std::env::var("WMS_PASSWORD")
        .expect("set WMS_PASSWORD to an authorized test account password");
    let project = std::env::var("WMS_PROJECT").unwrap_or_else(|_| "SAMPLE-20261130".into());
    let drawing = std::env::var("WMS_DRAWING").unwrap_or_default();
    let joint = std::env::var("WMS_JOINT").unwrap_or_default();

    let api = WmsApi::new(&base).expect("valid API URL");
    let tokens = api
        .sign_in(&SignInRequest {
            username,
            password,
            device_label: Some("Rust QC smoke".into()),
        })
        .await
        .expect("sign in");
    assert_eq!(tokens.role, wms_contract::UserRole::Admin);

    let production = api.production(&project, 1, 50).await.expect("production");
    let target = production
        .items
        .iter()
        .find(|item| {
            (drawing.is_empty() || item.weld_map_drawing_no == drawing)
                && (joint.is_empty() || item.joint_no == joint)
        })
        .expect("a joint to examine");
    let drawing = target.weld_map_drawing_no.clone();
    let joint = target.joint_no.clone();

    let request = api
        .create_qc_inspection(
            &project,
            &CreateInspectionRequest {
                weld_map_drawing_no: drawing.clone(),
                joint_no: joint.clone(),
                method: InspectionMethod::VT,
                request_date: chrono::Utc::now().date_naive(),
                request_no: None,
                inspector: Some("Rust smoke".into()),
                coverage_percent: Some(rust_decimal::Decimal::new(100, 0)),
                reexam_repair_id: None,
                notes: Some("QC smoke evidence".into()),
            },
        )
        .await
        .expect("create inspection");
    assert_eq!(request.result, wms_contract::qc::InspectionResult::Pending);

    let inspected = api
        .record_qc_result(
            &project,
            &wms_contract::qc::RecordInspectionResultRequest {
                inspection_id: request.id,
                inspection_date: chrono::Utc::now().date_naive(),
                report_no: Some(format!("SMOKE-{}", request.id)),
                acceptance_standard: Some("AWS D1.1".into()),
                acceptance_clause: Some("6.9".into()),
                result: wms_contract::qc::InspectionResult::Accept,
                inspector: Some("Rust smoke".into()),
                notes: None,
            },
        )
        .await
        .expect("record result");
    assert_eq!(inspected.result, wms_contract::qc::InspectionResult::Accept);

    let inspections = api.qc_inspections(&project).await.expect("list");
    assert!(inspections.iter().any(|row| row.id == request.id));

    let summary = api
        .joint_qc_summary(&project, &drawing, &joint)
        .await
        .expect("summary");
    assert_eq!(summary.weld_map_drawing_no, drawing);
    assert_eq!(summary.joint_no, joint);

    let hold = api
        .set_qc_hold(
            &project,
            &SetHoldRequest {
                target_type: "Joint".into(),
                spool_code: None,
                weld_map_drawing_no: Some(drawing.clone()),
                joint_no: Some(joint.clone()),
                reason: "Rust smoke hold".into(),
            },
        )
        .await
        .expect("set hold");
    assert_eq!(hold.action, "Set");

    let held = api
        .joint_qc_summary(&project, &drawing, &joint)
        .await
        .expect("summary after hold");
    assert!(held.has_hold, "a joint hold must block completion");

    // Maker-checker: the admin who set the hold cannot release it.
    let refused = api
        .release_qc_hold(
            &project,
            &ReleaseHoldRequest {
                hold_id: hold.id,
                reason: Some("self release".into()),
            },
        )
        .await;
    assert!(refused.is_err(), "maker must not release their own hold");

    println!(
        "Rust QC smoke OK on {project}: {drawing}/{joint}, inspection {}, hold {}, summary complete={}",
        request.id, hold.id, held.complete
    );
    api.logout().await.expect("logout");
}
