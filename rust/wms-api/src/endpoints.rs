use reqwest::Method;
use serde::de::Error as _;
use serde_json::{Value, from_value};
use uuid::Uuid;
use wms_contract::{
    MeResponse, MutationResult, PagedResult, ProjectDashboardDto, RecordStageRequest,
};

use crate::{ApiFailure, WmsApi, encode, encode_query};

mod qc;

impl WmsApi {
    /// The signed-in identity together with the server's company capabilities.
    /// Callers can retain `response.can` while restoring the identity/session.
    pub async fn me(&self) -> Result<MeResponse, ApiFailure> {
        self.get("/api/v1/me").await
    }

    /// Lists the append-only audit trail. Reading it is admin-only on the server;
    /// this client method does not turn a 403 into cached audit data.
    pub async fn audit(
        &self,
        filter: &wms_contract::audit::AuditFilter,
        page: i32,
        page_size: i32,
    ) -> Result<PagedResult<wms_contract::audit::AuditDto>, ApiFailure> {
        let mut query = vec![
            ("page".to_string(), page.to_string()),
            ("pageSize".to_string(), page_size.to_string()),
        ];
        if let Some(value) = &filter.entity {
            query.push(("entity".into(), value.clone()));
        }
        if let Some(value) = &filter.entity_id {
            query.push(("entityId".into(), value.clone()));
        }
        if let Some(value) = &filter.action {
            query.push(("action".into(), value.clone()));
        }
        if let Some(value) = &filter.operation_id {
            query.push(("operationId".into(), value.clone()));
        }
        if let Some(value) = filter.actor_id {
            query.push(("actorId".into(), value.to_string()));
        }
        self.get(&format!("/api/v1/audit?{}", encode_query(&query)))
            .await
    }

    pub async fn audit_entry(&self, id: i64) -> Result<wms_contract::audit::AuditDto, ApiFailure> {
        self.get(&format!("/api/v1/audit/{id}")).await
    }

    pub async fn projects(&self) -> Result<Vec<wms_contract::ProjectSummary>, ApiFailure> {
        let value: Value = self.get("/api/v1/projects").await?;
        let items = value.get("items").ok_or_else(|| {
            ApiFailure::Serialization(serde_json::Error::custom("projects response has no items"))
        })?;
        serde_json::from_value(items.clone()).map_err(ApiFailure::Serialization)
    }

    pub async fn dashboard(&self, project_code: &str) -> Result<ProjectDashboardDto, ApiFailure> {
        self.get(&format!(
            "/api/v1/projects/{}/dashboard",
            encode(project_code)
        ))
        .await
    }

    pub async fn production(
        &self,
        project_code: &str,
        page: i32,
        page_size: i32,
    ) -> Result<PagedResult<wms_contract::JointProductionDto>, ApiFailure> {
        self.get(&format!(
            "/api/v1/projects/{}/joint-production?page={page}&pageSize={page_size}",
            encode(project_code)
        ))
        .await
    }

    /// The read-only Weld Summary page. Filters are optional; `query` is the
    /// already-serialised tail after `page/pageSize` (e.g. `&holder=qc`).
    pub async fn weld_summary(
        &self,
        project_code: &str,
        page: i32,
        page_size: i32,
        query: &str,
    ) -> Result<PagedResult<wms_contract::WeldSummaryRowDto>, ApiFailure> {
        self.get(&format!(
            "/api/v1/projects/{}/weld-summary?page={page}&pageSize={page_size}{query}",
            encode(project_code)
        ))
        .await
    }

    /// The QC Data Control grid. `query` is the serialised tail after
    /// `page/pageSize` (for example `&status=Completed`).
    pub async fn data_control(
        &self,
        project_code: &str,
        page: i32,
        page_size: i32,
        query: &str,
    ) -> Result<PagedResult<wms_contract::data_control::DataControlRowDto>, ApiFailure> {
        self.get(&format!(
            "/api/v1/projects/{}/data-control?page={page}&pageSize={page_size}{query}",
            encode(project_code)
        ))
        .await
    }

    /// A workbook-shaped QC grid: `fit-up`, `visual`, `ndt` or `weld-summary`.
    /// The row shape is the Data Control row so the desktop can share one grid
    /// engine; `query` is the serialised tail after `page/pageSize`.
    pub async fn qc_grid(
        &self,
        project_code: &str,
        kind: &str,
        page: i32,
        page_size: i32,
        query: &str,
    ) -> Result<PagedResult<wms_contract::data_control::DataControlRowDto>, ApiFailure> {
        self.get(&format!(
            "/api/v1/projects/{}/qc-grid/{}?page={page}&pageSize={page_size}{query}",
            encode(project_code),
            encode(kind)
        ))
        .await
    }

    /// The project's Weld Map column configuration — the headers the import
    /// matches against and the columns the grid shows. The envelope carries the
    /// project version because the settings live on the project row, so a write
    /// of them is a write of that row.
    pub async fn weld_map_settings(
        &self,
        project_code: &str,
    ) -> Result<wms_contract::WeldMapSettingsEnvelope, ApiFailure> {
        self.get(&format!(
            "/api/v1/projects/{}/weld-map-settings",
            encode(project_code)
        ))
        .await
    }

