//! Network loading, offline SQLite cache, outbox writes, and import/export
//! paths for the four registers.

use std::sync::Arc;

use dioxus::prelude::*;
use wms_api::{ApiFailure, WmsApi};
use wms_contract::registers::UpdateWelderRequest;
use wms_storage::SqliteStore;
use wms_sync::SyncStore;
use wms_sync::register_write::{PendingRegisterWrite, RegisterTarget};

use super::model::{
    Editing, OptionalEdits, PAGE_SIZE, RegisterKind, RegisterPage, nonempty, page_count,
};

/// Import path of a register, or `None` when the register has no workbook import.
pub(super) fn import_path(kind: RegisterKind, project_code: &str) -> Option<String> {
    let code = urlencoding::encode(project_code);
    match kind {
        RegisterKind::Materials => Some(format!("/api/v1/projects/{code}/materials:import")),
        RegisterKind::Drawings => Some(format!("/api/v1/projects/{code}/drawings:import")),
        RegisterKind::Welders => None,
        RegisterKind::Certificates => Some("/api/v1/certificates:import".into()),
    }
}

/// Export path of a register (`?template=false` explicit where accepted).
pub(super) fn export_path(kind: RegisterKind, project_code: &str) -> String {
    let code = urlencoding::encode(project_code);
    match kind {
        RegisterKind::Materials => {
            format!("/api/v1/projects/{code}/materials:export?template=false")
        }
        RegisterKind::Drawings => {
            format!("/api/v1/projects/{code}/drawings:export?template=false")
        }
        RegisterKind::Welders => "/api/v1/welders:export".into(),
        RegisterKind::Certificates => "/api/v1/certificates:export?template=false".into(),
    }
}

/// List path and query kept separate so `cache_keys::key_for` sorts the query
/// identically to outbox invalidation prefixes.
pub(super) fn list_request(kind: RegisterKind, project_code: &str, page: i32) -> (String, String) {
    let path = match kind {
        RegisterKind::Materials => format!(
            "/api/v1/projects/{}/materials",
            urlencoding::encode(project_code)
        ),
        RegisterKind::Drawings => format!(
            "/api/v1/projects/{}/drawings",
            urlencoding::encode(project_code)
        ),
        RegisterKind::Welders => "/api/v1/welders".to_string(),
        RegisterKind::Certificates => "/api/v1/certificates".to_string(),
    };
    (path, format!("page={page}&pageSize={PAGE_SIZE}"))
}

fn edited_wire_value(new: &str, original: &str) -> Option<serde_json::Value> {
    let new = new.trim();
    if new == original.trim() {
        None
    } else if new.is_empty() {
        Some(serde_json::Value::Null)
    } else {
        Some(serde_json::Value::String(new.into()))
    }
}

fn date_patch(
    new: &str,
    original: &str,
    label: &str,
) -> Result<Option<Option<chrono::NaiveDate>>, String> {
    match edited_wire_value(new, original) {
        None => Ok(None),
        Some(serde_json::Value::Null) => Ok(Some(None)),
        Some(value) => serde_json::from_value::<chrono::NaiveDate>(value)
            .map(|date| Some(Some(date)))
            .map_err(|_| {
                format!("{label}: enter a valid date (YYYY-MM-DD) or leave it blank to clear.")
            }),
    }
}

