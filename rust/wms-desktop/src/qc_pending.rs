use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use wms_contract::qc::{
    AddDefectRequest, ApproveJobRequest, CreateInspectionRequest, CreateJobApprovalRequest,
    CreateRepairRequest, RecordInspectionReportRequest, RecordInspectionResultRequest,
    ReleaseHoldRequest, SetHoldRequest,
};
use wms_sync::{OutboxEntry, OutboxStatus, resource_key};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingQcWrite {
    pub id: String,
    pub project_code: String,
    pub drawing: String,
    pub joint_no: String,
    pub idempotency_key: String,
    pub resource_key: String,
    pub method: String,
    pub path: String,
    pub body: Vec<u8>,
    pub status: OutboxStatus,
    pub attempts: i32,
    pub next_retry_at: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
    pub created_at: DateTime<Utc>,
}

impl PendingQcWrite {
    pub fn inspection(
        project_code: String,
        request: CreateInspectionRequest,
    ) -> Result<Self, serde_json::Error> {
        let path = format!(
            "/api/v1/projects/{}/qc/inspections",
            urlencoding::encode(&project_code)
        );
        Self::new(
            project_code,
            request.weld_map_drawing_no.clone(),
            request.joint_no.clone(),
            "POST",
            path,
            &request,
        )
    }

    /// One NDT report: the server reuses the open attempt for that method,
    /// or opens one, then appends the result and its defects. A single outbox
    /// entry means a retry cannot split the report into two attempts.
    pub fn report(
        project_code: String,
        request: RecordInspectionReportRequest,
    ) -> Result<Self, serde_json::Error> {
        let path = format!(
            "/api/v1/projects/{}/qc/inspections:record",
            urlencoding::encode(&project_code)
        );
        Self::new(
            project_code,
            request.weld_map_drawing_no.clone(),
            request.joint_no.clone(),
            "POST",
            path,
            &request,
        )
    }

    pub fn result(
        project_code: String,
        request: RecordInspectionResultRequest,
    ) -> Result<Self, serde_json::Error> {
        let path = format!(
            "/api/v1/projects/{}/qc/inspections/{}:result",
            urlencoding::encode(&project_code),
            request.inspection_id
        );
        Self::new(
            project_code,
            String::new(),
            request.inspection_id.to_string(),
            "POST",
            path,
            &request,
        )
    }

    pub fn defect(
        project_code: String,
        drawing: String,
        joint_no: String,
        request: AddDefectRequest,
    ) -> Result<Self, serde_json::Error> {
        let path = format!(
            "/api/v1/projects/{}/qc/inspections/{}/defects",
            urlencoding::encode(&project_code),
            request.inspection_id
        );
        Self::new(project_code, drawing, joint_no, "POST", path, &request)
    }

    pub fn repair(
        project_code: String,
        drawing: String,
        joint_no: String,
        request: CreateRepairRequest,
    ) -> Result<Self, serde_json::Error> {
        let path = format!(
            "/api/v1/projects/{}/qc/inspections/{}/repairs",
            urlencoding::encode(&project_code),
            request.inspection_id
        );
        Self::new(project_code, drawing, joint_no, "POST", path, &request)
    }

    pub fn hold(project_code: String, request: SetHoldRequest) -> Result<Self, serde_json::Error> {
        let path = format!(
            "/api/v1/projects/{}/qc/holds",
            urlencoding::encode(&project_code)
        );
        let drawing = request.weld_map_drawing_no.clone().unwrap_or_default();
        let joint_no = request
            .joint_no
            .clone()
            .or_else(|| request.spool_code.clone())
            .unwrap_or_default();
        Self::new(project_code, drawing, joint_no, "POST", path, &request)
    }

    /// A release is keyed to the hold it closes, so a retry can never release a
    /// second hold. The drawing/joint are not on the wire here; the hold id is the
    /// resource identity.
    pub fn release(
        project_code: String,
        request: ReleaseHoldRequest,
    ) -> Result<Self, serde_json::Error> {
        let path = format!(
            "/api/v1/projects/{}/qc/holds/{}:release",
            urlencoding::encode(&project_code),
            request.hold_id
        );
        Self::new(
            project_code,
            String::new(),
            request.hold_id.to_string(),
            "POST",
            path,
            &request,
        )
    }