    /// The weld map rows themselves — which drawing a joint belongs to, its WPS,
    /// and the NDT rates. Separate from `production`, which carries the
    /// seven-step state derived from the event ledger.
    pub async fn weld_map(
        &self,
        project_code: &str,
        page: i32,
        page_size: i32,
    ) -> Result<PagedResult<wms_contract::WeldMapRowDto>, ApiFailure> {
        self.get(&format!(
            "/api/v1/projects/{}/weld-map-rows?page={page}&pageSize={page_size}",
            encode(project_code)
        ))
        .await
    }

    pub async fn materials(
        &self,
        project_code: &str,
        page: i32,
        page_size: i32,
    ) -> Result<PagedResult<wms_contract::registers::MaterialDto>, ApiFailure> {
        self.get(&format!(
            "/api/v1/projects/{}/materials?page={page}&pageSize={page_size}",
            encode(project_code)
        ))
        .await
    }

    pub async fn drawings(
        &self,
        project_code: &str,
        page: i32,
        page_size: i32,
    ) -> Result<PagedResult<wms_contract::registers::DrawingDto>, ApiFailure> {
        self.get(&format!(
            "/api/v1/projects/{}/drawings?page={page}&pageSize={page_size}",
            encode(project_code)
        ))
        .await
    }

    /// The WPS register: one row per WPS head with its displayed revision.
    pub async fn wps(
        &self,
        project_code: &str,
        page: i32,
        page_size: i32,
    ) -> Result<PagedResult<wms_contract::wps::WpsListRow>, ApiFailure> {
        self.get(&format!(
            "/api/v1/projects/{}/wps?page={page}&pageSize={page_size}",
            encode(project_code)
        ))
        .await
    }

    /// One WPS head with every live revision and its files.
    pub async fn wps_document(
        &self,
        id: i64,
    ) -> Result<wms_contract::wps::WpsDocumentDto, ApiFailure> {
        self.get(&format!("/api/v1/wps/{id}")).await
    }

    pub async fn welders(
        &self,
        page: i32,
        page_size: i32,
    ) -> Result<PagedResult<wms_contract::registers::WelderDto>, ApiFailure> {
        self.welders_matching(None, page, page_size).await
    }

    /// The roster is company-wide and can be long, so the only reliable way to
    /// find one row is the server's own `q` filter — paging through 200-row pages
    /// client-side silently misses anything older than the first page.
    pub async fn welders_matching(
        &self,
        q: Option<&str>,
        page: i32,
        page_size: i32,
    ) -> Result<PagedResult<wms_contract::registers::WelderDto>, ApiFailure> {
        let filter = match q {
            Some(text) if !text.is_empty() => format!("&q={}", encode(text)),
            _ => String::new(),
        };
        self.get(&format!(
            "/api/v1/welders?page={page}&pageSize={page_size}{filter}"
        ))
        .await
    }

    pub async fn certificates(
        &self,
        page: i32,
        page_size: i32,
    ) -> Result<PagedResult<wms_contract::registers::CertificateDto>, ApiFailure> {
        self.get(&format!(
            "/api/v1/certificates?page={page}&pageSize={page_size}"
        ))
        .await
    }

    /// Adds a welder. Present so the outbox drain has a typed path to test; the
    /// desktop itself writes through `PendingRegisterWrite` + `drain_outbox`, never
    /// through this method, because an added welder must survive a network drop.
    pub async fn create_welder(
        &self,
        request: &wms_contract::registers::CreateWelderRequest,
    ) -> Result<wms_contract::registers::WelderDto, ApiFailure> {
        let result: MutationResult<wms_contract::registers::WelderDto> =
            self.post("/api/v1/welders", request).await?;
        Ok(result.entity)
    }

    /// Changes a welder. Same rule as `create_welder`: typed so a smoke can drive
    /// it, but the desktop queues it. A stale `version` comes back as a 409 whose
    /// body carries the server's current row — that body is what "keep mine"
    /// re-stamps from.
    pub async fn update_welder(
        &self,
        id: i64,
        request: &wms_contract::registers::UpdateWelderRequest,
    ) -> Result<wms_contract::registers::WelderDto, ApiFailure> {
        let result: MutationResult<wms_contract::registers::WelderDto> = from_value(
            self.send_with_refresh(
                Method::PATCH,
                &format!("/api/v1/welders/{id}"),
                Some(serde_json::to_vec(request)?),
                Some(Uuid::new_v4().to_string()),
            )
            .await?,
        )
        .map_err(ApiFailure::Serialization)?;
        Ok(result.entity)
    }

    pub async fn record_stage(
        &self,
        project_code: &str,
        request: &RecordStageRequest,
    ) -> Result<String, ApiFailure> {
        let result: MutationResult<wms_contract::JointProductionDto> = self
            .post(
                &format!(
                    "/api/v1/projects/{}/joint-production:record",
                    encode(project_code)
                ),
                request,
            )
            .await?;
        Ok(result.operation_id)
    }
}