/// Build a PATCH outbox entry containing only the fields shown in the edit form.
pub(super) fn build_update(
    edit: &Editing,
    primary: &str,
    secondary: Option<String>,
    optional: &OptionalEdits,
    project_code: Option<&str>,
) -> Result<PendingRegisterWrite, String> {
    let result = match edit.kind {
        RegisterKind::Materials => {
            let mut request = wms_contract::registers::UpdateMaterialRequest {
                version: edit.version,
                heat_no: nonempty(primary),
                mtc_no: secondary,
                description: None,
                grade: None,
                spec: None,
                size: None,
                qty: None,
                unit: None,
                received_date: date_patch(
                    &optional.received_date,
                    &edit.optional.received_date,
                    "Received date",
                )?,
                location: None,
            };
            if let Some(qty) = edited_wire_value(&optional.quantity, &edit.optional.quantity) {
                // Reuse the wire Decimal parser, never an intermediate f64.
                let parsed: wms_contract::registers::UpdateMaterialRequest =
                    serde_json::from_value(
                        serde_json::json!({"version": edit.version, "qty": qty}),
                    )
                    .map_err(|_| {
                        "Quantity: enter a decimal number or leave it blank to clear.".to_string()
                    })?;
                request.qty = parsed.qty;
                if request
                    .qty
                    .flatten()
                    .is_some_and(|number| number.is_sign_negative())
                {
                    return Err("Quantity cannot be negative.".into());
                }
            }
            PendingRegisterWrite::update(RegisterTarget::Material, project_code, edit.id, &request)
        }
        RegisterKind::Drawings => PendingRegisterWrite::update(
            RegisterTarget::Drawing,
            project_code,
            edit.id,
            &wms_contract::registers::UpdateDrawingRequest {
                version: edit.version,
                number: None,
                revision: secondary,
                title: nonempty(primary),
                discipline: None,
                status: None,
                issue_date: date_patch(
                    &optional.issue_date,
                    &edit.optional.issue_date,
                    "Issue date",
                )?,
                received_date: date_patch(
                    &optional.received_date,
                    &edit.optional.received_date,
                    "Received date",
                )?,
                supersedes_id: None,
                notes: None,
            },
        ),
        RegisterKind::Welders => PendingRegisterWrite::update(
            RegisterTarget::Welder,
            project_code,
            edit.id,
            &UpdateWelderRequest {
                version: edit.version,
                name: nonempty(primary),
                dob: None,
                id_number: None,
                phone: secondary,
                notes: None,
                status: None,
            },
        ),
        RegisterKind::Certificates => PendingRegisterWrite::update(
            RegisterTarget::Certificate,
            project_code,
            edit.id,
            &wms_contract::registers::UpdateCertificateRequest {
                version: edit.version,
                discipline: None,
                process: None,
                position: None,
                code: nonempty(primary),
                date_of_test: None,
                valid_until: None,
                base_metal: None,
                od_range: None,
                thickness_range: None,
                backing: None,
                consumable_range: None,
                expiry_date: None,
                issuer_cert_no: secondary,
                wqt_ref: None,
                issued_in_project: None,
                origin: None,
                qualified_position: None,
                note: None,
            },
        ),
    };
    result.map_err(|error| format!("Could not queue this update: {error}"))
}

/// Enqueue one register write, drain the outbox immediately, then bump reload.
pub(super) fn enqueue(
    client: Arc<WmsApi>,
    local: Arc<SqliteStore>,
    write: Result<PendingRegisterWrite, serde_json::Error>,
    on_error: EventHandler<String>,
    mut reload: Signal<u32>,
) {
    spawn(async move {
        match write {
            Ok(write) => {
                if let Err(error) = local.enqueue(client.stamp_entry(write.to_entry())).await {
                    on_error.call(error.to_string());
                }
                if let Err(error) = client.drain_outbox(local.as_ref()).await {
                    on_error.call(error.to_string());
                }
            }
            Err(error) => on_error.call(error.to_string()),
        }
        reload += 1;
    });
}

pub(super) struct RegisterLoadUi {
    pub(super) pages: Signal<Option<RegisterPage>>,
    pub(super) notice: Signal<Option<String>>,
    pub(super) loaded: Signal<bool>,
    pub(super) load_error: Signal<Option<String>>,
    pub(super) page_no: Signal<i32>,
}

