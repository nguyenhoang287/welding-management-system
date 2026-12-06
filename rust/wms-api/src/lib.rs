use std::time::Duration;

use futures_util::{StreamExt, TryStreamExt};
use reqwest::{Client, Method, StatusCode, Url};
use serde::Serialize;
use serde::de::{DeserializeOwned, Error as _};
use serde_json::{Value, from_value};
use tokio::sync::RwLock;
use uuid::Uuid;
use wms_contract::{
    ApiError, ErrorEnvelope, MeResponse, MutationResult, PagedResult, ProjectDashboardDto,
    RecordStageRequest, SessionTokens, SignInRequest,
};

/// How many independent rows the queue sends at once. Edits OF one row stay in
/// order; this only governs how many different rows are in flight, so a wide
/// paste drains in a fraction of the round trips without reordering anything.
pub const DRAIN_CONCURRENCY: usize = 4;

#[derive(Debug, thiserror::Error)]
pub enum ApiFailure {
    #[error(transparent)]
    Http(#[from] reqwest::Error),
    /// The server answered with a refusal envelope. The STATUS travels with it
    /// because the queue's rules read it: 409 is "somebody changed the row",
    /// 422 is "this will never work", 5xx is "try again". Deciding from the code
    /// string alone would miss a 500 that carries no envelope at all.
    #[error("{}: {}", .error.code, .error.message)]
    Api {
        status: u16,
        /// Boxed because the envelope is the biggest variant by far (a conflict
        /// body carries the whole current row). Every other variant pays for that
        /// size on every `Result` the client returns, and a box is cheaper than
        /// that tax on the common success path.
        error: Box<ApiError>,
    },
    #[error("{0}")]
    Invalid(String),
    #[error("{0}")]
    Serialization(#[from] serde_json::Error),
    #[error("The session expired. Sign in again.")]
    Unauthorized,
}

impl ApiFailure {
    pub fn is_offline(&self) -> bool {
        matches!(self, Self::Http(error) if error.is_connect() || error.is_timeout() || error.is_request())
    }

    /// The HTTP status the server answered with, when it answered at all. A
    /// transport failure has none — which is precisely why "retry" and "offline"
    /// are not the same question.
    pub fn status(&self) -> Option<u16> {
        match self {
            Self::Api { status, .. } => Some(*status),
            Self::Unauthorized => Some(401),
            _ => None,
        }
    }

    /// The typed refusal body, when the server sent one.
    pub fn error(&self) -> Option<&ApiError> {
        match self {
            Self::Api { error, .. } => Some(error),
            _ => None,
        }
    }
}

/// Called whenever the client stores a fresh token pair, so a host can persist
/// the session without wrapping the whole API. Boxed behind an Arc because the
/// closure is shared across tasks.
type SessionObserver = std::sync::Arc<dyn Fn(SessionTokens) + Send + Sync>;

/// Called when a refresh token is no longer accepted. The host must forget the
/// encrypted session and the user's local cache before showing sign-in again.
pub type UnauthorizedObserver = std::sync::Arc<dyn Fn() + Send + Sync>;

const MAX_CACHED_PAYLOAD_BYTES: usize = 2 * 1024 * 1024;
const MAX_CACHE_ENTRIES: usize = 300;
const MAX_CACHE_BYTES: usize = 40 * 1024 * 1024;

/// A server answer or an explicitly marked offline snapshot.
#[derive(Debug, Clone, PartialEq)]
pub struct CachedRead<T> {
    pub data: T,
    pub fetched_at: Option<chrono::DateTime<chrono::Utc>>,
    pub cached: bool,
}

impl<T> CachedRead<T> {
    fn live(data: T) -> Self {
        Self {
            data,
            fetched_at: None,
            cached: false,
        }
    }

    fn offline(data: T, fetched_at: chrono::DateTime<chrono::Utc>) -> Self {
        Self {
            data,
            fetched_at: Some(fetched_at),
            cached: true,
        }
    }

    pub fn is_offline(&self) -> bool {
        self.cached
    }
}

/// The two honest outcomes of a write. Queued means it is durable locally, not
/// that the server has applied it.
#[derive(Debug, Clone, PartialEq)]
pub enum WriteOutcome<T> {
    Applied(T),
    Queued { operation_id: String },
}

#[derive(Clone)]
enum RequestBody {
    Empty,
    /// `Bytes` clones in O(1): the refresh retry resends the same payload
    /// without copying a multi-megabyte import body.
    Json(bytes::Bytes),
    Multipart {
        body: bytes::Bytes,
        boundary: String,
    },
}

#[derive(Clone)]
pub struct WmsApi {
    client: Client,
    base_url: Url,
    session: std::sync::Arc<RwLock<Option<SessionTokens>>>,
    session_observer: std::sync::Arc<RwLock<Option<SessionObserver>>>,
    unauthorized_observer: std::sync::Arc<RwLock<Option<UnauthorizedObserver>>>,
    refresh_lock: std::sync::Arc<tokio::sync::Mutex<()>>,
    drain_lock: std::sync::Arc<tokio::sync::Mutex<()>>,
}

impl WmsApi {
    pub fn new(base_url: &str) -> Result<Self, ApiFailure> {
        Ok(Self {
            client: Client::builder().timeout(Duration::from_secs(30)).build()?,
            base_url: Url::parse(base_url.trim_end_matches('/'))
                .map_err(|e| ApiFailure::Invalid(e.to_string()))?
                .join("/")
                .map_err(|e| ApiFailure::Invalid(e.to_string()))?,
            session: std::sync::Arc::new(RwLock::new(None)),
            session_observer: std::sync::Arc::new(RwLock::new(None)),
            unauthorized_observer: std::sync::Arc::new(RwLock::new(None)),
            refresh_lock: std::sync::Arc::new(tokio::sync::Mutex::new(())),
            drain_lock: std::sync::Arc::new(tokio::sync::Mutex::new(())),
        })
    }

    pub fn base_url(&self) -> String {
        self.base_url.as_str().trim_end_matches('/').to_string()
    }

    pub async fn on_session(&self, observer: std::sync::Arc<dyn Fn(SessionTokens) + Send + Sync>) {
        *self.session_observer.write().await = Some(observer);
    }

    /// Registers the current session owner. A later sign-in replaces the previous
    /// observer: an old refresh failure must never expire the newer session.
    pub async fn on_unauthorized(&self, observer: UnauthorizedObserver) {
        *self.unauthorized_observer.write().await = Some(observer);
    }

    pub async fn restore_session(&self, tokens: &SessionTokens) {
        *self.session.write().await = Some(tokens.clone());
        if let Some(observer) = self.session_observer.read().await.clone() {
            observer(tokens.clone());
        }
    }

    pub async fn session_tokens(&self) -> Option<SessionTokens> {
        self.session.read().await.clone()
    }

    pub async fn clear_session(&self) {
        *self.session.write().await = None;
        *self.session_observer.write().await = None;
        *self.unauthorized_observer.write().await = None;
    }

    pub async fn sign_in(&self, request: &SignInRequest) -> Result<SessionTokens, ApiFailure> {
        let tokens = self
            .post_raw::<SessionTokens>(
                "/api/v1/auth/login",
                Some(serde_json::to_vec(request)?),
                None,
            )
            .await?;
        self.restore_session(&tokens).await;
        Ok(tokens)
    }

    pub async fn refresh(&self) -> Result<SessionTokens, ApiFailure> {
        if self.session.read().await.is_none() {
            return Err(ApiFailure::Unauthorized);
        }
        // Several requests can receive 401 together. Serialising refresh keeps
        // one shared session from rotating its token once per waiting request.
        let _guard = self.refresh_lock.lock().await;
        if self.session.read().await.is_none() {
            return Err(ApiFailure::Unauthorized);
        }
        #[derive(Serialize)]
        struct RefreshRequest<'a> {
            #[serde(rename = "refreshToken")]
            refresh_token: &'a str,
        }
        let token = self
            .session
            .read()
            .await
            .as_ref()
            .map(|s| s.refresh_token.clone())
            .ok_or(ApiFailure::Unauthorized)?;
        let bytes = serde_json::to_vec(&RefreshRequest {
            refresh_token: &token,
        })?;
        let result = self
            .post_raw::<SessionTokens>("/api/v1/auth/refresh", Some(bytes), None)
            .await;
        if let Err(failure) = &result
            && matches!(failure.status(), Some(401))
        {
            // Detach before notifying: clear_session takes this same lock,
            // and a retained observer could otherwise outlive sign-out.
            let observer = self.unauthorized_observer.write().await.take();
            if let Some(observer) = observer {
                tokio::spawn(async move { observer() });
            }
        }
        let tokens = result?;
        self.restore_session(&tokens).await;
        Ok(tokens)
    }

    /// Revokes the current session on the server, then forgets it locally.
    ///
    /// <para>The server revokes the session NAMED BY the bearer token; a logout
    /// sent anonymously answers 204 and revokes nothing, leaving the refresh token
    /// alive for its whole window — the session survives an explicit "sign out".
    /// So the token is attached explicitly, and deliberately NOT through
    /// `send_with_refresh`: a 401 here means the access token already expired, and
    /// refreshing a session this call is about to forget would only rotate its
    /// token to keep it alive longer.</para>
    pub async fn logout(&self) -> Result<(), ApiFailure> {
        // Held across the request on purpose. A refresh already in flight rotates
        // the token and then calls `restore_session`; without this lock that write
        // can land AFTER the clear below and hand the signed-out client a session
        // nobody asked for. A refresh that arrives later sees the session gone and
        // stops without calling the server.
        let _guard = self.refresh_lock.lock().await;
        if self.session.read().await.is_some() {
            let _ = self
                .send_request(
                    Method::POST,
                    "/api/v1/auth/logout",
                    None,
                    true,
                    &RequestBody::Empty,
                )
                .await;
        }
        self.clear_session().await;
        Ok(())
    }

    /// Probes the server without touching session state. A 200 means the transport
    /// path is usable; any other answer is the server reporting it is not ready.
    pub async fn server_is_up(&self) -> bool {
        self.client
            .get(
                self.base_url
                    .join("readyz")
                    .expect("the base URL is absolute"),
            )
            .send()
            .await
            .is_ok_and(|response| response.status().is_success())
    }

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
    /// and the NDT rates. Separate from `production`, which carries the six-step
    /// state derived from the event ledger: this one is the register, that one is
    /// the pipeline.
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

    // ---------------------------------------------------------------- registers
    //
    // Read-only paths for the registers the .NET desktop already shows. They are
    // deliberately thin: the server owns paging/filtering, and the client only
    // names the resource. Writes stay on the .NET desktop until Rust-2 lands the
    // register editors, so nothing here can create a partial second writer.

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

    pub fn origin(&self) -> wms_sync::ServerOrigin {
        // `new` has already parsed this absolute URL, so canonicalising its origin
        // cannot fail. Keeping one value here makes cache, queue and feed agree.
        wms_sync::ServerOrigin::parse(self.base_url.as_str()).expect("WmsApi base URL is valid")
    }

    /// Stamp a locally built queue entry with this client's origin.
    ///
    /// <para>Screens compose an `OutboxEntry` before they have a client (the
    /// queue-first design saves the edit before touching the network), so the
    /// entry arrives without an origin. The drain refuses an origin it would
    /// have to guess, because replaying a write against the wrong server is
    /// worse than leaving it queued; this is the one place that fills it in.</para>
    pub fn stamp_entry(&self, mut entry: wms_sync::OutboxEntry) -> wms_sync::OutboxEntry {
        if entry.origin.is_none() {
            entry.origin = Some(self.origin());
        }
        entry
    }

    /// Sends the queue, oldest first, and classifies each refusal the way the
    /// contract does.
    ///
    /// <para>Three outcomes, not two, because they ask the user for different
    /// things:</para>
    /// <list type="bullet">
    /// <item><description><b>transient</b> (network, 429, 5xx) — park behind a
    /// backoff and try again; the edit is still the right edit.</description></item>
    /// <item><description><b>conflict</b> (409 with a version body) — stop and let
    /// a person choose "keep mine" or "use the server's". The same bytes would be
    /// refused again, so retrying is not an option.</description></item>
    /// <item><description><b>refused</b> (400/403/422…) — the server will never
    /// take this; show why and stop.</description></item>
    /// </list>
    ///
    /// <para>An entry that is not pending HOLDS BACK later entries with the same
    /// resource key: those edits were typed on a state that never reached the
    /// server, so sending them would apply a chain of changes to a row other than
    /// the one the user saw.</para>
    ///
    /// <para>Different rows are independent, so they drain concurrently (up to
    /// [`DRAIN_CONCURRENCY`]); the edits OF one row stay strictly ordered. A
    /// 200-row paste therefore costs a fifth of the round trips without ever
    /// reordering two writes to the same row.</para>
    pub async fn drain_outbox(&self, store: &dyn wms_sync::SyncStore) -> Result<usize, ApiFailure> {
        // The production screen, QC form and Waiting screen can all decide to
        // drain at once. Sending the same entry twice is safe only because of the
        // server key; ordering is not, so one owner per API client serialises the
        // queue and dependent writes stay in the order the person typed them.
        let _guard = self.drain_lock.lock().await;
        let origin = self.origin();
        let mut pending = store
            .pending()
            .await
            .map_err(|e| ApiFailure::Invalid(e.to_string()))?;
        // A queue can contain work for several servers after a settings change.
        // Never move an edit to the currently selected backend by accident; legacy
        // rows with no origin stay visible but require explicit reconciliation.
        for entry in &pending {
            if entry.origin.as_ref().is_some_and(|saved| saved != &origin) {
                return Err(ApiFailure::Invalid(
                    wms_sync::StorageFailure::OriginMismatch.to_string(),
                ));
            }
            if entry.origin.is_none() {
                return Err(ApiFailure::Invalid(
                    "A queued write has no server origin and cannot be replayed safely.".into(),
                ));
            }
        }
        pending.retain(|entry| entry.origin.as_ref() == Some(&origin));

        // Resource keys that must not be sent past. Collected on every pass rather
        // than only for entries whose failure this loop saw: a queue restored from
        // disk carries conflicts from a previous run, and they block just the same.
        // Retryable entries also block until their backoff expires. Checking the
        // delay as well as the status keeps a restored queue waiting just as the
        // current pass does, rather than letting its dependent edit overtake it.
        let blocked: std::collections::BTreeSet<String> = pending
            .iter()
            .filter(|entry| {
                wms_sync::rules::blocks_following(entry.status)
                    || (entry.status == wms_sync::OutboxStatus::Failed
                        && entry
                            .next_retry_at
                            .is_some_and(|at| at > chrono::Utc::now()))
            })
            .map(|entry| entry.resource_key.clone())
            .collect();

        // One chain per resource key, in queue order. A chain is sent strictly in
        // sequence; chains are independent of each other.
        let mut chains: Vec<Vec<wms_sync::OutboxEntry>> = Vec::new();
        let mut chain_of: std::collections::BTreeMap<String, usize> =
            std::collections::BTreeMap::new();
        let mut stopped = blocked;
        let now = chrono::Utc::now();
        for entry in pending {
            if stopped.contains(&entry.resource_key) {
                continue;
            }
            if entry.next_retry_at.is_some_and(|at| at > now) {
                stopped.insert(entry.resource_key.clone());
                continue;
            }
            match chain_of.get(&entry.resource_key) {
                Some(&index) => chains[index].push(entry),
                None => {
                    chain_of.insert(entry.resource_key.clone(), chains.len());
                    chains.push(vec![entry]);
                }
            }
        }

        let sent = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let transport_stopped = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let concurrency = DRAIN_CONCURRENCY.max(1).min(chains.len().max(1));
        futures_util::stream::iter(chains.into_iter().map(|chain| {
            let sent = std::sync::Arc::clone(&sent);
            let transport_stopped = std::sync::Arc::clone(&transport_stopped);
            async move {
                self.drain_chain(store, chain, &sent, &transport_stopped)
                    .await
            }
        }))
        .buffer_unordered(concurrency)
        .try_collect::<Vec<()>>()
        .await?;
        Ok(sent.load(std::sync::atomic::Ordering::SeqCst))
    }

    /// Sends ONE row's queued edits, in order, stopping at the first refusal that
    /// holds the row back. Runs concurrently with the other rows' chains.
    async fn drain_chain(
        &self,
        store: &dyn wms_sync::SyncStore,
        chain: Vec<wms_sync::OutboxEntry>,
        sent: &std::sync::atomic::AtomicUsize,
        transport_stopped: &std::sync::atomic::AtomicBool,
    ) -> Result<(), ApiFailure> {
        use std::sync::atomic::Ordering;
        for entry in chain {
            // A transport drop stops the pass: the remaining rows wait for the
            // next connectivity tick instead of each spending 30 seconds timing
            // out. Requests already in flight are allowed to finish.
            if transport_stopped.load(Ordering::SeqCst) {
                break;
            }
            store
                .mark_sending(&entry.id)
                .await
                .map_err(|e| ApiFailure::Invalid(e.to_string()))?;
            let body = if entry.body.is_empty() {
                None
            } else {
                Some(entry.body)
            };
            let result = self
                .send_with_refresh(
                    Method::from_bytes(entry.method.as_bytes())
                        .map_err(|e| ApiFailure::Invalid(e.to_string()))?,
                    &entry.path,
                    body,
                    entry.headers.get("Idempotency-Key").cloned(),
                )
                .await;
            match result {
                Ok(_) => {
                    self.invalidate_write(
                        store,
                        &entry.method,
                        &entry.path,
                        entry.project_code.as_deref(),
                    )
                    .await?;
                    store
                        .mark_sent(&entry.id)
                        .await
                        .map_err(|e| ApiFailure::Invalid(e.to_string()))?;
                    sent.fetch_add(1, Ordering::SeqCst);
                }
                Err(failure) => {
                    let status = failure.status();
                    let code = failure
                        .error()
                        .map(|error| error.code.as_str())
                        .unwrap_or("");
                    // A DELETE whose row is already gone means the work is done.
                    if status.is_some_and(|s| wms_sync::rules::is_already_applied(&entry.method, s))
                    {
                        store
                            .mark_sent(&entry.id)
                            .await
                            .map_err(|e| ApiFailure::Invalid(e.to_string()))?;
                        sent.fetch_add(1, Ordering::SeqCst);
                        continue;
                    }
                    // Key reuse is a 409 but NOT a version conflict: re-reading
                    // cannot fix a client that reused a key for different bytes.
                    // It is parked as refused, never as "keep mine or theirs".
                    if wms_sync::rules::is_idempotency_reuse(code) {
                        store
                            .mark_failed(&entry.id, &failure.to_string(), None)
                            .await
                            .map_err(|e| ApiFailure::Invalid(e.to_string()))?;
                        break;
                    }
                    if status.is_some_and(wms_sync::rules::is_conflict) {
                        let conflict_json = failure
                            .error()
                            .and_then(|error| error.conflict.as_ref())
                            .and_then(|conflict| serde_json::to_string(conflict).ok());
                        store
                            .mark_conflict(&entry.id, &failure.to_string(), conflict_json)
                            .await
                            .map_err(|e| ApiFailure::Invalid(e.to_string()))?;
                        break;
                    }
                    if (status.is_none() || status.is_some_and(wms_sync::rules::is_retryable))
                        && !wms_sync::rules::exhausted(entry.attempts)
                    {
                        let delay = wms_sync::rules::next_attempt_delay(entry.attempts);
                        let retry = chrono::Utc::now()
                            + chrono::Duration::from_std(delay)
                                .unwrap_or_else(|_| chrono::Duration::seconds(30));
                        store
                            .mark_failed(&entry.id, &failure.to_string(), Some(retry))
                            .await
                            .map_err(|e| ApiFailure::Invalid(e.to_string()))?;
                        if status.is_none() {
                            transport_stopped.store(true, Ordering::SeqCst);
                        }
                        // A blip is not a reason to stop the whole queue: the next
                        // row may well succeed. It DOES stop later edits of THIS
                        // row, though: those were typed against a state the failed
                        // request never established on the server.
                        break;
                    }
                    // Everything else is a refusal that will not heal: bad data,
                    // lost permission, or attempts exhausted.
                    store
                        .mark_failed(&entry.id, &failure.to_string(), None)
                        .await
                        .map_err(|e| ApiFailure::Invalid(e.to_string()))?;
                    break;
                }
            }
        }
        Ok(())
    }

    /// Reads JSON through the server and keeps the last good response for this
    /// origin. Only transport/timeout failures fall back; an HTTP refusal is an
    /// answer and must reach the caller unchanged.
    pub async fn cached_get<T: DeserializeOwned + Serialize>(
        &self,
        store: &dyn wms_sync::SyncStore,
        path: &str,
    ) -> Result<CachedRead<T>, ApiFailure> {
        if !wms_sync::origin::is_cacheable_get(path) {
            let data = self.get(path).await?;
            return Ok(CachedRead::live(data));
        }

        let key = self.cache_key(path);
        match self.get::<T>(path).await {
            Ok(data) => {
                let bytes = serde_json::to_vec(&data)?;
                // Cache limits are an availability concern, not a reason to lose a
                // successful server answer. Eviction below keeps the store bounded.
                let fetched_at = chrono::Utc::now();
                if bytes.len() <= MAX_CACHED_PAYLOAD_BYTES
                    && let Err(error) = store
                        .cache_put(wms_sync::CachedResponse {
                            resource_key: key.clone(),
                            body: bytes,
                            fetched_at,
                        })
                        .await
                {
                    let _ = self.prune_cache(store).await;
                    if let Err(second) = store
                        .cache_put(wms_sync::CachedResponse {
                            resource_key: key,
                            body: serde_json::to_vec(&data)?,
                            fetched_at,
                        })
                        .await
                    {
                        return Err(ApiFailure::Invalid(format!(
                            "The response could not be cached ({error}); retry also failed ({second})."
                        )));
                    }
                }
                Ok(CachedRead::live(data))
            }
            Err(failure) if failure.is_offline() => {
                let Some(cached) = store
                    .cache_get(&key)
                    .await
                    .map_err(|error| ApiFailure::Invalid(error.to_string()))?
                else {
                    return Err(failure);
                };
                match serde_json::from_slice::<T>(&cached.body) {
                    Ok(data) => Ok(CachedRead::offline(data, cached.fetched_at)),
                    Err(_) => {
                        // One broken JSON document must not poison every later read
                        // on the same resource key. Drop just this entry and report
                        // the original transport failure honestly.
                        let _ = store.cache_drop_prefix(&key).await;
                        Err(failure)
                    }
                }
            }
            Err(failure) => Err(failure),
        }
    }

    /// Sends a JSON write once, or stores the exact request for `drain_outbox`.
    /// The idempotency key exists before the first attempt and is reused on every
    /// retry, including a 401 refresh replay.
    pub async fn send_or_queue<T: DeserializeOwned>(
        &self,
        store: &dyn wms_sync::SyncStore,
        method: &str,
        path: &str,
        body: &[u8],
        project_code: Option<&str>,
        idempotency_key: Option<&str>,
    ) -> Result<WriteOutcome<T>, ApiFailure> {
        let method = method.to_ascii_uppercase();
        let http_method = Method::from_bytes(method.as_bytes())
            .map_err(|error| ApiFailure::Invalid(error.to_string()))?;
        if !wms_sync::origin::is_queueable_write(&method, path) {
            return Err(ApiFailure::Invalid(
                "This request is auth/file traffic and cannot be queued.".into(),
            ));
        }
        // Validate JSON before touching the network. Replaying malformed bytes
        // later would only turn a local mistake into a permanent queued failure.
        if !body.is_empty() {
            serde_json::from_slice::<Value>(body)?;
        }
        let generated_key;
        let key = match idempotency_key {
            Some(key) => key,
            None => {
                generated_key = Uuid::new_v4().to_string();
                generated_key.as_str()
            }
        };
        let payload = (!body.is_empty()).then(|| body.to_vec());

        // A caller retrying Save with the same key gets the existing queue entry,
        // never a second request with different generated bytes.
        if let Some(existing) = self.find_queued_by_key(store, key).await? {
            return Ok(WriteOutcome::Queued {
                operation_id: existing.id,
            });
        }

        match self
            .send_with_refresh(http_method, path, payload, Some(key.to_string()))
            .await
        {
            Ok(value) => {
                let data = from_value(value).map_err(ApiFailure::Serialization)?;
                self.invalidate_write(store, &method, path, project_code)
                    .await?;
                Ok(WriteOutcome::Applied(data))
            }
            Err(failure) if failure.is_offline() => {
                let origin = self.origin();
                let entry = wms_sync::OutboxEntry {
                    id: Uuid::new_v4().to_string(),
                    origin: Some(origin),
                    resource_key: wms_sync::resource_keys::for_write(&method, path),
                    method,
                    path: path.to_string(),
                    project_code: project_code.map(str::to_string),
                    headers: [("Idempotency-Key".to_string(), key.to_string())]
                        .into_iter()
                        .collect(),
                    body: body.to_vec(),
                    status: wms_sync::OutboxStatus::Pending,
                    attempts: 0,
                    next_retry_at: None,
                    last_error: None,
                    conflict_json: None,
                    created_at: chrono::Utc::now(),
                };
                // A failed enqueue is NOT a queued success. The caller must show
                // that the edit was not kept rather than trusting a lost write.
                store
                    .enqueue(entry.clone())
                    .await
                    .map_err(|error| ApiFailure::Invalid(error.to_string()))?;
                Ok(WriteOutcome::Queued {
                    operation_id: entry.id,
                })
            }
            Err(failure) => Err(failure),
        }
    }

    fn cache_key(&self, path: &str) -> String {
        wms_sync::origin::scoped_cache_key(&self.origin(), &wms_sync::origin::request_key(path))
    }

    async fn invalidate_write(
        &self,
        store: &dyn wms_sync::SyncStore,
        method: &str,
        path: &str,
        project_code: Option<&str>,
    ) -> Result<(), ApiFailure> {
        let project = project_code
            .map(str::to_string)
            .or_else(|| project_from_path(path));
        let prefixes = wms_sync::origin::scoped_prefixes(
            &self.origin(),
            &wms_sync::cache_keys::invalidate_for(method, path, project.as_deref()),
        );
        for prefix in prefixes {
            store
                .cache_drop_prefix(&prefix)
                .await
                .map_err(|error| ApiFailure::Invalid(error.to_string()))?;
        }
        Ok(())
    }

    async fn find_queued_by_key(
        &self,
        store: &dyn wms_sync::SyncStore,
        key: &str,
    ) -> Result<Option<wms_sync::OutboxEntry>, ApiFailure> {
        let origin = self.origin();
        Ok(store
            .pending()
            .await
            .map_err(|error| ApiFailure::Invalid(error.to_string()))?
            .into_iter()
            .find(|entry| {
                entry.origin.as_ref() == Some(&origin)
                    && entry
                        .headers
                        .get("Idempotency-Key")
                        .is_some_and(|saved| saved == key)
            }))
    }

    /// Keeps the documented 300-entry/40 MiB cache envelope. SQLite does the
    /// eviction in one transaction so a concurrent writer cannot exceed both.
    async fn prune_cache(&self, store: &dyn wms_sync::SyncStore) -> Result<(), ApiFailure> {
        store
            .cache_prune(MAX_CACHE_ENTRIES, MAX_CACHE_BYTES)
            .await
            .map_err(|error| ApiFailure::Invalid(error.to_string()))
    }

    pub async fn post<T: DeserializeOwned, B: Serialize>(
        &self,
        path: &str,
        body: &B,
    ) -> Result<T, ApiFailure> {
        let bytes = serde_json::to_vec(body)?;
        let key = Uuid::new_v4().to_string();
        from_value(
            self.send_with_refresh(Method::POST, path, Some(bytes), Some(key))
                .await?,
        )
        .map_err(ApiFailure::Serialization)
    }

    /// Uploads a workbook to an import endpoint.
    ///
    /// <para>Deliberately NOT part of the outbox: file bytes cannot be queued in a
    /// way that survives a restart cheaply, and a half-queued workbook is worse than
    /// an honest "connect to the server to import". The .NET client makes the same
    /// choice (`PostFileAsync` never goes through `SyncService`).</para>
    ///
    /// <para>The import is whole-file-or-nothing on the server, so a refusal carries
    /// every broken row's reason in `rowErrors` and nothing was written. That is why
    /// this returns the typed envelope rather than a bare success: the caller has to
    /// show the row numbers.</para>
    ///
    /// <para>On success it drops the cached reads the import made stale. Nothing else
    /// does that for this path — the multipart write never reaches the drain loop
    /// that invalidates on every other write — so skipping it here means an offline
    /// screen keeps serving the register as it was BEFORE the import.</para>
    pub async fn import_file(
        &self,
        store: &dyn wms_sync::SyncStore,
        path: &str,
        file_name: &str,
        bytes: Vec<u8>,
    ) -> Result<wms_contract::registers::ImportReport, ApiFailure> {
        self.upload_file(store, path, file_name, bytes).await
    }

    /// Uploads one file to a multipart endpoint and decodes its answer.
    ///
    /// <para>Like `import_file`, deliberately NOT part of the outbox: file bytes
    /// cannot be queued in a way that survives a restart cheaply, so an offline
    /// attach is an honest failure rather than a half-queued file. A successful
    /// upload still drops the cached reads it made stale.</para>
    pub async fn upload_file<T: DeserializeOwned>(
        &self,
        store: &dyn wms_sync::SyncStore,
        path: &str,
        file_name: &str,
        bytes: Vec<u8>,
    ) -> Result<T, ApiFailure> {
        let key = Uuid::new_v4().to_string();
        let boundary = Uuid::new_v4().simple().to_string();
        let body = multipart_body(file_name, &bytes, &boundary);
        let payload = RequestBody::Multipart {
            body: body.into(),
            boundary,
        };
        let (status, bytes) = self
            .send_bytes(Method::POST, path, payload, Some(key), true)
            .await?;
        // A 2xx means the server committed the upload. Its answer is still decoded,
        // but a malformed response must not leave the pre-upload register cached.
        if status.is_success() {
            let project = project_from_path(path);
            for prefix in wms_sync::cache_keys::invalidate_for("POST", path, project.as_deref()) {
                let _ = store.cache_drop_prefix(&prefix).await;
            }
        }
        let body = decode_json(status, &bytes)?;

        serde_json::from_value(body).map_err(ApiFailure::Serialization)
    }

    /// Imports the weld-map workbook. Its result is a batch summary rather than
    /// the register import's created/updated counts, so it needs its own DTO.
    pub async fn import_weld_map(
        &self,
        store: &dyn wms_sync::SyncStore,
        project_code: &str,
        file_name: &str,
        bytes: Vec<u8>,
    ) -> Result<wms_contract::registers::WeldMapImportReport, ApiFailure> {
        let path = format!(
            "/api/v1/projects/{}/weld-map-rows:import",
            encode(project_code)
        );
        let key = Uuid::new_v4().to_string();
        let boundary = Uuid::new_v4().simple().to_string();
        let body = multipart_body(file_name, &bytes, &boundary);
        let payload = RequestBody::Multipart {
            body: body.into(),
            boundary,
        };
        let (status, bytes) = self
            .send_bytes(Method::POST, &path, payload, Some(key), true)
            .await?;
        // The workbook was committed even if its summary is malformed. Drop the
        // cached weld map and batch reads before decoding that summary.
        if status.is_success() {
            let project = project_from_path(&path);
            for prefix in wms_sync::cache_keys::invalidate_for("POST", &path, project.as_deref()) {
                let _ = store.cache_drop_prefix(&prefix).await;
            }
        }
        let report = decode_json(status, &bytes)?;

        serde_json::from_value(report).map_err(ApiFailure::Serialization)
    }

    /// Fetches a file (an export, a report) and returns its name and bytes.
    ///
    /// <para>The name comes from `Content-Disposition` when the server sent one, and
    /// falls back to the last path segment. A browser hides that header unless CORS
    /// exposes it — a desktop client has no such problem, but the fallback stays
    /// because a server behind a proxy may strip it and the file still has to have a
    /// name.</para>
    pub async fn download_file(&self, path: &str) -> Result<(String, Vec<u8>), ApiFailure> {
        let (response, disposition) = self
            .send_download_request(path, self.access_token().await)
            .await?;
        if response.status() == StatusCode::UNAUTHORIZED && self.session.read().await.is_some() {
            self.refresh().await?;
            let (response, disposition) = self
                .send_download_request(path, self.access_token().await)
                .await?;
            if response.status() == StatusCode::UNAUTHORIZED {
                let observer = self.unauthorized_observer.write().await.take();
                if let Some(observer) = observer {
                    tokio::spawn(async move { observer() });
                }
                return Err(ApiFailure::Unauthorized);
            }
            return Self::decode_download(response, disposition, path).await;
        }
        Self::decode_download(response, disposition, path).await
    }

    async fn send_download_request(
        &self,
        path: &str,
        token: Option<String>,
    ) -> Result<(reqwest::Response, Option<String>), ApiFailure> {
        let url = self
            .base_url
            .join(path.trim_start_matches('/'))
            .map_err(|e| ApiFailure::Invalid(e.to_string()))?;
        let mut request = self.client.get(url);
        if let Some(token) = token {
            request = request.bearer_auth(token);
        }
        let response = request.send().await?;
        let disposition = response
            .headers()
            .get(reqwest::header::CONTENT_DISPOSITION)
            .and_then(|value| value.to_str().ok())
            .map(str::to_string);
        Ok((response, disposition))
    }

    async fn decode_download(
        response: reqwest::Response,
        disposition: Option<String>,
        path: &str,
    ) -> Result<(String, Vec<u8>), ApiFailure> {
        let status = response.status();
        let bytes = response.bytes().await?;
        if status == StatusCode::UNAUTHORIZED {
            return Err(ApiFailure::Unauthorized);
        }
        if !status.is_success() {
            return Err(ApiFailure::Api {
                status: status.as_u16(),
                error: Box::new(parse_error(status, &bytes)),
            });
        }
        let name = disposition
            .and_then(|header| file_name_from_disposition(&header))
            .unwrap_or_else(|| {
                path.split('?')
                    .next()
                    .unwrap_or(path)
                    .rsplit('/')
                    .next()
                    .unwrap_or("download")
                    .to_string()
            });
        Ok((name, bytes.to_vec()))
    }

    async fn access_token(&self) -> Option<String> {
        self.session
            .read()
            .await
            .as_ref()
            .map(|session| session.access_token.clone())
    }

    pub async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T, ApiFailure> {
        from_value(
            self.send_with_refresh(Method::GET, path, None, None)
                .await?,
        )
        .map_err(ApiFailure::Serialization)
    }

    /// "Keep mine": re-stamp the queued body with the version the server reported
    /// in its 409 and put it back in the queue.
    ///
    /// <para>The body is rewritten, not re-queued as-is: it carries the version the
    /// edit was typed against, and that is exactly the version the server refused.
    /// Everything else in the body is left alone — a re-stamped request must still
    /// say what the user typed.</para>
    ///
    /// <para>Returns false when the entry is not in conflict, or when its body is
    /// not a JSON object. Both mean "this button has nothing safe to do"; the
    /// screen reports that rather than sending a request nobody agreed to.</para>
    pub async fn keep_mine(
        &self,
        store: &dyn wms_sync::SyncStore,
        id: &str,
    ) -> Result<bool, ApiFailure> {
        let Some(entry) = find_entry(store, id).await? else {
            return Ok(false);
        };
        let Some(conflict_json) = entry.conflict_json.as_deref() else {
            return Ok(false);
        };
        let Ok(conflict) = serde_json::from_str::<wms_contract::ConflictBody>(conflict_json) else {
            return Ok(false);
        };
        let Some(body) = wms_sync::rules::restamp_version(&entry.body, conflict.current_version)
        else {
            return Ok(false);
        };
        store
            .requeue_with_body(&entry.id, body)
            .await
            .map_err(|e| ApiFailure::Invalid(e.to_string()))?;
        Ok(true)
    }

    /// "Use the server's": drop the queued edit. The row on the server is already
    /// the winner, so there is nothing to send — the screen reloads and shows it.
    pub async fn use_server_version(
        &self,
        store: &dyn wms_sync::SyncStore,
        id: &str,
    ) -> Result<bool, ApiFailure> {
        let Some(entry) = find_entry(store, id).await? else {
            return Ok(false);
        };
        if entry.status != wms_sync::OutboxStatus::Conflict {
            return Ok(false);
        }
        store
            .discard(&entry.id)
            .await
            .map_err(|e| ApiFailure::Invalid(e.to_string()))?;
        // The server's version won, so every cached read of that row is stale in
        // the other direction: the screen must not keep showing the edit that was
        // just thrown away.
        let project = entry
            .project_code
            .clone()
            .or_else(|| project_from_path(&entry.path));
        for prefix in
            wms_sync::cache_keys::invalidate_for(&entry.method, &entry.path, project.as_deref())
        {
            let _ = store.cache_drop_prefix(&prefix).await;
        }
        Ok(true)
    }

    async fn post_raw<T: DeserializeOwned>(
        &self,
        path: &str,
        body: Option<Vec<u8>>,
        key: Option<String>,
    ) -> Result<T, ApiFailure> {
        let payload = body.map_or(RequestBody::Empty, |bytes| RequestBody::Json(bytes.into()));
        let (status, bytes) = self
            .send_request(Method::POST, path, key, false, &payload)
            .await?;
        decode_json(status, &bytes)
            .and_then(|value| from_value(value).map_err(ApiFailure::Serialization))
    }

    async fn send_with_refresh(
        &self,
        method: Method,
        path: &str,
        body: Option<Vec<u8>>,
        key: Option<String>,
    ) -> Result<Value, ApiFailure> {
        let authenticated = !path.starts_with("/api/v1/auth/");
        let payload = body.map_or(RequestBody::Empty, |bytes| RequestBody::Json(bytes.into()));
        let (status, bytes) = self
            .send_bytes(method, path, payload, key, authenticated)
            .await?;
        decode_json(status, &bytes)
    }

    async fn send_bytes(
        &self,
        method: Method,
        path: &str,
        payload: RequestBody,
        key: Option<String>,
        authenticated: bool,
    ) -> Result<(StatusCode, Vec<u8>), ApiFailure> {
        let result = self
            .send_request(method.clone(), path, key.clone(), authenticated, &payload)
            .await;
        if authenticated
            && matches!(result, Ok((StatusCode::UNAUTHORIZED, _)))
            && self.session.read().await.is_some()
        {
            self.refresh().await?;
            let retried = self.send_request(method, path, key, true, &payload).await;
            if matches!(retried, Ok((StatusCode::UNAUTHORIZED, _))) {
                // Refreshing once did not make the new access token acceptable.
                // Treat this as an expired session instead of looping forever.
                let observer = self.unauthorized_observer.write().await.take();
                if let Some(observer) = observer {
                    tokio::spawn(async move { observer() });
                }
                return Err(ApiFailure::Unauthorized);
            }
            return retried;
        }
        result
    }

    /// Sends one request and returns its status and raw bytes. JSON writes and
    /// multipart imports share this path so both get refresh-retry, one stable
    /// Idempotency-Key and exact-byte replay.
    async fn send_request(
        &self,
        method: Method,
        path: &str,
        key: Option<String>,
        authenticated: bool,
        payload: &RequestBody,
    ) -> Result<(StatusCode, Vec<u8>), ApiFailure> {
        let url = self
            .base_url
            .join(path.trim_start_matches('/'))
            .map_err(|e| ApiFailure::Invalid(e.to_string()))?;
        let mut request = self.client.request(method, url);
        if authenticated {
            let token = self
                .session
                .read()
                .await
                .as_ref()
                .map(|s| s.access_token.clone());
            if let Some(token) = token {
                request = request.bearer_auth(token);
            }
        }
        if let Some(key) = key {
            request = request.header("Idempotency-Key", key);
        }
        let request = match payload {
            RequestBody::Empty => request,
            RequestBody::Json(bytes) => request
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .body(bytes.clone()),
            RequestBody::Multipart { body, boundary } => request
                .header(
                    reqwest::header::CONTENT_TYPE,
                    format!("multipart/form-data; boundary={boundary}"),
                )
                .body(body.clone()),
        };
        let response = request.send().await?;
        let status = response.status();
        Ok((status, response.bytes().await?.to_vec()))
    }
}

/// Builds multipart bytes once. Reqwest's Form chooses a fresh random boundary each
/// time it is sent, which would change the idempotency hash on a refresh retry.
fn multipart_body(file_name: &str, bytes: &[u8], boundary: &str) -> Vec<u8> {
    let mut body = Vec::with_capacity(bytes.len() + file_name.len() + 256);
    body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
    body.extend_from_slice(b"Content-Disposition: form-data; name=\"file\"; filename=\"");
    body.extend_from_slice(file_name.replace('"', "%22").as_bytes());
    body.extend_from_slice(b"\"\r\nContent-Type: application/vnd.openxmlformats-officedocument.spreadsheetml.sheet\r\n\r\n");
    body.extend_from_slice(bytes);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    body
}

fn decode_json(status: StatusCode, bytes: &[u8]) -> Result<serde_json::Value, ApiFailure> {
    if status == StatusCode::UNAUTHORIZED {
        return Err(ApiFailure::Unauthorized);
    }
    if status.is_success() {
        return if bytes.is_empty() {
            Ok(serde_json::Value::Null)
        } else {
            serde_json::from_slice(bytes)
                .map_err(|e| ApiFailure::Invalid(format!("Invalid JSON from server: {e}")))
        };
    }
    Err(ApiFailure::Api {
        status: status.as_u16(),
        error: Box::new(parse_error(status, bytes)),
    })
}

fn parse_error(status: StatusCode, bytes: &[u8]) -> ApiError {
    if let Ok(envelope) = serde_json::from_slice::<ErrorEnvelope>(bytes) {
        return envelope.error;
    }
    ApiError {
        code: format!("http_{}", status.as_u16()),
        message: if bytes.is_empty() {
            status.canonical_reason().unwrap_or("Request failed").into()
        } else {
            String::from_utf8_lossy(bytes).into()
        },
        field_errors: Default::default(),
        row_errors: Default::default(),
        conflict: None,
    }
}

fn encode(value: &str) -> String {
    urlencoding::encode(value).into_owned()
}

fn encode_query(query: &[(String, String)]) -> String {
    query
        .iter()
        .map(|(key, value)| format!("{}={}", encode(key), encode(value)))
        .collect::<Vec<_>>()
        .join("&")
}

/// Reads the file name out of a `Content-Disposition` header.
///
/// <para>Both spellings are handled because servers and proxies disagree:
/// `filename="x.xlsx"` is the plain one, and `filename*=UTF-8''x.xlsx` is the
/// RFC 5987 one a server uses when the name is not ASCII. A Vietnamese file name
/// arrives in the second form, so ignoring it would save every export as the same
/// fallback name.</para>
fn file_name_from_disposition(header: &str) -> Option<String> {
    for part in header.split(';').map(str::trim) {
        if let Some(rest) = part.strip_prefix("filename*=") {
            // RFC 5987: charset'lang'percent-encoded-name
            let name = rest.splitn(3, '\'').nth(2).unwrap_or(rest);
            if let Ok(decoded) = urlencoding::decode(name) {
                return Some(decoded.into_owned());
            }
        }
        if let Some(rest) = part.strip_prefix("filename=") {
            return Some(rest.trim_matches('"').to_string());
        }
    }
    None
}

/// Pulls the project code out of `/api/v1/projects/{code}/...` — the only place
/// the path names it. A global address returns None, which the invalidation rules
/// treat as "drop the global prefix only".
fn project_from_path(path: &str) -> Option<String> {
    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        ["api", "v1", "projects", code, ..] => Some((*code).to_string()),
        _ => None,
    }
}

