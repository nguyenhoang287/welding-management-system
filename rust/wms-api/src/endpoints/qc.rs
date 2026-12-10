use wms_contract::{MutationResult, PagedResult};

use crate::{ApiFailure, WmsApi, encode};

impl WmsApi {
    /// Create an NDT Request from a selection of joints at the NDT step.
    pub async fn create_ndt_request(
        &self,
        project_code: &str,
        request: &wms_contract::qc::CreateNdtRequestRequest,
    ) -> Result<wms_contract::qc::CreateNdtRequestResult, ApiFailure> {
        self.post(
            &format!("/api/v1/projects/{}/ndt-requests", encode(project_code)),
            request,
        )
        .await
    }

    /// List the NDT Requests of this project.
    pub async fn ndt_requests(
        &self,
        project_code: &str,
    ) -> Result<Vec<wms_contract::qc::NdtRequestDto>, ApiFailure> {
        self.get(&format!(
            "/api/v1/projects/{}/ndt-requests",
            encode(project_code)
        ))
        .await
    }

    /// Turn the imported evidence into pipeline verdicts.
    pub async fn apply_ndt_request(
        &self,
        project_code: &str,
        id: i64,
    ) -> Result<wms_contract::qc::ApplyNdtRequestResult, ApiFailure> {
        self.post(
            &format!(
                "/api/v1/projects/{}/ndt-requests/{id}/apply",
                encode(project_code)
            ),
            &serde_json::json!({}),
        )
        .await
    }

    pub async fn qc_inspections(
        &self,
        project_code: &str,
    ) -> Result<Vec<wms_contract::qc::InspectionDto>, ApiFailure> {
        let page: PagedResult<wms_contract::qc::InspectionDto> = self
            .get(&format!(
                "/api/v1/projects/{}/qc/inspections?page=1&pageSize=200",
                encode(project_code)
            ))
            .await?;
        Ok(page.items)
    }

    /// Every attempt on one joint, newest first. The NDT report dialog reads
    /// this once and groups by method; the server already scopes it to the
    /// project and the org fence.
    pub async fn qc_joint_inspections(
        &self,
        project_code: &str,
        drawing_no: &str,
        joint_no: &str,
    ) -> Result<Vec<wms_contract::qc::InspectionDto>, ApiFailure> {
        let page: PagedResult<wms_contract::qc::InspectionDto> = self
            .get(&format!(
                "/api/v1/projects/{}/qc/inspections?page=1&pageSize=200&drawingNo={}&jointNo={}",
                encode(project_code),
                encode(drawing_no),
                encode(joint_no)
            ))
            .await?;
        Ok(page.items)
    }

    /// Append one NDT report (inspection request + result + defects) in a
    /// single call. Used by smoke coverage; the desktop queues the same body
    /// through the outbox.
    pub async fn record_qc_report(
        &self,
        project_code: &str,
        request: &wms_contract::qc::RecordInspectionReportRequest,
    ) -> Result<wms_contract::qc::InspectionDto, ApiFailure> {
        let result: MutationResult<wms_contract::qc::InspectionDto> = self
            .post(
                &format!(
                    "/api/v1/projects/{}/qc/inspections:record",
                    encode(project_code)
                ),
                request,
            )
            .await?;
        Ok(result.entity)
    }

    pub async fn qc_repair_qualification(
        &self,
        project_code: &str,
        repair_id: i64,
        request: &wms_contract::qc::CheckQualificationRequest,
    ) -> Result<wms_contract::qc::QualificationDto, ApiFailure> {
        self.post(
            &format!(
                "/api/v1/projects/{}/qc/repairs/{repair_id}:qualification",
                encode(project_code)
            ),
            request,
        )
        .await
    }

    pub async fn prepare_qc_job(
        &self,
        project_code: &str,
        request: &wms_contract::qc::CreateJobApprovalRequest,
    ) -> Result<wms_contract::qc::JobApprovalDto, ApiFailure> {
        let result: MutationResult<wms_contract::qc::JobApprovalDto> = self
            .post(
                &format!("/api/v1/projects/{}/qc/jobs", encode(project_code)),
                request,
            )
            .await?;
        Ok(result.entity)
    }

    pub async fn qc_job(
        &self,
        project_code: &str,
        job_id: i64,
    ) -> Result<wms_contract::qc::JobApprovalDto, ApiFailure> {
        self.get(&format!(
            "/api/v1/projects/{}/qc/jobs/{job_id}",
            encode(project_code)
        ))
        .await
    }