    pub fn job(
        project_code: String,
        request: CreateJobApprovalRequest,
    ) -> Result<Self, serde_json::Error> {
        let path = format!(
            "/api/v1/projects/{}/qc/jobs",
            urlencoding::encode(&project_code)
        );
        let identity = if request.target_type == "Joint" {
            format!(
                "{}:{}",
                request.weld_map_drawing_no.clone().unwrap_or_default(),
                request.joint_no.clone().unwrap_or_default()
            )
        } else {
            format!("spool:{}", request.spool_code.clone().unwrap_or_default())
        };
        Self::new(
            project_code,
            identity,
            String::new(),
            "POST",
            path,
            &request,
        )
    }

    pub fn approve_job(
        project_code: String,
        job_id: i64,
        request: ApproveJobRequest,
    ) -> Result<Self, serde_json::Error> {
        let path = format!(
            "/api/v1/projects/{}/qc/jobs/{job_id}:approve",
            urlencoding::encode(&project_code)
        );
        Self::new(
            project_code,
            String::new(),
            job_id.to_string(),
            "POST",
            path,
            &request,
        )
    }

    pub fn new<B: Serialize>(
        project_code: String,
        drawing: String,
        joint_no: String,
        method: &str,
        path: String,
        body: &B,
    ) -> Result<Self, serde_json::Error> {
        let body = serde_json::to_vec(body)?;
        let id = Uuid::new_v4().to_string();
        let idempotency_key = Uuid::new_v4().to_string();
        let resource_key = format!(
            "{}:{}:{}",
            resource_key(method, &path),
            if drawing.is_empty() {
                &joint_no
            } else {
                &drawing
            },
            joint_no
        );
        Ok(Self {
            id,
            project_code,
            drawing,
            joint_no,
            idempotency_key,
            resource_key,
            method: method.into(),
            path,
            body,
            status: OutboxStatus::Pending,
            attempts: 0,
            next_retry_at: None,
            last_error: None,
            created_at: Utc::now(),
        })
    }

    pub fn to_entry(&self) -> OutboxEntry {
        OutboxEntry {
            id: self.id.clone(),
            origin: None,
            resource_key: self.resource_key.clone(),
            method: self.method.clone(),
            path: self.path.clone(),
            project_code: Some(self.project_code.clone()),
            headers: [("Idempotency-Key".to_string(), self.idempotency_key.clone())]
                .into_iter()
                .collect(),
            body: self.body.clone(),
            status: self.status,
            attempts: self.attempts,
            next_retry_at: self.next_retry_at,
            last_error: self.last_error.clone(),
            conflict_json: None,
            created_at: self.created_at,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_report_is_one_queued_entry_on_the_record_route() {
        let write = PendingQcWrite::report(
            "P-1".into(),
            wms_contract::qc::RecordInspectionReportRequest {
                weld_map_drawing_no: "WM-1".into(),
                joint_no: "J-1".into(),
                method: wms_contract::qc::InspectionMethod::UT,
                inspection_date: chrono::NaiveDate::from_ymd_opt(2026, 12, 3).unwrap(),
                request_date: None,
                request_no: None,
                report_no: Some("UT-1".into()),
                acceptance_standard: Some("ASME IX".into()),
                acceptance_clause: Some("QW-191".into()),
                result: wms_contract::qc::InspectionResult::Accept,
                inspector: Some("QC".into()),
                notes: None,
                coverage_percent: None,
                defects: Vec::new(),
            },
        )
        .unwrap();
        assert!(write.path.ends_with("/qc/inspections:record"));
        assert!(write.resource_key.contains("WM-1"));
        assert!(write.resource_key.contains("J-1"));
        assert_eq!(
            write.idempotency_key,
            write.to_entry().headers["Idempotency-Key"]
        );
    }

    #[test]
    fn queued_qc_write_keeps_stable_key_and_joint_resource() {
        let write = PendingQcWrite::inspection(
            "P-1".into(),
            CreateInspectionRequest {
                weld_map_drawing_no: "WM-1".into(),
                joint_no: "J-1".into(),
                method: wms_contract::qc::InspectionMethod::RT,
                request_date: chrono::NaiveDate::from_ymd_opt(2026, 11, 25).unwrap(),
                request_no: None,
                inspector: None,
                coverage_percent: None,
                reexam_repair_id: None,
                notes: None,
            },
        )
        .unwrap();
        assert_eq!(
            write.idempotency_key,
            write.to_entry().headers["Idempotency-Key"]
        );
        assert!(write.resource_key.contains("WM-1"));
        assert!(write.resource_key.contains("J-1"));
    }
}