/// Finds one queued entry by id. `pending()` already returns everything the queue
/// holds, conflict and failed entries included, so the lookup needs no new store
/// method — and a method that could disagree with `pending()` about what "queued"
/// means would be a second truth.
async fn find_entry(
    store: &dyn wms_sync::SyncStore,
    id: &str,
) -> Result<Option<wms_sync::OutboxEntry>, ApiFailure> {
    Ok(store
        .pending()
        .await
        .map_err(|e| ApiFailure::Invalid(e.to_string()))?
        .into_iter()
        .find(|entry| entry.id == id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read as _, Write as _};
    use std::net::TcpListener;
    use std::thread;
    use std::time::Duration;
    use wms_sync::SyncStore;

    /// Returns one response per connection. `401` on the first request forces the
    /// client through its real refresh path before retrying the original body.
    fn http_server(
        statuses: Vec<(&'static str, Vec<u8>)>,
    ) -> (String, thread::JoinHandle<Vec<Vec<u8>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let handle = thread::spawn(move || {
            let mut requests = Vec::new();
            for (status, response) in statuses {
                let (mut socket, _) = listener.accept().unwrap();
                let mut request = Vec::new();
                let mut buffer = [0_u8; 2048];
                loop {
                    let count = socket.read(&mut buffer).unwrap();
                    if count == 0 {
                        break;
                    }
                    request.extend_from_slice(&buffer[..count]);
                    if let Some(header_end) =
                        request.windows(4).position(|part| part == b"\r\n\r\n")
                    {
                        let header = String::from_utf8_lossy(&request[..header_end]);
                        let content_length = header
                            .lines()
                            .find_map(|line| {
                                line.split_once(':')
                                    .filter(|(name, _)| name.eq_ignore_ascii_case("content-length"))
                                    .map(|(_, value)| value.trim().parse::<usize>().unwrap())
                            })
                            .unwrap_or(0);
                        if request.len() >= header_end + 4 + content_length {
                            break;
                        }
                    }
                }
                requests.push(request);
                write!(
                    socket,
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    response.len()
                )
                .unwrap();
                socket.write_all(&response).unwrap();
            }
            requests
        });
        (format!("http://{address}"), handle)
    }

    fn session(refresh_token: &str, access_token: &str) -> SessionTokens {
        SessionTokens {
            access_token: access_token.into(),
            refresh_token: refresh_token.into(),
            access_expires_at: chrono::Utc::now() + Duration::from_secs(300),
            refresh_expires_at: chrono::Utc::now() + Duration::from_secs(3600),
            org_id: 1,
            user_id: 1,
            username: "smoke".into(),
            display_name: "Smoke".into(),
            role: wms_contract::UserRole::Admin,
            project_codes: vec!["SAMPLE".into()],
        }
    }

    fn body(request: &[u8]) -> &[u8] {
        let header_end = request
            .windows(4)
            .position(|part| part == b"\r\n\r\n")
            .unwrap();
        &request[header_end + 4..]
    }

    /// One request header, matched case-insensitively. Reqwest lower-cases the
    /// names it writes, so comparing raw bytes would hide a header that IS there.
    fn header(request: &[u8], name: &str) -> Option<String> {
        let header_end = request.windows(4).position(|part| part == b"\r\n\r\n")?;
        String::from_utf8_lossy(&request[..header_end])
            .lines()
            .filter_map(|line| line.split_once(':'))
            .find(|(key, _)| key.trim().eq_ignore_ascii_case(name))
            .map(|(_, value)| value.trim().to_string())
    }

    fn request_line(request: &[u8]) -> String {
        String::from_utf8_lossy(request)
            .lines()
            .next()
            .unwrap_or_default()
            .to_string()
    }

    /// Signing out must NAME the session it revokes. The server reads the bearer
    /// token and revokes that session; sent anonymously the call answers 204 and
    /// revokes nothing, so the refresh token keeps the account alive for its full
    /// window after the user pressed "sign out".
    #[tokio::test]
    async fn logout_sends_the_bearer_token_and_forgets_the_session() {
        let (base, server) = http_server(vec![("204 No Content", Vec::new())]);
        let api = WmsApi::new(&base).unwrap();
        api.restore_session(&session("refresh-1", "access-1")).await;

        api.logout().await.unwrap();

        let requests = server.join().unwrap();
        assert_eq!(
            requests.len(),
            1,
            "logout is one request, not a refresh dance"
        );
        assert_eq!(
            request_line(&requests[0]),
            "POST /api/v1/auth/logout HTTP/1.1"
        );
        assert_eq!(
            header(&requests[0], "authorization").as_deref(),
            Some("Bearer access-1"),
            "the token is what names the session being revoked"
        );
        assert!(
            !String::from_utf8_lossy(&requests[0])
                .to_ascii_lowercase()
                .contains("idempotency-key:"),
            "logout carries no key: a retry after expiry must still revoke"
        );
        assert!(api.session_tokens().await.is_none());
    }

    /// The access token can already be expired when the person signs out. That is
    /// the ordinary case, not an error: refreshing would rotate a session this call
    /// is throwing away, and the server would still have the OLD access token in
    /// hand — one request, then forget.
    #[tokio::test]
    async fn logout_never_refreshes_an_expired_access_token() {
        let (base, server) = http_server(vec![(
            "401 Unauthorized",
            br#"{"error":{"code":"unauthorized","message":"Expired"}}"#.to_vec(),
        )]);
        let api = WmsApi::new(&base).unwrap();
        api.restore_session(&session("refresh-1", "expired-access"))
            .await;

        api.logout()
            .await
            .expect("sign-out succeeds even when the server says no");

        let requests = server.join().unwrap();
        assert_eq!(
            requests.len(),
            1,
            "a second request would be a refresh, which sign-out must not do"
        );
        assert_eq!(
            header(&requests[0], "authorization").as_deref(),
            Some("Bearer expired-access")
        );
        assert!(api.session_tokens().await.is_none());
    }

    /// Nothing to revoke means nothing to send. An anonymous POST would be refused
    /// by the server anyway, and a sign-out that cannot reach the server must still
    /// leave the client signed out — the local session is forgettable without it.
    #[tokio::test]
    async fn logout_without_a_session_sends_nothing() {
        let (base, server) = http_server(Vec::new());
        let api = WmsApi::new(&base).unwrap();

        api.logout().await.unwrap();

        assert!(server.join().unwrap().is_empty());
        assert!(api.session_tokens().await.is_none());
    }

    #[tokio::test]
    async fn multipart_import_refresh_retries_exact_bytes_and_key() {
        let (base, server) = http_server(vec![
            ("401 Unauthorized", br#"{"error":{"code":"unauthorized","message":"Expired"}}"#.to_vec()),
            ("200 OK", br#"{"refreshToken":"new-refresh","accessToken":"new-access","accessExpiresAt":"2026-11-25T12:00:00Z","refreshExpiresAt":"2026-12-25T12:00:00Z","orgId":1,"userId":1,"username":"smoke","displayName":"Smoke","role":"Admin","projectCodes":["SAMPLE"]}"#.to_vec()),
            ("200 OK", br#"{"rowCount":1,"created":1,"updated":0,"warnings":[]}"#.to_vec()),
        ]);
        let api = WmsApi::new(&base).unwrap();
        api.restore_session(&session("old-refresh", "old-access"))
            .await;
        let directory = tempfile::tempdir().unwrap();
        let store = wms_storage::SqliteStore::open(directory.path().join("sync.db")).unwrap();

        let report = api
            .import_file(
                &store,
                "/api/v1/projects/SAMPLE/qc/inspections:import",
                "qc.xlsx",
                b"workbook bytes".to_vec(),
            )
            .await
            .unwrap();
        assert_eq!(report.row_count, 1);
        let requests = server.join().unwrap();
        assert_eq!(requests.len(), 3);
        assert_eq!(body(&requests[0]), body(&requests[2]));
        for request in [&requests[0], &requests[2]] {
            // Reqwest writes header names in lower case.
            let text = String::from_utf8_lossy(request).to_ascii_lowercase();
            assert!(text.contains("idempotency-key: "));
            assert!(text.contains("multipart/form-data; boundary="));
        }
        let key = |request: &[u8]| {
            String::from_utf8_lossy(request)
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("idempotency-key")
                        .then(|| value.trim().to_owned())
                })
                .unwrap()
        };
        assert_eq!(key(&requests[0]), key(&requests[2]));
        assert_eq!(
            api.session_tokens().await.unwrap().access_token,
            "new-access"
        );
    }

    #[tokio::test]
    async fn weld_map_import_refreshes_once_and_invalidates_the_imported_page() {
        let (base, server) = http_server(vec![
            ("401 Unauthorized", br#"{"error":{"code":"unauthorized","message":"Expired"}}"#.to_vec()),
            ("200 OK", br#"{"refreshToken":"new-refresh","accessToken":"new-access","accessExpiresAt":"2026-11-25T12:00:00Z","refreshExpiresAt":"2026-12-25T12:00:00Z","orgId":1,"userId":1,"username":"smoke","displayName":"Smoke","role":"Admin","projectCodes":["SAMPLE"]}"#.to_vec()),
            ("200 OK", br#"{"batchId":42,"sourceName":"weld-map.xlsx","rowCount":6,"sheetName":"WeldMap","headerRow":4,"warnings":[]}"#.to_vec()),
        ]);
        let api = WmsApi::new(&base).unwrap();
        api.restore_session(&session("old-refresh", "old-access"))
            .await;
        let store = wms_storage::SqliteStore::open_in_memory().unwrap();
        let cached = "/api/v1/projects/SAMPLE/weld-map-rows?page=1&pageSize=200";
        store
            .cache_put(wms_sync::CachedResponse {
                resource_key: cached.into(),
                body: br#"{"items":[],"total":0}"#.to_vec(),
                fetched_at: chrono::Utc::now(),
            })
            .await
            .unwrap();

        let report = api
            .import_weld_map(
                &store,
                "SAMPLE",
                "weld-map.xlsx",
                b"workbook bytes".to_vec(),
            )
            .await
            .unwrap();
        assert_eq!(report.batch_id, 42);
        assert_eq!(report.row_count, 6);
        assert!(store.cache_get(cached).await.unwrap().is_none());

        let requests = server.join().unwrap();
        assert_eq!(requests.len(), 3);
        assert_eq!(body(&requests[0]), body(&requests[2]));
        let retry = String::from_utf8_lossy(&requests[2]);
        assert!(retry.contains("/api/v1/projects/SAMPLE/weld-map-rows:import"));
    }

    #[tokio::test]
    async fn a_committed_import_with_a_broken_summary_still_invalidates_the_register() {
        let (base, server) = http_server(vec![("200 OK", br#"{"unexpected":true}"#.to_vec())]);
        let api = WmsApi::new(&base).unwrap();
        let store = wms_storage::SqliteStore::open_in_memory().unwrap();
        let cached = "/api/v1/projects/SAMPLE/weld-map-rows?page=1&pageSize=200";
        store
            .cache_put(wms_sync::CachedResponse {
                resource_key: cached.into(),
                body: br#"{"items":[],"total":0}"#.to_vec(),
                fetched_at: chrono::Utc::now(),
            })
            .await
            .unwrap();

        let failure = api
            .import_weld_map(
                &store,
                "SAMPLE",
                "weld-map.xlsx",
                b"workbook bytes".to_vec(),
            )
            .await;
        assert!(matches!(failure, Err(ApiFailure::Serialization(_))));
        assert!(store.cache_get(cached).await.unwrap().is_none());
        server.join().unwrap();
    }

    #[tokio::test]
    async fn a_refused_import_keeps_the_last_cached_register() {
        let (base, server) = http_server(vec![(
            "422 Unprocessable Entity",
            br#"{"error":{"code":"rejected_by_rule","message":"The workbook has broken rows"}}"#
                .to_vec(),
        )]);
        let api = WmsApi::new(&base).unwrap();
        let store = wms_storage::SqliteStore::open_in_memory().unwrap();
        let cached = "/api/v1/projects/SAMPLE/weld-map-rows?page=1&pageSize=200";
        store
            .cache_put(wms_sync::CachedResponse {
                resource_key: cached.into(),
                body: br#"{"items":[],"total":0}"#.to_vec(),
                fetched_at: chrono::Utc::now(),
            })
            .await
            .unwrap();

        let failure = api
            .import_weld_map(
                &store,
                "SAMPLE",
                "weld-map.xlsx",
                b"workbook bytes".to_vec(),
            )
            .await;
        let failure = failure.expect_err("a refused workbook must fail");
        assert_eq!(failure.status(), Some(422));
        assert!(store.cache_get(cached).await.unwrap().is_some());
        server.join().unwrap();
    }

    #[tokio::test]
    async fn a_transport_failure_is_retryable_and_holds_back_the_same_row() {
        // Bind a port and close it again: connecting now fails at the transport
        // layer without depending on the machine's firewall or an external host.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);
        let api = WmsApi::new(&format!("http://{address}")).unwrap();
        let store = wms_storage::SqliteStore::open_in_memory().unwrap();
        let now = chrono::Utc::now();
        let queued = |id: &str, resource: &str| wms_sync::OutboxEntry {
            id: id.into(),
            origin: Some(api.origin()),
            resource_key: resource.into(),
            method: "POST".into(),
            path: "/api/v1/projects/SAMPLE/joint-production:record".into(),
            project_code: Some("SAMPLE".into()),
            headers: Default::default(),
            body: b"{}".to_vec(),
            status: wms_sync::OutboxStatus::Pending,
            attempts: 0,
            next_retry_at: None,
            last_error: None,
            conflict_json: None,
            created_at: now,
        };
        store.enqueue(queued("first", "joint:1")).await.unwrap();
        store.enqueue(queued("same-row", "joint:1")).await.unwrap();
        store.enqueue(queued("other-row", "joint:2")).await.unwrap();

        assert_eq!(api.drain_outbox(&store).await.unwrap(), 0);
        let entries = store.pending().await.unwrap();
        let first = entries.iter().find(|entry| entry.id == "first").unwrap();
        assert_eq!(first.status, wms_sync::OutboxStatus::Failed);
        assert!(
            first.next_retry_at.is_some(),
            "a transport failure keeps its retry time"
        );
        assert_eq!(first.attempts, 1);
        let same_row = entries.iter().find(|entry| entry.id == "same-row").unwrap();
        assert_eq!(same_row.status, wms_sync::OutboxStatus::Pending, "same-row");
        assert_eq!(same_row.attempts, 0, "the dependent edit must not be sent");
        // The other row was already in flight when the outage was noticed; it is
        // parked for retry rather than lost, and no new row was started after the
        // drop. One outage therefore costs at most the rows already in flight.
        let other_row = entries
            .iter()
            .find(|entry| entry.id == "other-row")
            .unwrap();
        assert_eq!(other_row.status, wms_sync::OutboxStatus::Failed);
        assert!(
            other_row.next_retry_at.is_some(),
            "an in-flight row is parked behind a retry time, not dropped"
        );
    }

    #[tokio::test]
    async fn independent_rows_drain_concurrently_but_one_row_stays_in_order() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{Arc, Mutex};
        // A server that handles each connection on its own thread and records
        // the peak number of requests in flight.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let in_flight = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let seen: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let (server_in_flight, server_peak, server_seen) =
            (in_flight.clone(), peak.clone(), seen.clone());
        let server = thread::spawn(move || {
            let mut handlers = Vec::new();
            for _ in 0..3 {
                let (mut socket, _) = listener.accept().unwrap();
                let reader = socket.try_clone().unwrap();
                let in_flight = server_in_flight.clone();
                let peak = server_peak.clone();
                let seen = server_seen.clone();
                handlers.push(thread::spawn(move || {
                    let mut request = Vec::new();
                    let mut buffer = [0_u8; 2048];
                    while let Ok(count) = (&reader).read(&mut buffer) {
                        if count == 0 {
                            break;
                        }
                        request.extend_from_slice(&buffer[..count]);
                        if let Some(header_end) =
                            request.windows(4).position(|part| part == b"\r\n\r\n")
                        {
                            let header = String::from_utf8_lossy(&request[..header_end]);
                            let content_length = header
                                .lines()
                                .find_map(|line| {
                                    line.split_once(':')
                                        .filter(|(name, _)| {
                                            name.eq_ignore_ascii_case("content-length")
                                        })
                                        .map(|(_, value)| value.trim().parse::<usize>().unwrap())
                                })
                                .unwrap_or(0);
                            if request.len() >= header_end + 4 + content_length {
                                break;
                            }
                        }
                    }
                    let now = in_flight.fetch_add(1, Ordering::SeqCst) + 1;
                    peak.fetch_max(now, Ordering::SeqCst);
                    thread::sleep(Duration::from_millis(40));
                    seen.lock()
                        .unwrap()
                        .push(String::from_utf8_lossy(&request).into_owned());
                    in_flight.fetch_sub(1, Ordering::SeqCst);
                    socket
                        .write_all(
                            b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        )
                        .unwrap();
                }));
            }
            for handler in handlers {
                handler.join().unwrap();
            }
        });
        let api = WmsApi::new(&format!("http://{address}")).unwrap();
        let store = wms_storage::SqliteStore::open_in_memory().unwrap();
        let now = chrono::Utc::now();
        let queued = |id: &str, resource: &str| wms_sync::OutboxEntry {
            id: id.into(),
            origin: Some(api.origin()),
            resource_key: resource.into(),
            method: "POST".into(),
            path: "/api/v1/projects/SAMPLE/joint-production:record".into(),
            project_code: Some("SAMPLE".into()),
            headers: Default::default(),
            body: format!("{{\"id\":\"{id}\"}}").into_bytes(),
            status: wms_sync::OutboxStatus::Pending,
            attempts: 0,
            next_retry_at: None,
            last_error: None,
            conflict_json: None,
            created_at: now,
        };
        // Row A has two edits that must stay in order; row B is independent.
        store.enqueue(queued("a1", "joint:A")).await.unwrap();
        store.enqueue(queued("b1", "joint:B")).await.unwrap();
        store.enqueue(queued("a2", "joint:A")).await.unwrap();

        assert_eq!(api.drain_outbox(&store).await.unwrap(), 3);
        assert!(store.pending().await.unwrap().is_empty());
        let order: Vec<String> = seen.lock().unwrap().clone();
        let position = |id: &str| {
            order
                .iter()
                .position(|request| request.contains(&format!("\"id\":\"{id}\"")))
                .unwrap_or_else(|| panic!("{id} was never sent"))
        };
        assert!(
            position("a1") < position("a2"),
            "the edits of one row keep their order"
        );
        assert!(
            peak.load(Ordering::SeqCst) >= 2,
            "two independent rows travel at the same time"
        );
        server.join().unwrap();
    }

    #[tokio::test]
    async fn two_simultaneous_drains_send_each_entry_once() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let attempts = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let server_attempts = attempts.clone();
        let server = std::thread::spawn(move || {
            for _ in 0..2 {
                let (mut socket, _) = listener.accept().unwrap();
                let mut buffer = [0u8; 4096];
                let count = socket.read(&mut buffer).unwrap();
                let request = String::from_utf8_lossy(&buffer[..count]);
                assert!(request.to_ascii_lowercase().contains("idempotency-key: "));
                server_attempts.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                socket
                    .write_all(
                        b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    )
                    .unwrap();
            }
        });
        let api = WmsApi::new(&format!("http://{address}")).unwrap();
        let store = wms_storage::SqliteStore::open_in_memory().unwrap();
        let now = chrono::Utc::now();
        let queued = |id: &str| wms_sync::OutboxEntry {
            id: id.into(),
            origin: Some(api.origin()),
            resource_key: format!("joint:{id}"),
            method: "POST".into(),
            path: "/api/v1/projects/SAMPLE/joint-production:record".into(),
            project_code: Some("SAMPLE".into()),
            headers: [("Idempotency-Key".to_string(), format!("key-{id}"))]
                .into_iter()
                .collect(),
            body: b"{}".to_vec(),
            status: wms_sync::OutboxStatus::Pending,
            attempts: 0,
            next_retry_at: None,
            last_error: None,
            conflict_json: None,
            created_at: now,
        };
        store.enqueue(queued("one")).await.unwrap();
        store.enqueue(queued("two")).await.unwrap();

        let first = api.drain_outbox(&store);
        let second = api.drain_outbox(&store);
        let (first, second) = tokio::join!(first, second);
        assert_eq!(first.unwrap() + second.unwrap(), 2);
        server.join().unwrap();
        assert_eq!(attempts.load(std::sync::atomic::Ordering::SeqCst), 2);
        assert!(store.pending().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn an_expired_refresh_token_notifies_the_owner_once() {
        let (base, server) = http_server(vec![(
            "401 Unauthorized",
            br#"{"error":{"code":"unauthorized","message":"Expired"}}"#.to_vec(),
        )]);
        let api = WmsApi::new(&base).unwrap();
        api.restore_session(&session("expired-refresh", "expired-access"))
            .await;
        let notified = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let observer_count = notified.clone();
        api.on_unauthorized(std::sync::Arc::new(move || {
            observer_count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }))
        .await;

        assert!(matches!(api.refresh().await, Err(ApiFailure::Unauthorized)));
        tokio::task::yield_now().await;
        assert_eq!(notified.load(std::sync::atomic::Ordering::SeqCst), 1);
        server.join().unwrap();
    }

    #[tokio::test]
    async fn replacing_the_observer_expires_the_current_owner_not_the_previous_one() {
        let (base, server) = http_server(vec![
            ("200 OK", br#"{"refreshToken":"current-refresh","accessToken":"current-access","accessExpiresAt":"2026-11-25T12:00:00Z","refreshExpiresAt":"2026-12-25T12:00:00Z","orgId":1,"userId":1,"username":"smoke","displayName":"Smoke","role":"Admin","projectCodes":["SAMPLE"]}"#.to_vec()),
            ("401 Unauthorized", br#"{"error":{"code":"unauthorized","message":"Expired"}}"#.to_vec()),
        ]);
        let api = WmsApi::new(&base).unwrap();
        api.restore_session(&session("first-refresh", "first-access"))
            .await;
        let old_notified = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let old_count = old_notified.clone();
        api.on_unauthorized(std::sync::Arc::new(move || {
            old_count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }))
        .await;
        let current_notified = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let current_count = current_notified.clone();
        api.on_unauthorized(std::sync::Arc::new(move || {
            current_count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }))
        .await;
        api.restore_session(&session("current-refresh", "current-access"))
            .await;

        assert!(api.refresh().await.is_ok());
        assert!(matches!(api.refresh().await, Err(ApiFailure::Unauthorized)));
        tokio::task::yield_now().await;
        assert_eq!(old_notified.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert_eq!(
            current_notified.load(std::sync::atomic::Ordering::SeqCst),
            1
        );
        server.join().unwrap();
    }

    #[tokio::test]
    async fn a_retryable_http_failure_holds_back_the_same_row() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let attempts = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let server_attempts = attempts.clone();
        let server = std::thread::spawn(move || {
            for (index, expected) in ["first", "other-row"].into_iter().enumerate() {
                let (mut socket, _) = listener.accept().unwrap();
                let mut buffer = [0u8; 4096];
                let count = socket.read(&mut buffer).unwrap();
                let request = String::from_utf8_lossy(&buffer[..count]);
                assert!(
                    request
                        .to_ascii_lowercase()
                        .contains(&format!("idempotency-key: key-{expected}"))
                );
                server_attempts.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let response = if index == 0 {
                    b"HTTP/1.1 503 Service Unavailable\r\nContent-Type: application/json\r\nContent-Length: 45\r\nConnection: close\r\n\r\n{\"error\":{\"code\":\"unavailable\",\"message\":\"Down\"}}".as_slice()
                } else {
                    b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        .as_slice()
                };
                socket.write_all(response).unwrap();
            }
        });
        let api = WmsApi::new(&format!("http://{address}")).unwrap();
        let store = wms_storage::SqliteStore::open_in_memory().unwrap();
        let now = chrono::Utc::now();
        let queued = |id: &str, resource: &str| wms_sync::OutboxEntry {
            id: id.into(),
            origin: Some(api.origin()),
            resource_key: resource.into(),
            method: "POST".into(),
            path: "/api/v1/projects/SAMPLE/joint-production:record".into(),
            project_code: Some("SAMPLE".into()),
            headers: [("Idempotency-Key".to_string(), format!("key-{id}"))]
                .into_iter()
                .collect(),
            body: b"{}".to_vec(),
            status: wms_sync::OutboxStatus::Pending,
            attempts: 0,
            next_retry_at: None,
            last_error: None,
            conflict_json: None,
            created_at: now,
        };
        store.enqueue(queued("first", "joint:1")).await.unwrap();
        store.enqueue(queued("same-row", "joint:1")).await.unwrap();
        store.enqueue(queued("other-row", "joint:2")).await.unwrap();

        assert_eq!(api.drain_outbox(&store).await.unwrap(), 1);
        server.join().unwrap();
        let entries = store.pending().await.unwrap();
        let first = entries.iter().find(|entry| entry.id == "first").unwrap();
        assert_eq!(first.status, wms_sync::OutboxStatus::Failed);
        assert!(first.next_retry_at.is_some());
        let same_row = entries.iter().find(|entry| entry.id == "same-row").unwrap();
        assert_eq!(same_row.status, wms_sync::OutboxStatus::Pending);
        assert_eq!(same_row.attempts, 0, "the dependent edit must not be sent");
        assert!(entries.iter().all(|entry| entry.id != "other-row"));
        assert_eq!(attempts.load(std::sync::atomic::Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn download_refreshes_expired_session_without_caching_refusals() {
        let (base, server) = http_server(vec![
            ("401 Unauthorized", br#"{"error":{"code":"unauthorized","message":"Expired"}}"#.to_vec()),
            ("200 OK", br#"{"refreshToken":"new-refresh","accessToken":"new-access","accessExpiresAt":"2026-11-25T12:00:00Z","refreshExpiresAt":"2026-12-25T12:00:00Z","orgId":1,"userId":1,"username":"smoke","displayName":"Smoke","role":"Admin","projectCodes":["SAMPLE"]}"#.to_vec()),
            ("200 OK", b"xlsx bytes".to_vec()),
        ]);
        let api = WmsApi::new(&base).unwrap();
        api.restore_session(&session("old-refresh", "old-access"))
            .await;
        let (name, bytes) = api
            .download_file("/api/v1/projects/SAMPLE/qc/report?format=xlsx")
            .await
            .unwrap();
        assert_eq!(name, "report");
        assert_eq!(bytes, b"xlsx bytes");
        let requests = server.join().unwrap();
        assert_eq!(requests.len(), 3);
        let refreshed = String::from_utf8_lossy(&requests[2]).to_ascii_lowercase();
        assert!(refreshed.contains("authorization: bearer new-access"));
    }

    #[test]
    fn multipart_bytes_are_stable_and_keep_the_boundary() {
        let first = multipart_body("qc.xlsx", b"workbook", "boundary-1");
        let second = multipart_body("qc.xlsx", b"workbook", "boundary-1");
        assert_eq!(first, second);
        assert!(first.starts_with(b"--boundary-1\r\n"));
        assert!(
            first
                .windows(b"workbook".len())
                .any(|part| part == b"workbook")
        );
        assert!(first.ends_with(b"\r\n--boundary-1--\r\n"));
        assert_ne!(
            first,
            multipart_body("qc.xlsx", b"workbook", "boundary-2"),
            "a different boundary must change the exact bytes being hashed"
        );
    }

    #[tokio::test]
    async fn me_returns_identity_and_all_server_capabilities() {
        let (base, server) = http_server(vec![(
            "200 OK",
            br#"{"id":7,"orgId":2,"username":"admin","displayName":"Administrator","role":"Admin","authenticationMethod":"Password","projectCodes":["W2M"],"can":{"manageUsers":true,"managePeople":true,"manageTasks":false,"exportSensitive":true,"restoreBackup":false,"deleteProject":true,"clearData":false}}"#.to_vec(),
        )]);
        let api = WmsApi::new(&base).unwrap();

        let response = api.me().await.unwrap();
        assert_eq!(response.user.username, "admin");
        assert!(response.can.manage_users);
        assert!(response.can.manage_people);
        assert!(!response.can.manage_tasks);
        assert!(response.can.export_sensitive);
        assert!(!response.can.restore_backup);
        assert!(response.can.delete_project);
        assert!(!response.can.clear_data);
        assert_eq!(
            request_line(&server.join().unwrap()[0]),
            "GET /api/v1/me HTTP/1.1"
        );
    }

    #[tokio::test]
    async fn audit_list_encodes_filters_and_get_uses_the_row_route() {
        let (base, server) = http_server(vec![
            ("200 OK", br#"{"items":[{"id":12,"projectId":null,"operationId":null,"entity":"welder","entityId":"7","action":"update","beforeJson":null,"afterJson":"{\"version\":3}","diffJson":"{}","actorId":4,"createdAt":"2026-11-29T09:00:00Z","createdBy":4,"updatedAt":"2026-11-29T09:00:00Z","updatedBy":4}],"total":1,"page":2,"pageSize":25,"pageCount":1,"hasMore":false,"isEmpty":false}"#.to_vec()),
            ("200 OK", br#"{"id":12,"projectId":null,"operationId":null,"entity":"welder","entityId":"7","action":"update","beforeJson":null,"afterJson":"{\"version\":3}","diffJson":"{}","actorId":4,"createdAt":"2026-11-29T09:00:00Z","createdBy":4,"updatedAt":"2026-11-29T09:00:00Z","updatedBy":4}"#.to_vec()),
        ]);
        let api = WmsApi::new(&base).unwrap();
        let filter = wms_contract::audit::AuditFilter {
            entity: Some("welder".into()),
            entity_id: Some("7".into()),
            action: Some("update".into()),
            operation_id: Some("op 1".into()),
            actor_id: Some(4),
        };

        let page = api.audit(&filter, 2, 25).await.unwrap();
        assert_eq!(page.items[0].after_json.as_deref(), Some("{\"version\":3}"));
        let entry = api.audit_entry(12).await.unwrap();
        assert_eq!(entry.id, 12);

        let requests = server.join().unwrap();
        let list = request_line(&requests[0]);
        assert!(list.contains("page=2&pageSize=25"));
        assert!(list.contains("entityId=7"));
        assert!(list.contains("operationId=op%201"));
        assert_eq!(request_line(&requests[1]), "GET /api/v1/audit/12 HTTP/1.1");
    }

    #[test]
    fn error_envelope_is_typed() {
        let error = parse_error(
            StatusCode::FORBIDDEN,
            br#"{"error":{"code":"forbidden","message":"No access"}}"#,
        );
        assert_eq!(error.code, "forbidden");
        assert_eq!(error.message, "No access");
    }

    /// Both 409s reach the queue; only one may open "keep mine".
    ///
    /// <para>`409 conflict` is two people editing one row: re-reading and
    /// re-stamping fixes it. `409 idempotency_key_reuse` is the CLIENT reusing a
    /// key for different bytes — re-reading cannot fix that, and re-stamping would
    /// apply the edit twice under a key the server already answered. The draft
    /// must park it as refused and never write a `conflict_json`, because that
    /// json is exactly what the "Keep mine" button reads.</para>
    #[tokio::test]
    async fn idempotency_reuse_is_parked_as_refused_not_as_a_version_conflict() {
        let (base, server) = http_server(vec![(
            "409 Conflict",
            br#"{"error":{"code":"idempotency_key_reuse","message":"The key was reused with a different body"}}"#.to_vec(),
        )]);
        let api = WmsApi::new(&base).unwrap();
        let store = wms_storage::SqliteStore::open_in_memory().unwrap();
        store
            .enqueue(wms_sync::OutboxEntry {
                id: "reused".into(),
                origin: Some(api.origin()),
                resource_key: "welder:7".into(),
                method: "PATCH".into(),
                path: "/api/v1/welders/7".into(),
                project_code: None,
                headers: [(
                    "Idempotency-Key".to_string(),
                    "22222222-2222-2222-2222-222222222222".to_string(),
                )]
                .into_iter()
                .collect(),
                body: br#"{"version":2,"name":"A"}"#.to_vec(),
                status: wms_sync::OutboxStatus::Pending,
                attempts: 0,
                next_retry_at: None,
                last_error: None,
                conflict_json: None,
                created_at: chrono::Utc::now(),
            })
            .await
            .unwrap();

        assert_eq!(api.drain_outbox(&store).await.unwrap(), 0);
        server.join().unwrap();
        let entry = store
            .pending()
            .await
            .unwrap()
            .into_iter()
            .find(|entry| entry.id == "reused")
            .unwrap();
        assert_eq!(
            entry.status,
            wms_sync::OutboxStatus::Failed,
            "key reuse is refused, not parked as a conflict"
        );
        assert!(
            entry.conflict_json.is_none(),
            "no conflict body means no 'Keep mine' button pointing at a dead key"
        );
        assert!(
            entry.next_retry_at.is_none(),
            "the same bytes will be refused again; retrying is not the answer"
        );
        assert!(
            entry
                .last_error
                .as_deref()
                .is_some_and(|text| text.contains("idempotency_key_reuse")),
            "the operator must be told WHICH 409 this was: {:?}",
            entry.last_error
        );
        // A refused entry holds back later edits of the same row: they were typed
        // on a state the server never accepted.
        assert!(wms_sync::rules::blocks_following(entry.status));
    }

    /// The control case for the test above: a real version conflict DOES store
    /// the server's body and stays open for "Keep mine".
    #[tokio::test]
    async fn a_version_conflict_keeps_the_server_row_for_keep_mine() {
        let (base, server) = http_server(vec![(
            "409 Conflict",
            br#"{"error":{"code":"conflict","message":"Somebody changed it","conflict":{"resource":"welder","id":7,"expectedVersion":2,"currentVersion":5,"changedFields":["name"]}}}"#.to_vec(),
        )]);
        let api = WmsApi::new(&base).unwrap();
        let store = wms_storage::SqliteStore::open_in_memory().unwrap();
        store
            .enqueue(wms_sync::OutboxEntry {
                id: "stale".into(),
                origin: Some(api.origin()),
                resource_key: "welder:7".into(),
                method: "PATCH".into(),
                path: "/api/v1/welders/7".into(),
                project_code: None,
                headers: Default::default(),
                body: br#"{"version":2,"name":"A"}"#.to_vec(),
                status: wms_sync::OutboxStatus::Pending,
                attempts: 0,
                next_retry_at: None,
                last_error: None,
                conflict_json: None,
                created_at: chrono::Utc::now(),
            })
            .await
            .unwrap();

        assert_eq!(api.drain_outbox(&store).await.unwrap(), 0);
        server.join().unwrap();
        let entry = store
            .pending()
            .await
            .unwrap()
            .into_iter()
            .find(|entry| entry.id == "stale")
            .unwrap();
        assert_eq!(entry.status, wms_sync::OutboxStatus::Conflict);
        let conflict = entry
            .conflict_json
            .expect("the server row is what we re-stamp from");
        let parsed: wms_contract::ConflictBody = serde_json::from_str(&conflict).unwrap();
        assert_eq!(parsed.current_version, 5);
        assert!(
            api.keep_mine(&store, "stale").await.unwrap(),
            "'keep mine' must be able to re-stamp a real conflict"
        );
    }

    #[tokio::test]
    async fn weld_map_settings_reads_the_project_scoped_route() {
        let (base, server) = http_server(vec![(
            "200 OK",
            br#"{"version":9,"settings":{"schemaVersion":1,"template":null,"columns":[{"field":"jointNo","header":"Joint No.","order":0,"hidden":false}]}}"#.to_vec(),
        )]);
        let api = WmsApi::new(&base).unwrap();

        let envelope = api.weld_map_settings("W2M DEMO").await.unwrap();
        assert_eq!(envelope.version, 9);
        assert_eq!(envelope.settings.unwrap().columns.len(), 1);

        // The project code is a path segment, not a raw substring: a code with a
        // space must arrive encoded or the route never matches.
        let requests = server.join().unwrap();
        let request = String::from_utf8_lossy(&requests[0]);
        assert!(request.starts_with("GET /api/v1/projects/W2M%20DEMO/weld-map-settings "));
    }

    /// A queue-first screen builds its entry before it has a client. Without the
    /// stamp the drain refuses the entry (origin unknown); with it the write is
    /// replayable against the server that composed it.
    #[test]
    fn a_locally_built_entry_is_stamped_with_this_client_origin() {
        let api = WmsApi::new("http://127.0.0.1:5233").unwrap();
        let entry = wms_sync::OutboxEntry {
            id: "local".into(),
            origin: None,
            resource_key: "PATCH:/api/v1/projects/P/data-control/rows".into(),
            method: "PATCH".into(),
            path: "/api/v1/projects/P/data-control/rows".into(),
            project_code: Some("P".into()),
            headers: Default::default(),
            body: b"{}".to_vec(),
            status: wms_sync::OutboxStatus::Pending,
            attempts: 0,
            next_retry_at: None,
            last_error: None,
            conflict_json: None,
            created_at: chrono::Utc::now(),
        };
        let stamped = api.stamp_entry(entry);
        assert_eq!(stamped.origin, Some(api.origin()));

        // An entry that already names a server is left alone: a stale queue from
        // another backend must not be re-pointed at this one.
        let other = wms_sync::ServerOrigin::parse("http://127.0.0.1:5999").unwrap();
        let already = api.stamp_entry(wms_sync::OutboxEntry {
            origin: Some(other.clone()),
            ..stamped.clone()
        });
        assert_eq!(already.origin, Some(other));
    }
}
