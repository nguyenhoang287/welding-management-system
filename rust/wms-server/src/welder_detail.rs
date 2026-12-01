//! Read-only port of the .NET welder detail and qualification-standing surface.
//!
//! <para>`WelderDetail.razor` asks for the welder and all of their certificates in
//! ONE request, then asks for one certificate's standing on a historical day. The
//! separate paged certificate collection remains part of the public .NET contract,
//! so this module serves it from the same query and status rule.</para>
//!
//! <para>These are company-wide rows, not project rows. The id fence therefore runs
//! first: a missing, soft-deleted or other-organisation welder/certificate is a 404
//! before any read. Like the .NET reference, a signed-in caller in the same
//! organisation may read the detail; no project-scoped permission is invented for
//! a company-wide row.</para>
//!
//! <para>Standing delegates to `wms_core::registers::cert_computed_status` and
//! `cert_days_between`. Business days stay `NaiveDate`; audit instants remain UTC.
//! No route here writes, and no state or qualification status is stored.</para>

use axum::Json;
use axum::extract::State;
use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::auth::CurrentUser;
use crate::db::{PgPool, PgRow, Row};
use crate::error::{ApiError, ApiResult};
use crate::http_errors::{ApiQuery, NumericId};
use crate::routes::{dotnet_utc_json, require_user};

// ------------------------------------------------------------------- contracts

#[derive(Debug, Clone, Serialize)]
pub struct WelderDto {
    pub id: i64,
    pub name: String,
    pub dob: Option<NaiveDate>,
    #[serde(rename = "idNumber")]
    pub id_number: Option<String>,
    pub phone: Option<String>,
    #[serde(rename = "photoRel")]
    pub photo_rel: Option<String>,
    pub notes: Option<String>,
    pub status: String,
    #[serde(rename = "createdAt")]
    pub created_at: Value,
    #[serde(rename = "createdBy")]
    pub created_by: Option<i64>,
    #[serde(rename = "updatedAt")]
    pub updated_at: Value,
    #[serde(rename = "updatedBy")]
    pub updated_by: Option<i64>,
    pub version: i32,
}

#[derive(Debug, Clone, Serialize)]
pub struct CertificateDto {
    pub id: i64,
    #[serde(rename = "welderId")]
    pub welder_id: i64,
    pub discipline: String,
    pub process: String,
    pub position: String,
    pub code: String,
    #[serde(rename = "baseMetal")]
    pub base_metal: Option<String>,
    #[serde(rename = "odRange")]
    pub od_range: Option<String>,
    #[serde(rename = "thicknessRange")]
    pub thickness_range: Option<String>,
    pub backing: Option<String>,
    #[serde(rename = "consumableRange")]
    pub consumable_range: Option<String>,
    #[serde(rename = "dateOfTest")]
    pub date_of_test: NaiveDate,
    #[serde(rename = "validUntil")]
    pub valid_until: NaiveDate,
    #[serde(rename = "expiryDate")]
    pub expiry_date: Option<NaiveDate>,
    #[serde(rename = "issuerCertNo")]
    pub issuer_cert_no: Option<String>,
    #[serde(rename = "wqtRef")]
    pub wqt_ref: Option<String>,
    #[serde(rename = "issuedInProject")]
    pub issued_in_project: Option<String>,
    pub origin: String,
    #[serde(rename = "qualifiedPosition")]
    pub qualified_position: Option<String>,
    pub note: Option<String>,
    #[serde(rename = "supersededBy")]
    pub superseded_by: Option<i64>,
    pub status: String,
    #[serde(rename = "createdAt")]
    pub created_at: Value,
    #[serde(rename = "createdBy")]
    pub created_by: Option<i64>,
    #[serde(rename = "updatedAt")]
    pub updated_at: Value,
    #[serde(rename = "updatedBy")]
    pub updated_by: Option<i64>,
    pub version: i32,
}

