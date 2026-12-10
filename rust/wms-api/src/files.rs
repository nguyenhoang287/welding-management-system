use reqwest::{Method, StatusCode};
use serde::de::DeserializeOwned;
use uuid::Uuid;

use crate::{ApiFailure, RequestBody, WmsApi, decode_json, encode, parse_error, project_from_path};

impl WmsApi {
    /// Uploads a workbook to an import endpoint.
    ///
    /// Deliberately NOT part of the outbox: file bytes cannot be queued in a
    /// way that survives a restart cheaply, and a half-queued workbook is worse
    /// than an honest "connect to the server to import". On success it drops the
    /// cached reads the import made stale.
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
    /// Like `import_file`, deliberately NOT part of the outbox; an offline
    /// attach is an honest failure rather than a half-queued file. A successful
    /// upload still drops the cached reads it made stale.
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
        self.upload_file(store, &path, file_name, bytes).await
    }

    /// Fetches a file (an export, a report) and returns its name and bytes.
    ///
    /// The name comes from `Content-Disposition` when the server sent one, and
    /// falls back to the last path segment.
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
}

/// Builds multipart bytes once. Reqwest's Form chooses a fresh random boundary each
/// time it is sent, which would change the idempotency hash on a refresh retry.
pub(crate) fn multipart_body(file_name: &str, bytes: &[u8], boundary: &str) -> Vec<u8> {
    let mut body = Vec::with_capacity(bytes.len() + file_name.len() + 256);
    body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
    body.extend_from_slice(b"Content-Disposition: form-data; name=\"file\"; filename=\"");
    body.extend_from_slice(file_name.replace('"', "%22").as_bytes());
    body.extend_from_slice(
        b"\"\r\nContent-Type: application/vnd.openxmlformats-officedocument.spreadsheetml.sheet\r\n\r\n",
    );
    body.extend_from_slice(bytes);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    body
}

/// Reads the file name out of a `Content-Disposition` header.
///
/// Both plain `filename="x.xlsx"` and RFC 5987 `filename*=UTF-8''x.xlsx`
/// (used for Vietnamese file names) are handled.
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