pub(super) fn load_register(
    which: RegisterKind,
    code: String,
    page: i32,
    client: Arc<WmsApi>,
    local: Arc<SqliteStore>,
    ui: RegisterLoadUi,
    on_error: EventHandler<String>,
) {
    let RegisterLoadUi {
        mut pages,
        mut notice,
        mut loaded,
        mut load_error,
        mut page_no,
    } = ui;
    spawn(async move {
        load_error.set(None);
        let (path, query) = list_request(which, &code, page);
        let key = client.cache_key(&format!("{path}?{query}"));

        let fetched: Result<RegisterPage, ApiFailure> = match which {
            RegisterKind::Materials => client
                .materials(&code, page, PAGE_SIZE)
                .await
                .map(RegisterPage::Materials),
            RegisterKind::Drawings => client
                .drawings(&code, page, PAGE_SIZE)
                .await
                .map(RegisterPage::Drawings),
            RegisterKind::Welders => client
                .welders(page, PAGE_SIZE)
                .await
                .map(RegisterPage::Welders),
            RegisterKind::Certificates => client
                .certificates(page, PAGE_SIZE)
                .await
                .map(RegisterPage::Certificates),
        };

        match fetched {
            Ok(fresh) => {
                load_error.set(None);
                let total = fresh.total();
                let empty_page = fresh.items_len() == 0;
                let last_page = page_count(total, fresh.page_size());
                if let Some(bytes) = fresh.to_cached_bytes() {
                    let _ = local
                        .cache_put(wms_sync::CachedResponse {
                            resource_key: key,
                            body: bytes,
                            fetched_at: chrono::Utc::now(),
                        })
                        .await;
                }
                pages.set(Some(fresh));
                notice.set(None);
                if empty_page && page > last_page {
                    page_no.set(last_page);
                } else if empty_page {
                    pages.set(None);
                }
            }
            // Only a transport failure falls back to cache: a 403 means access
            // was withdrawn, and showing yesterday's rows would hide that.
            Err(failure) if failure.is_offline() => match local.cache_get(&key).await {
                Ok(Some(cached)) => {
                    match RegisterPage::from_cached_bytes(which, &cached.body) {
                        Some(cached_page) => pages.set(Some(cached_page)),
                        None => pages.set(None),
                    }
                    notice.set(Some(format!(
                        "Offline — showing the last cached page. {failure}"
                    )));
                }
                Ok(None) => {
                    pages.set(None);
                    notice.set(Some(format!("Offline and nothing cached yet. {failure}")));
                }
                Err(_) => {
                    pages.set(None);
                    notice.set(Some(format!(
                        "Offline and the cache could not be read. {failure}"
                    )));
                }
            },
            Err(failure) => {
                let message = failure.to_string();
                pages.set(None);
                load_error.set(Some(message.clone()));
                on_error.call(message);
            }
        }
        loaded.set(true);
    });
}

#[cfg(test)]
mod nullable_form_tests {
    use super::*;

    #[test]
    fn the_material_form_omits_untouched_fields_and_enqueues_an_explicit_clear() {
        let editing = Editing {
            id: 42,
            version: 7,
            kind: RegisterKind::Materials,
            optional: OptionalEdits {
                quantity: "12.50".into(),
                received_date: "2026-12-01".into(),
                ..Default::default()
            },
        };
        let outgoing = build_update(
            &editing,
            "H1",
            None,
            &OptionalEdits {
                quantity: "12.50".into(),
                ..Default::default()
            },
            Some("FIXTURE"),
        )
        .unwrap()
        .to_entry();
        let body: serde_json::Value = serde_json::from_slice(&outgoing.body).unwrap();
        assert!(body.get("qty").is_none());
        assert!(body.get("receivedDate").unwrap().is_null());
        assert_eq!(body["version"], 7);
        assert!(
            build_update(
                &editing,
                "H1",
                None,
                &OptionalEdits {
                    quantity: "not a number".into(),
                    ..Default::default()
                },
                Some("FIXTURE"),
            )
            .is_err()
        );
        assert!(
            build_update(
                &editing,
                "H1",
                None,
                &OptionalEdits {
                    received_date: "2026-02-31".into(),
                    ..Default::default()
                },
                Some("FIXTURE"),
            )
            .is_err()
        );
    }
}