    pub async fn approve_qc_job(
        &self,
        project_code: &str,
        job_id: i64,
        request: &wms_contract::qc::ApproveJobRequest,
    ) -> Result<wms_contract::qc::JobApprovalDto, ApiFailure> {
        let result: MutationResult<wms_contract::qc::JobApprovalDto> = self
            .post(
                &format!(
                    "/api/v1/projects/{}/qc/jobs/{job_id}:approve",
                    encode(project_code)
                ),
                request,
            )
            .await?;
        Ok(result.entity)
    }

    pub async fn qc_job_report(
        &self,
        project_code: &str,
        job_id: i64,
        format: &str,
    ) -> Result<(String, Vec<u8>), ApiFailure> {
        self.download_file(&format!(
            "/api/v1/projects/{}/qc/jobs/{job_id}:report?format={}",
            encode(project_code),
            encode(format)
        ))
        .await
    }

    pub async fn create_qc_repair(
        &self,
        project_code: &str,
        request: &wms_contract::qc::CreateRepairRequest,
    ) -> Result<wms_contract::qc::RepairDto, ApiFailure> {
        let result: MutationResult<wms_contract::qc::RepairDto> = self
            .post(
                &format!(
                    "/api/v1/projects/{}/qc/inspections/{}/repairs",
                    encode(project_code),
                    request.inspection_id
                ),
                request,
            )
            .await?;
        Ok(result.entity)
    }

    pub async fn set_qc_hold(
        &self,
        project_code: &str,
        request: &wms_contract::qc::SetHoldRequest,
    ) -> Result<wms_contract::qc::HoldDto, ApiFailure> {
        let result: MutationResult<wms_contract::qc::HoldDto> = self
            .post(
                &format!("/api/v1/projects/{}/qc/holds", encode(project_code)),
                request,
            )
            .await?;
        Ok(result.entity)
    }

    pub async fn release_qc_hold(
        &self,
        project_code: &str,
        request: &wms_contract::qc::ReleaseHoldRequest,
    ) -> Result<wms_contract::qc::HoldDto, ApiFailure> {
        let result: MutationResult<wms_contract::qc::HoldDto> = self
            .post(
                &format!(
                    "/api/v1/projects/{}/qc/holds/{}:release",
                    encode(project_code),
                    request.hold_id
                ),
                request,
            )
            .await?;
        Ok(result.entity)
    }

    pub async fn create_qc_inspection(
        &self,
        project_code: &str,
        request: &wms_contract::qc::CreateInspectionRequest,
    ) -> Result<wms_contract::qc::InspectionDto, ApiFailure> {
        let result: MutationResult<wms_contract::qc::InspectionDto> = self
            .post(
                &format!("/api/v1/projects/{}/qc/inspections", encode(project_code)),
                request,
            )
            .await?;
        Ok(result.entity)
    }

    pub async fn record_qc_result(
        &self,
        project_code: &str,
        request: &wms_contract::qc::RecordInspectionResultRequest,
    ) -> Result<wms_contract::qc::InspectionDto, ApiFailure> {
        let result: MutationResult<wms_contract::qc::InspectionDto> = self
            .post(
                &format!(
                    "/api/v1/projects/{}/qc/inspections/{}:result",
                    encode(project_code),
                    request.inspection_id
                ),
                request,
            )
            .await?;
        Ok(result.entity)
    }

    pub async fn qc_defects(
        &self,
        project_code: &str,
        inspection_id: i64,
    ) -> Result<Vec<wms_contract::qc::DefectDto>, ApiFailure> {
        self.get(&format!(
            "/api/v1/projects/{}/qc/inspections/{inspection_id}/defects",
            encode(project_code)
        ))
        .await
    }

    pub async fn add_qc_defect(
        &self,
        project_code: &str,
        request: &wms_contract::qc::AddDefectRequest,
    ) -> Result<wms_contract::qc::DefectDto, ApiFailure> {
        let result: MutationResult<wms_contract::qc::DefectDto> = self
            .post(
                &format!(
                    "/api/v1/projects/{}/qc/inspections/{}/defects",
                    encode(project_code),
                    request.inspection_id
                ),
                request,
            )
            .await?;
        Ok(result.entity)
    }

    pub async fn qc_holds(
        &self,
        project_code: &str,
    ) -> Result<Vec<wms_contract::qc::HoldDto>, ApiFailure> {
        let page: PagedResult<wms_contract::qc::HoldDto> = self
            .get(&format!(
                "/api/v1/projects/{}/qc/holds?page=1&pageSize=200",
                encode(project_code)
            ))
            .await?;
        Ok(page.items)
    }

    pub async fn joint_qc_summary(
        &self,
        project_code: &str,
        drawing: &str,
        joint: &str,
    ) -> Result<wms_contract::qc::JointQcSummaryDto, ApiFailure> {
        self.get(&format!(
            "/api/v1/projects/{}/qc/joints/{}/{}/summary",
            encode(project_code),
            encode(drawing),
            encode(joint)
        ))
        .await
    }
}
