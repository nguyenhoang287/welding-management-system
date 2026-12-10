//! Network loaders, offline SQLite cache, outbox writes, import, and pure
//! form validation for the QC screen.

use std::collections::BTreeMap;
use std::sync::Arc;

use chrono::NaiveDate;
use dioxus::prelude::*;
use wms_api::{ApiFailure, WmsApi};
use wms_contract::PagedResult;
use wms_contract::qc::{
    CheckQualificationRequest, InspectionMethod, InspectionResult, JobApprovalDto, QualificationDto,
};
use wms_storage::SqliteStore;
use wms_sync::SyncStore;

use crate::qc_pending::PendingQcWrite;

pub(super) type FieldErrors = BTreeMap<String, String>;

#[derive(Clone, Copy)]
pub(super) struct TransferState {
    pub(super) busy: Signal<bool>,
    pub(super) export_folder: Signal<crate::files::ExportFolder>,
}

/// Reads one page of a QC list under the same key that outbox cache
/// invalidation drops. Returns `(page, served_from_cache)`.
pub(super) async fn fetch_page<T>(
    api: &WmsApi,
    store: &SqliteStore,
    base: &str,
    query: &str,
) -> Result<(PagedResult<T>, bool), ApiFailure>
where
    T: serde::de::DeserializeOwned + serde::Serialize,
{
    let key = wms_sync::cache_keys::key_for(base, Some(query));
    let path = format!("{base}?{query}");
    let fetched: Result<PagedResult<T>, ApiFailure> = api.get(&path).await;
    match fetched {
        Ok(page) => {
            if let Ok(body) = serde_json::to_vec(&page) {
                let _ = store
                    .cache_put(wms_sync::CachedResponse {
                        resource_key: key,
                        body,
                        fetched_at: chrono::Utc::now(),
                    })
                    .await;
            }
            Ok((page, false))
        }
        Err(error) if error.is_offline() => match store.cache_get(&key).await {
            Ok(Some(cached)) => match serde_json::from_slice(&cached.body) {
                Ok(page) => Ok((page, true)),
                Err(_) => Err(error),
            },
            _ => Err(error),
        },
        Err(error) => Err(error),
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct DefectDraft {
    pub(super) defect_type: String,
    pub(super) location: String,
    pub(super) length: Option<f64>,
    pub(super) unit: Option<String>,
}

pub(super) fn draft_defect(
    defect_type: &str,
    location: &str,
    length: &str,
    unit: &str,
) -> Result<DefectDraft, FieldErrors> {
    let mut errors = FieldErrors::new();
    let defect_type = defect_type.trim();
    if defect_type.is_empty() {
        errors.insert("defectType".into(), "A defect type is required.".into());
    }
    let location = location.trim();
    if location.is_empty() {
        errors.insert("location".into(), "A location is required.".into());
    }
    let length = record_measure(&mut errors, "length", optional_measure("Length", length));
    if !errors.is_empty() {
        return Err(errors);
    }
    Ok(DefectDraft {
        defect_type: defect_type.to_string(),
        location: location.to_string(),
        length,
        unit: nonempty(unit),
    })
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct InspectionDraft {
    pub(super) drawing: String,
    pub(super) joint: String,
    pub(super) request_date: NaiveDate,
    pub(super) reexam_repair_id: Option<i64>,
}

pub(super) fn draft_inspection(
    drawing: &str,
    joint: &str,
    request_date: &str,
    reexam_repair_id: &str,
) -> Result<InspectionDraft, FieldErrors> {
    let mut errors = FieldErrors::new();

    let drawing = drawing.trim();
    if drawing.is_empty() {
        errors.insert(
            "weldMapDrawingNo".into(),
            "A drawing number is required.".into(),
        );
    }
    let joint = joint.trim();
    if joint.is_empty() {
        errors.insert("jointNo".into(), "A joint number is required.".into());
    }
    let request_date = match parse_date(request_date) {
        Some(date) => Some(date),
        None => {
            errors.insert(
                "requestDate".into(),
                "Enter the request date as YYYY-MM-DD.".into(),
            );
            None
        }
    };
    let reexam_repair_id = match optional_id(reexam_repair_id) {
        Ok(value) => value,
        Err(message) => {
            errors.insert("reexamRepairId".into(), message.to_string());
            None
        }
    };

    if !errors.is_empty() {
        return Err(errors);
    }
    let Some(request_date) = request_date else {
        return Err(errors);
    };
    Ok(InspectionDraft {
        drawing: drawing.to_string(),
        joint: joint.to_string(),
        request_date,
        reexam_repair_id,
    })
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct RepairDraft {
    pub(super) repair_date: NaiveDate,
    pub(super) welder_id: Option<i64>,
    pub(super) wps_revision_id: Option<i64>,
    pub(super) certificate_id: Option<i64>,
    pub(super) thickness: Option<f64>,
    pub(super) outside_diameter: Option<f64>,
}

pub(super) fn draft_repair(
    repair_date: &str,
    welder_id: &str,
    wps_revision_id: &str,
    certificate_id: &str,
    thickness: &str,
    outside_diameter: &str,
) -> Result<RepairDraft, FieldErrors> {
    let mut errors = FieldErrors::new();

    let repair_date = match parse_date(repair_date) {
        Some(date) => Some(date),
        None => {
            errors.insert(
                "repairDate".into(),
                "Enter the repair date as YYYY-MM-DD.".into(),
            );
            None
        }
    };
    let welder_id = record_id(&mut errors, "welderId", optional_id(welder_id));
    let wps_revision_id = record_id(&mut errors, "wpsRevisionId", optional_id(wps_revision_id));
    let certificate_id = record_id(&mut errors, "certificateId", optional_id(certificate_id));
    let thickness = record_measure(
        &mut errors,
        "thickness",
        optional_measure("Thickness", thickness),
    );
    let outside_diameter = record_measure(
        &mut errors,
        "outsideDiameter",
        optional_measure("Outside diameter", outside_diameter),
    );

    if !errors.is_empty() {
        return Err(errors);
    }
    let Some(repair_date) = repair_date else {
        return Err(errors);
    };
    Ok(RepairDraft {
        repair_date,
        welder_id,
        wps_revision_id,
        certificate_id,
        thickness,
        outside_diameter,
    })
}

fn record_id(
    errors: &mut FieldErrors,
    field: &str,
    result: Result<Option<i64>, &'static str>,
) -> Option<i64> {
    match result {
        Ok(value) => value,
        Err(message) => {
            errors.insert(field.to_string(), message.to_string());
            None
        }
    }
}

fn record_measure(
    errors: &mut FieldErrors,
    field: &str,
    result: Result<Option<f64>, String>,
) -> Option<f64> {
    match result {
        Ok(value) => value,
        Err(message) => {
            errors.insert(field.to_string(), message);
            None
        }
    }
}

pub(super) fn optional_id(value: &str) -> Result<Option<i64>, &'static str> {
    let value = value.trim();
    if value.is_empty() {
        return Ok(None);
    }
    match value.parse::<i64>() {
        Ok(id) if id > 0 => Ok(Some(id)),
        _ => Err("Use a whole number greater than zero."),
    }
}

fn optional_measure(label: &str, value: &str) -> Result<Option<f64>, String> {
    let value = value.trim();
    if value.is_empty() {
        return Ok(None);
    }
    match value.parse::<f64>() {
        Ok(number) if number.is_finite() && number >= 0.0 => Ok(Some(number)),
        _ => Err(format!("{label} must be a number that is zero or greater.")),
    }
}

pub(super) fn enqueue(
    api: Arc<WmsApi>,
    store: Arc<SqliteStore>,
    write: Result<PendingQcWrite, serde_json::Error>,
    on_error: EventHandler<String>,
    mut reload: Signal<u32>,
) {
    spawn(async move {
        match write {
            Ok(write) => {
                if let Err(error) = store.enqueue(api.stamp_entry(write.to_entry())).await {
                    on_error.call(error.to_string());
                }
                if let Err(error) = api.drain_outbox(store.as_ref()).await {
                    on_error.call(error.to_string());
                }
            }
            Err(error) => on_error.call(error.to_string()),
        }
        reload += 1;
    });
}

pub(super) struct ImportQcContext {
    pub(super) api: Arc<WmsApi>,
    pub(super) store: Arc<SqliteStore>,
    pub(super) project: String,
    pub(super) transfer: TransferState,
    pub(super) on_notice: EventHandler<String>,
    pub(super) on_error: EventHandler<String>,
    pub(super) reload: Signal<u32>,
}

pub(super) fn import_qc(files: Vec<dioxus::html::FileData>, mut context: ImportQcContext) {
    if (context.transfer.busy)() {
        return;
    }
    context.transfer.busy.set(true);
    spawn(async move {
        let Some(file) = files.into_iter().next() else {
            context.transfer.busy.set(false);
            return;
        };
        let path = format!(
            "/api/v1/projects/{}/qc/inspections:import",
            urlencoding::encode(&context.project)
        );
        let imported = match file.read_bytes().await {
            Ok(bytes) => {
                context
                    .api
                    .import_file(context.store.as_ref(), &path, &file.name(), bytes.to_vec())
                    .await
            }
            Err(error) => Err(ApiFailure::Invalid(error.to_string())),
        };
        context.transfer.busy.set(false);
        match imported {
            Ok(report) => context.on_notice.call(format!(
                "QC import: {} rows, {} created, {} updated.",
                report.row_count, report.created, report.updated
            )),
            Err(error) => context.on_error.call(error.to_string()),
        }
        context.reload += 1;
    });
}

pub(super) fn check_qualification(
    api: Arc<WmsApi>,
    project: String,
    request: CheckQualificationRequest,
    mut qualification: Signal<Option<QualificationDto>>,
    on_error: EventHandler<String>,
) {
    spawn(async move {
        match api
            .qc_repair_qualification(&project, request.repair_id, &request)
            .await
        {
            Ok(value) => qualification.set(Some(value)),
            Err(error) => on_error.call(error.to_string()),
        }
    });
}

pub(super) fn load_job(
    api: Arc<WmsApi>,
    project: String,
    job_id: i64,
    mut job: Signal<Option<JobApprovalDto>>,
    on_error: EventHandler<String>,
) {
    spawn(async move {
        match api.qc_job(&project, job_id).await {
            Ok(value) => job.set(Some(value)),
            Err(error) => on_error.call(error.to_string()),
        }
    });
}

pub(super) fn today() -> String {
    crate::today::local_today_text()
}

pub(super) fn parse_date(value: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(value, "%Y-%m-%d").ok()
}

pub(super) fn parse_method(value: &str) -> InspectionMethod {
    match value {
        "FitUp" => InspectionMethod::FitUp,
        "VT" => InspectionMethod::VT,
        "UT" => InspectionMethod::UT,
        "MT" => InspectionMethod::MT,
        "PT" => InspectionMethod::PT,
        "PMI" => InspectionMethod::PMI,
        "PWHT" => InspectionMethod::PWHT,
        "PAUT" => InspectionMethod::PAUT,
        "MTAG" => InspectionMethod::MTAG,
        _ => InspectionMethod::RT,
    }
}

pub(super) fn parse_result(value: &str) -> InspectionResult {
    match value {
        "Reject" => InspectionResult::Reject,
        "Repair" => InspectionResult::Repair,
        "Rework" => InspectionResult::Rework,
        _ => InspectionResult::Accept,
    }
}

pub(super) fn nonempty(value: &str) -> Option<String> {
    let value = value.trim();
    if value.is_empty() {
        None
    } else {
        Some(value.into())
    }
}