/// The single response consumed by `WelderDetail.razor::Load`; certificates are
/// the full `CertificateDto` rows, not a second abbreviated wire shape.
#[derive(Debug, Clone, Serialize)]
pub struct WelderDetailDto {
    pub welder: WelderDto,
    pub certificates: Vec<CertificateDto>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CertificateStandingDto {
    #[serde(rename = "certificateId")]
    pub certificate_id: i64,
    pub on: NaiveDate,
    pub status: String,
    #[serde(rename = "wasValid")]
    pub was_valid: bool,
    #[serde(rename = "daysUntilExpiry")]
    pub days_until_expiry: i32,
    pub reason: Option<String>,
}

/// The existing `workforce` module owns the readiness query and its evidence
/// gathering. This alias keeps this module's public read-model inventory explicit
/// without creating a second readiness implementation or DTO.
pub use crate::workforce::{ReadinessDto, get_readiness_handler};

/// Matches .NET `PagedResult<T>`: four primary fields plus its three computed
/// properties, all present even when the page is empty.
#[derive(Debug, Clone, Serialize)]
pub struct PagedResult<T> {
    pub items: Vec<T>,
    pub total: i32,
    pub page: i32,
    #[serde(rename = "pageSize")]
    pub page_size: i32,
    #[serde(rename = "pageCount")]
    pub page_count: i64,
    #[serde(rename = "hasMore")]
    pub has_more: bool,
    #[serde(rename = "isEmpty")]
    pub is_empty: bool,
}

impl<T> PagedResult<T> {
    fn new(items: Vec<T>, total: i64, page: i32, page_size: i32) -> Self {
        // .NET clamps the repository count to Int32 rather than overflowing a page.
        let total = total.min(i64::from(i32::MAX)) as i32;
        let page_count = if page_size <= 0 {
            i64::from(total > 0)
        } else {
            (i64::from(total) + i64::from(page_size) - 1) / i64::from(page_size)
        };
        Self {
            is_empty: items.is_empty(),
            items,
            total,
            page,
            page_size,
            page_count,
            has_more: page_size > 0 && i64::from(page) * i64::from(page_size) < i64::from(total),
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct WelderCertificatesQuery {
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub page: Option<i32>,
    #[serde(rename = "pageSize", default)]
    pub page_size: Option<i32>,
}

#[derive(Debug, Deserialize)]
pub struct CertificateStandingQuery {
    #[serde(default)]
    pub on: Option<String>,
}

// ---------------------------------------------------------------------- SQL rows

#[derive(Debug, Clone)]
pub struct WelderRow {
    pub id: i64,
    pub name: String,
    pub dob: Option<NaiveDate>,
    pub id_number: Option<String>,
    pub phone: Option<String>,
    pub photo_rel: Option<String>,
    pub notes: Option<String>,
    pub status: String,
    pub created_at: DateTime<Utc>,
    pub created_by: Option<i64>,
    pub updated_at: DateTime<Utc>,
    pub updated_by: Option<i64>,
    pub version: i32,
}

#[derive(Debug, Clone)]
pub struct CertificateRow {
    pub id: i64,
    pub welder_id: i64,
    pub discipline: String,
    pub process: String,
    pub position: String,
    pub code: String,
    pub base_metal: Option<String>,
    pub od_range: Option<String>,
    pub thickness_range: Option<String>,
    pub backing: Option<String>,
    pub consumable_range: Option<String>,
    pub date_of_test: NaiveDate,
    pub valid_until: NaiveDate,
    pub expiry_date: Option<NaiveDate>,
    pub issuer_cert_no: Option<String>,
    pub wqt_ref: Option<String>,
    pub issued_in_project: Option<String>,
    pub origin: String,
    pub qualified_position: Option<String>,
    pub note: Option<String>,
    pub superseded_by: Option<i64>,
    pub created_at: DateTime<Utc>,
    pub created_by: Option<i64>,
    pub updated_at: DateTime<Utc>,
    pub updated_by: Option<i64>,
    pub version: i32,
}

const WELDER_COLUMNS: &str = "id, name, dob, id_number, phone, photo_rel, notes, status, \
     created_at, created_by, updated_at, updated_by, version";
const CERTIFICATE_COLUMNS: &str = "id, welder_id, discipline, process, \"position\", code, \
     base_metal, od_range, thickness_range, backing, consumable_range, date_of_test, valid_until, \
     expiry_date, issuer_cert_no, wqt_ref, issued_in_project, origin, qualified_position, note, \
     superseded_by, created_at, created_by, updated_at, updated_by, version";

fn map_welder(row: PgRow) -> WelderRow {
    WelderRow {
        id: row.get("id"),
        name: row.get("name"),
        dob: row.get("dob"),
        id_number: row.get("id_number"),
        phone: row.get("phone"),
        photo_rel: row.get("photo_rel"),
        notes: row.get("notes"),
        status: row.get("status"),
        created_at: row.get("created_at"),
        created_by: row.get("created_by"),
        updated_at: row.get("updated_at"),
        updated_by: row.get("updated_by"),
        version: row.get("version"),
    }
}

fn map_certificate(row: PgRow) -> CertificateRow {
    CertificateRow {
        id: row.get("id"),
        welder_id: row.get("welder_id"),
        discipline: row.get("discipline"),
        process: row.get("process"),
        position: row.get("position"),
        code: row.get("code"),
        base_metal: row.get("base_metal"),
        od_range: row.get("od_range"),
        thickness_range: row.get("thickness_range"),
        backing: row.get("backing"),
        consumable_range: row.get("consumable_range"),
        date_of_test: row.get("date_of_test"),
        valid_until: row.get("valid_until"),
        expiry_date: row.get("expiry_date"),
        issuer_cert_no: row.get("issuer_cert_no"),
        wqt_ref: row.get("wqt_ref"),
        issued_in_project: row.get("issued_in_project"),
        origin: row.get("origin"),
        qualified_position: row.get("qualified_position"),
        note: row.get("note"),
        superseded_by: row.get("superseded_by"),
        created_at: row.get("created_at"),
        created_by: row.get("created_by"),
        updated_at: row.get("updated_at"),
        updated_by: row.get("updated_by"),
        version: row.get("version"),
    }
}

pub fn to_welder_dto(row: &WelderRow) -> WelderDto {
    WelderDto {
        id: row.id,
        name: row.name.clone(),
        dob: row.dob,
        id_number: row.id_number.clone(),
        phone: row.phone.clone(),
        photo_rel: row.photo_rel.clone(),
        notes: row.notes.clone(),
        status: row.status.clone(),
        created_at: dotnet_utc_json(row.created_at),
        created_by: row.created_by,
        updated_at: dotnet_utc_json(row.updated_at),
        updated_by: row.updated_by,
        version: row.version,
    }
}

pub fn to_certificate_dto(row: &CertificateRow, on: NaiveDate) -> CertificateDto {
    CertificateDto {
        id: row.id,
        welder_id: row.welder_id,
        discipline: row.discipline.clone(),
        process: row.process.clone(),
        position: row.position.clone(),
        code: row.code.clone(),
        base_metal: row.base_metal.clone(),
        od_range: row.od_range.clone(),
        thickness_range: row.thickness_range.clone(),
        backing: row.backing.clone(),
        consumable_range: row.consumable_range.clone(),
        date_of_test: row.date_of_test,
        valid_until: row.valid_until,
        expiry_date: row.expiry_date,
        issuer_cert_no: row.issuer_cert_no.clone(),
        wqt_ref: row.wqt_ref.clone(),
        issued_in_project: row.issued_in_project.clone(),
        origin: row.origin.clone(),
        qualified_position: row.qualified_position.clone(),
        note: row.note.clone(),
        superseded_by: row.superseded_by,
        status: wms_core::registers::cert_computed_status(row.valid_until, row.superseded_by, on)
            .to_string(),
        created_at: dotnet_utc_json(row.created_at),
        created_by: row.created_by,
        updated_at: dotnet_utc_json(row.updated_at),
        updated_by: row.updated_by,
        version: row.version,
    }
}

// ------------------------------------------------------------------ read queries

pub async fn find_welder(pool: &PgPool, id: i64, org_id: i64) -> ApiResult<Option<WelderRow>> {
    Ok(crate::db::query(&format!(
        "SELECT {WELDER_COLUMNS} FROM welder
         WHERE id = $1 AND org_id = $2 AND deleted_at IS NULL"
    ))
    .bind(id)
    .bind(org_id)
    .fetch_optional(pool)
    .await?
    .map(map_welder))
}

pub async fn find_certificate(
    pool: &PgPool,
    id: i64,
    org_id: i64,
) -> ApiResult<Option<CertificateRow>> {
    Ok(crate::db::query(&format!(
        "SELECT {CERTIFICATE_COLUMNS} FROM certificate
         WHERE id = $1 AND org_id = $2 AND deleted_at IS NULL"
    ))
    .bind(id)
    .bind(org_id)
    .fetch_optional(pool)
    .await?
    .map(map_certificate))
}

/// `None` means .NET's empty-page answer for an unknown status. `Some([])` means
/// no filter; keeping those cases distinct prevents an unknown label from
/// accidentally returning the whole qualification history.
fn parsed_status_filter(status: Option<&str>) -> Option<Vec<String>> {
    // An absent/blank query means no filter. Only an explicitly unknown label
    // maps to .NET's empty-page answer.
    let Some(status) = status.map(str::trim).filter(|value| !value.is_empty()) else {
        return Some(Vec::new());
    };
    let known = ["Active", "Expiring Soon", "Expired", "Superseded"];
    let mut wanted = Vec::new();
    for part in status.split(',').map(str::trim) {
        if part.is_empty() {
            continue;
        }
        if !known.contains(&part) {
            return None;
        }
        if !wanted.iter().any(|value| value == part) {
            wanted.push(part.to_string());
        }
    }
    Some(wanted)
}

async fn list_certificates(
    pool: &PgPool,
    org_id: i64,
    welder_id: i64,
) -> ApiResult<Vec<CertificateRow>> {
    Ok(crate::db::query(&format!(
        "SELECT {CERTIFICATE_COLUMNS} FROM certificate
         WHERE org_id = $1 AND welder_id = $2 AND deleted_at IS NULL
         ORDER BY valid_until, id"
    ))
    .bind(org_id)
    .bind(welder_id)
    .fetch_all(pool)
    .await?
    .into_iter()
    .map(map_certificate)
    .collect())
}

/// The unfiltered page, read with LIMIT/OFFSET in SQL. Without a status filter
/// there is nothing to compute in Rust, and a welder with hundreds of
/// certificates used to have every row transferred and mapped just to render
/// twenty. The count is a second statement on purpose: a window count disappears
/// when OFFSET lands past the last row, which would report "total 0" for a deep
/// page.
async fn list_certificates_page(
    pool: &PgPool,
    org_id: i64,
    welder_id: i64,
    page: i32,
    page_size: i32,
) -> ApiResult<(Vec<CertificateRow>, i64)> {
    let total: i64 = crate::db::query_scalar(
        "SELECT count(*) FROM certificate
         WHERE org_id = $1 AND welder_id = $2 AND deleted_at IS NULL",
    )
    .bind(org_id)
    .bind(welder_id)
    .fetch_one(pool)
    .await?;
    let rows = crate::db::query(&format!(
        "SELECT {CERTIFICATE_COLUMNS} FROM certificate
         WHERE org_id = $1 AND welder_id = $2 AND deleted_at IS NULL
         ORDER BY valid_until, id
         LIMIT NULLIF($3, 0) OFFSET $4"
    ))
    .bind(org_id)
    .bind(welder_id)
    .bind(i64::from(page_size))
    .bind(i64::from(page - 1) * i64::from(page_size))
    .fetch_all(pool)
    .await?;
    Ok((rows.into_iter().map(map_certificate).collect(), total))
}

fn certificate_page(
    rows: &[CertificateRow],
    today: NaiveDate,
    wanted: Option<&[String]>,
    page: i32,
    page_size: i32,
) -> (Vec<CertificateDto>, i64) {
    let Some(wanted) = wanted else {
        return (Vec::new(), 0);
    };
    // One welder holds hundreds rather than millions of certificates. Filtering
    // this bounded read in Rust keeps the status predicate in wms-core instead of
    // maintaining a second SQL CASE that can silently disagree with the DTO.
    let matching: Vec<_> = rows
        .iter()
        .filter(|row| {
            wanted.is_empty()
                || wanted.iter().any(|status| {
                    status
                        == wms_core::registers::cert_computed_status(
                            row.valid_until,
                            row.superseded_by,
                            today,
                        )
                })
        })
        .collect();
    let total = matching.len() as i64;
    let (offset, limit) = if page_size == 0 {
        (0, matching.len())
    } else {
        (
            (i64::from(page - 1) * i64::from(page_size)) as usize,
            page_size as usize,
        )
    };
    let items = matching
        .into_iter()
        .skip(offset)
        .take(limit)
        .map(|row| to_certificate_dto(row, today))
        .collect();
    (items, total)
}

fn normalise_page(page: Option<i32>, page_size: Option<i32>) -> (i32, i32) {
    let page = page.filter(|value| *value >= 1).unwrap_or(1);
    // Paging.Normalise preserves zero even though its comment recommends it only
    // for exports; CertificateRepository interprets zero as no LIMIT/OFFSET.
    let size = match page_size.unwrap_or(200) {
        value if value < 0 => 200,
        value => value.min(1000),
    };
    (page, size)
}

async fn require_welder(pool: &PgPool, id: i64, user: &CurrentUser) -> ApiResult<WelderRow> {
    find_welder(pool, id, user.org_id)
        .await?
        .ok_or_else(|| ApiError::not_found("No such welder."))
}

async fn require_certificate(
    pool: &PgPool,
    id: i64,
    user: &CurrentUser,
) -> ApiResult<CertificateRow> {
    find_certificate(pool, id, user.org_id)
        .await?
        .ok_or_else(|| ApiError::not_found("No such certificate."))
}

fn parse_day(value: Option<&str>) -> ApiResult<NaiveDate> {
    match value.map(str::trim) {
        None | Some("") => Ok(wms_core::registers::today_local()),
        Some(value) => NaiveDate::parse_from_str(value, "%Y-%m-%d")
            .map_err(|_| ApiError::invalid("on", "on must be a valid date in YYYY-MM-DD format.")),
    }
}

fn standing(row: &CertificateRow, on: NaiveDate) -> CertificateStandingDto {
    let status = wms_core::registers::cert_computed_status(row.valid_until, row.superseded_by, on);
    let reason = match status {
        "Superseded" => Some("This certificate was superseded by a newer one.".to_string()),
        "Expired" => Some(format!("This certificate expired on {}.", row.valid_until)),
        _ => None,
    };
    CertificateStandingDto {
        certificate_id: row.id,
        on,
        status: status.to_string(),
        was_valid: matches!(status, "Active" | "Expiring Soon"),
        days_until_expiry: wms_core::registers::cert_days_between(on, row.valid_until)
            .clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32,
        reason,
    }
}

// -------------------------------------------------------------------- handlers

pub async fn get_welder_detail_handler(
    State(state): State<crate::AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    NumericId(welder_id): NumericId,
) -> ApiResult<Json<WelderDetailDto>> {
    let user = require_user(user.map(axum::Extension))?;
    // The tenant fence intentionally precedes the permission gate: a 403 would
    // confirm that another organisation's id exists.
    let welder = require_welder(&state.pool, welder_id, &user).await?;
    let today = wms_core::registers::today_local();
    let certificates = list_certificates(&state.pool, user.org_id, welder_id).await?;
    Ok(Json(WelderDetailDto {
        welder: to_welder_dto(&welder),
        certificates: certificates
            .iter()
            .map(|row| to_certificate_dto(row, today))
            .collect(),
    }))
}

pub async fn list_welder_certificates_handler(
    State(state): State<crate::AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    NumericId(welder_id): NumericId,
    ApiQuery(query): ApiQuery<WelderCertificatesQuery>,
) -> ApiResult<Json<PagedResult<CertificateDto>>> {
    let user = require_user(user.map(axum::Extension))?;
    require_welder(&state.pool, welder_id, &user).await?;
    let (page, page_size) = normalise_page(query.page, query.page_size);
    let today = wms_core::registers::today_local();
    let wanted = parsed_status_filter(query.status.as_deref());
    let (items, total) = match wanted.as_deref() {
        // An explicitly unknown label is .NET's empty page.
        None => (Vec::new(), 0),
        // No status filter: let SQL do the paging and counting.
        Some([]) => {
            let (rows, total) =
                list_certificates_page(&state.pool, user.org_id, welder_id, page, page_size)
                    .await?;
            (
                rows.iter()
                    .map(|row| to_certificate_dto(row, today))
                    .collect(),
                total,
            )
        }
        // A status filter needs the core predicate, so read this welder's
        // (bounded) history and filter in Rust.
        Some(statuses) => {
            let rows = list_certificates(&state.pool, user.org_id, welder_id).await?;
            certificate_page(&rows, today, Some(statuses), page, page_size)
        }
    };
    Ok(Json(PagedResult::new(items, total, page, page_size)))
}

pub async fn get_certificate_handler(
    State(state): State<crate::AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    NumericId(certificate_id): NumericId,
) -> ApiResult<Json<CertificateDto>> {
    let user = require_user(user.map(axum::Extension))?;
    let certificate = require_certificate(&state.pool, certificate_id, &user).await?;
    Ok(Json(to_certificate_dto(
        &certificate,
        wms_core::registers::today_local(),
    )))
}

pub async fn get_certificate_standing_handler(
    State(state): State<crate::AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    NumericId(certificate_id): NumericId,
    ApiQuery(query): ApiQuery<CertificateStandingQuery>,
) -> ApiResult<Json<CertificateStandingDto>> {
    let user = require_user(user.map(axum::Extension))?;
    let certificate = require_certificate(&state.pool, certificate_id, &user).await?;
    let on = parse_day(query.on.as_deref())?;
    Ok(Json(standing(&certificate, on)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn certificate_wire_shape_keeps_nullable_fields_and_camel_case_names() {
        let row = CertificateRow {
            id: 7,
            welder_id: 3,
            discipline: "Welding".into(),
            process: "SMAW".into(),
            position: "1G".into(),
            code: "ASME IX".into(),
            base_metal: None,
            od_range: None,
            thickness_range: None,
            backing: None,
            consumable_range: None,
            date_of_test: NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
            valid_until: NaiveDate::from_ymd_opt(2026, 6, 30).unwrap(),
            expiry_date: None,
            issuer_cert_no: None,
            wqt_ref: None,
            issued_in_project: None,
            origin: "New Qualified".into(),
            qualified_position: None,
            note: None,
            superseded_by: None,
            created_at: DateTime::parse_from_rfc3339("2026-01-01T00:00:00Z")
                .unwrap()
                .with_timezone(&Utc),
            created_by: None,
            updated_at: DateTime::parse_from_rfc3339("2026-01-01T00:00:00Z")
                .unwrap()
                .with_timezone(&Utc),
            updated_by: None,
            version: 1,
        };
        let value = serde_json::to_value(to_certificate_dto(
            &row,
            NaiveDate::from_ymd_opt(2026, 3, 1).unwrap(),
        ))
        .unwrap();
        let keys: BTreeSet<_> = value.as_object().unwrap().keys().cloned().collect();
        assert_eq!(
            keys,
            [
                "backing",
                "baseMetal",
                "code",
                "consumableRange",
                "createdAt",
                "createdBy",
                "dateOfTest",
                "discipline",
                "expiryDate",
                "id",
                "issuerCertNo",
                "issuedInProject",
                "note",
                "odRange",
                "origin",
                "position",
                "process",
                "qualifiedPosition",
                "status",
                "supersededBy",
                "thicknessRange",
                "updatedAt",
                "updatedBy",
                "validUntil",
                "version",
                "wqtRef",
                "welderId",
            ]
            .into_iter()
            .map(str::to_string)
            .collect()
        );
        assert_eq!(value["baseMetal"], Value::Null);
        assert_eq!(value["dateOfTest"], "2026-01-01");
        assert_eq!(value["validUntil"], "2026-06-30");
        assert_eq!(value["createdAt"], "2026-01-01T00:00:00Z");
        assert_eq!(value["status"], "Active");
    }

    #[test]
    fn standing_uses_historical_days_and_inclusive_expiry_boundary() {
        let mut row = CertificateRow {
            id: 7,
            welder_id: 3,
            discipline: "Welding".into(),
            process: "SMAW".into(),
            position: "1G".into(),
            code: "ASME IX".into(),
            base_metal: None,
            od_range: None,
            thickness_range: None,
            backing: None,
            consumable_range: None,
            date_of_test: NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
            valid_until: NaiveDate::from_ymd_opt(2026, 6, 30).unwrap(),
            expiry_date: None,
            issuer_cert_no: None,
            wqt_ref: None,
            issued_in_project: None,
            origin: "New Qualified".into(),
            qualified_position: None,
            note: None,
            superseded_by: None,
            created_at: DateTime::parse_from_rfc3339("2026-01-01T00:00:00Z")
                .unwrap()
                .with_timezone(&Utc),
            created_by: None,
            updated_at: DateTime::parse_from_rfc3339("2026-01-01T00:00:00Z")
                .unwrap()
                .with_timezone(&Utc),
            updated_by: None,
            version: 1,
        };
        let expiry = NaiveDate::from_ymd_opt(2026, 6, 30).unwrap();
        let result = standing(&row, expiry);
        assert_eq!(result.status, "Expiring Soon");
        assert!(result.was_valid);
        assert_eq!(result.days_until_expiry, 0);
        assert_eq!(result.reason, None);

        let result = standing(&row, expiry + chrono::Duration::days(1));
        assert_eq!(result.status, "Expired");
        assert!(!result.was_valid);
        assert_eq!(result.days_until_expiry, -1);
        assert_eq!(
            result.reason.as_deref(),
            Some("This certificate expired on 2026-06-30.")
        );

        row.superseded_by = Some(8);
        let result = standing(&row, expiry + chrono::Duration::days(1));
        assert_eq!(result.status, "Superseded");
        assert!(!result.was_valid);
        assert_eq!(
            result.reason.as_deref(),
            Some("This certificate was superseded by a newer one.")
        );
    }

    #[test]
    fn paging_matches_dotnet_normalisation_and_computed_properties() {
        let (page, size) = normalise_page(Some(0), Some(-1));
        assert_eq!((page, size), (1, 200));
        let (page, size) = normalise_page(Some(2), Some(1001));
        assert_eq!((page, size), (2, 1000));
        let page = PagedResult::new(Vec::<i32>::new(), 0, 1, 200);
        assert_eq!(page.page_count, 0);
        assert!(page.is_empty);
        assert!(!page.has_more);
        assert_eq!(parsed_status_filter(Some("Demob/Inactive")), None);
        assert_eq!(
            parsed_status_filter(Some("Active, Expired,Active")),
            Some(vec!["Active".into(), "Expired".into()])
        );
    }
}
