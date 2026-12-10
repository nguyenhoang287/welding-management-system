use super::*;

// -------------------------------------------------------------------- SQL rows

#[derive(Debug, Clone)]
pub struct EmploymentRow {
    pub id: i64,
    pub org_id: i64,
    pub welder_id: i64,
    pub start_date: NaiveDate,
    pub end_date: Option<NaiveDate>,
    pub status: String,
    pub employment_type: String,
    pub role: Option<String>,
    pub role_title: Option<String>,
    pub grade: Option<String>,
    pub notes: Option<String>,
    pub created_at: DateTime<Utc>,
    pub created_by: Option<i64>,
    pub updated_at: DateTime<Utc>,
    pub updated_by: Option<i64>,
    pub version: i32,
}

#[derive(Debug, Clone)]
pub struct AvailabilityRow {
    pub id: i64,
    pub org_id: i64,
    pub welder_id: i64,
    pub start_date: NaiveDate,
    pub end_date: Option<NaiveDate>,
    pub kind: String,
    pub status: Option<String>,
    pub reason: String,
    pub notes: Option<String>,
    pub created_at: DateTime<Utc>,
    pub created_by: Option<i64>,
    pub updated_at: DateTime<Utc>,
    pub updated_by: Option<i64>,
    pub version: i32,
}

#[derive(Debug, Clone)]
pub struct TrainingRow {
    pub id: i64,
    pub org_id: i64,
    pub welder_id: i64,
    pub training_type: String,
    pub provider: Option<String>,
    pub completed_date: NaiveDate,
    pub valid_until: Option<NaiveDate>,
    pub certificate_ref: Option<String>,
    pub notes: Option<String>,
    pub created_at: DateTime<Utc>,
    pub created_by: Option<i64>,
    pub updated_at: DateTime<Utc>,
    pub updated_by: Option<i64>,
    pub version: i32,
}

#[derive(Debug, Clone)]
pub struct WelderRow {
    pub id: i64,
    pub name: String,
    pub status: String,
}

pub(super) fn map_employment(row: PgRow) -> EmploymentRow {
    EmploymentRow {
        id: row.get("id"),
        org_id: row.get("org_id"),
        welder_id: row.get("welder_id"),
        start_date: row.get("start_date"),
        end_date: row.get("end_date"),
        status: row.get("status"),
        employment_type: row.get("employment_type"),
        role: row.get("role"),
        role_title: row.get("role_title"),
        grade: row.get("grade"),
        notes: row.get("notes"),
        created_at: row.get("created_at"),
        created_by: row.get("created_by"),
        updated_at: row.get("updated_at"),
        updated_by: row.get("updated_by"),
        version: row.get("version"),
    }
}

pub(super) fn map_availability(row: PgRow) -> AvailabilityRow {
    AvailabilityRow {
        id: row.get("id"),
        org_id: row.get("org_id"),
        welder_id: row.get("welder_id"),
        start_date: row.get("start_date"),
        end_date: row.get("end_date"),
        kind: row.get("kind"),
        status: row.get("status"),
        reason: row.get("reason"),
        notes: row.get("notes"),
        created_at: row.get("created_at"),
        created_by: row.get("created_by"),
        updated_at: row.get("updated_at"),
        updated_by: row.get("updated_by"),
        version: row.get("version"),
    }
}

pub(super) fn map_training(row: PgRow) -> TrainingRow {
    TrainingRow {
        id: row.get("id"),
        org_id: row.get("org_id"),
        welder_id: row.get("welder_id"),
        training_type: row.get("training_type"),
        provider: row.get("provider"),
        completed_date: row.get("completed_date"),
        valid_until: row.get("valid_until"),
        certificate_ref: row.get("certificate_ref"),
        notes: row.get("notes"),
        created_at: row.get("created_at"),
        created_by: row.get("created_by"),
        updated_at: row.get("updated_at"),
        updated_by: row.get("updated_by"),
        version: row.get("version"),
    }
}

pub(super) fn map_welder(row: PgRow) -> WelderRow {
    WelderRow {
        id: row.get("id"),
        name: row.get("name"),
        status: row.get("status"),
    }
}

pub async fn find_welder(pool: &PgPool, id: i64, org_id: i64) -> ApiResult<Option<WelderRow>> {
    Ok(crate::db::query(
        "SELECT id, name, status FROM welder
         WHERE id = $1 AND org_id = $2 AND deleted_at IS NULL",
    )
    .bind(id)
    .bind(org_id)
    .fetch_optional(pool)
    .await?
    .map(map_welder))
}

pub(super) async fn list_employment(
    pool: &PgPool,
    welder_id: i64,
    org_id: i64,
) -> ApiResult<Vec<EmploymentRow>> {
    Ok(crate::db::query(&format!(
        "SELECT {EMPLOYMENT_COLUMNS} FROM welder_employment
         WHERE welder_id = $1 AND org_id = $2 AND deleted_at IS NULL
         ORDER BY start_date, id"
    ))
    .bind(welder_id)
    .bind(org_id)
    .fetch_all(pool)
    .await?
    .into_iter()
    .map(map_employment)
    .collect())
}

pub(super) async fn find_employment(
    pool: &PgPool,
    id: i64,
    org_id: i64,
) -> ApiResult<Option<EmploymentRow>> {
    Ok(crate::db::query(&format!(
        "SELECT {EMPLOYMENT_COLUMNS} FROM welder_employment
         WHERE id = $1 AND org_id = $2 AND deleted_at IS NULL"
    ))
    .bind(id)
    .bind(org_id)
    .fetch_optional(pool)
    .await?
    .map(map_employment))
}

pub(super) async fn list_availability(
    pool: &PgPool,
    welder_id: i64,
    org_id: i64,
) -> ApiResult<Vec<AvailabilityRow>> {
    Ok(crate::db::query(&format!(
        "SELECT {AVAILABILITY_COLUMNS} FROM availability_block
         WHERE welder_id = $1 AND org_id = $2 AND deleted_at IS NULL
         ORDER BY start_date, id"
    ))
    .bind(welder_id)
    .bind(org_id)
    .fetch_all(pool)
    .await?
    .into_iter()
    .map(map_availability)
    .collect())
}

pub(super) async fn find_availability(
    pool: &PgPool,
    id: i64,
    org_id: i64,
) -> ApiResult<Option<AvailabilityRow>> {
    Ok(crate::db::query(&format!(
        "SELECT {AVAILABILITY_COLUMNS} FROM availability_block
         WHERE id = $1 AND org_id = $2 AND deleted_at IS NULL"
    ))
    .bind(id)
    .bind(org_id)
    .fetch_optional(pool)
    .await?
    .map(map_availability))
}

pub(super) async fn list_training(
    pool: &PgPool,
    welder_id: i64,
    org_id: i64,
) -> ApiResult<Vec<TrainingRow>> {
    Ok(crate::db::query(&format!(
        "SELECT {TRAINING_COLUMNS} FROM training_record
         WHERE welder_id = $1 AND org_id = $2 AND deleted_at IS NULL
         ORDER BY completed_date DESC, id DESC"
    ))
    .bind(welder_id)
    .bind(org_id)
    .fetch_all(pool)
    .await?
    .into_iter()
    .map(map_training)
    .collect())
}

pub(super) async fn find_training(
    pool: &PgPool,
    id: i64,
    org_id: i64,
) -> ApiResult<Option<TrainingRow>> {
    Ok(crate::db::query(&format!(
        "SELECT {TRAINING_COLUMNS} FROM training_record
         WHERE id = $1 AND org_id = $2 AND deleted_at IS NULL"
    ))
    .bind(id)
    .bind(org_id)
    .fetch_optional(pool)
    .await?
    .map(map_training))
}

pub(super) fn block_from_row(row: &AvailabilityRow) -> AvailabilityBlockRuleInput {
    AvailabilityBlockRuleInput {
        start: Some(row.start_date),
        end: row.end_date,
        status: row.status.clone(),
        kind: row.kind.clone(),
        reason: row.reason.clone(),
    }
}

pub(super) fn employment_dto(row: &EmploymentRow, today: NaiveDate) -> EmploymentDto {
    EmploymentDto {
        id: row.id,
        welder_id: row.welder_id,
        start_date: row.start_date,
        end_date: row.end_date,
        status: row.status.clone(),
        employment_type: row.employment_type.clone(),
        role: row.role.clone(),
        role_title: row.role_title.clone(),
        grade: row.grade.clone(),
        notes: row.notes.clone(),
        covers_today: row.start_date <= today && row.end_date.is_none_or(|end| today <= end),
        created_at: crate::routes::dotnet_utc_json(row.created_at),
        created_by: row.created_by,
        updated_at: crate::routes::dotnet_utc_json(row.updated_at),
        updated_by: row.updated_by,
        version: row.version,
    }
}

pub(super) fn availability_dto(row: &AvailabilityRow, today_status: &str) -> AvailabilityDto {
    AvailabilityDto {
        id: row.id,
        welder_id: row.welder_id,
        start_date: row.start_date,
        end_date: row.end_date,
        kind: row.kind.clone(),
        status: row.status.clone(),
        reason: row.reason.clone(),
        notes: row.notes.clone(),
        today_status: today_status.to_string(),
        created_at: crate::routes::dotnet_utc_json(row.created_at),
        created_by: row.created_by,
        updated_at: crate::routes::dotnet_utc_json(row.updated_at),
        updated_by: row.updated_by,
        version: row.version,
    }
}

pub(super) fn training_dto(row: &TrainingRow, today: NaiveDate) -> TrainingDto {
    TrainingDto {
        id: row.id,
        welder_id: row.welder_id,
        training_type: row.training_type.clone(),
        provider: row.provider.clone(),
        completed_date: row.completed_date,
        valid_until: row.valid_until,
        certificate_ref: row.certificate_ref.clone(),
        notes: row.notes.clone(),
        status: training_status(row.valid_until, today),
        created_at: crate::routes::dotnet_utc_json(row.created_at),
        created_by: row.created_by,
        updated_at: crate::routes::dotnet_utc_json(row.updated_at),
        updated_by: row.updated_by,
        version: row.version,
    }
}

pub(super) fn clean(value: Option<&str>) -> Option<String> {
    wms_core::workforce::clean(value)
}

pub(super) fn merged(request: Option<&str>, current: Option<&str>) -> Option<String> {
    match request {
        None => current.map(str::to_string),
        Some(value) => clean(Some(value)),
    }
}

// --------------------------------------------------------------- fences/audit

pub(super) async fn require_welder(
    pool: &PgPool,
    id: i64,
    user: &CurrentUser,
) -> ApiResult<WelderRow> {
    find_welder(pool, id, user.org_id)
        .await?
        .ok_or_else(|| ApiError::not_found("No such welder."))
}

pub(super) async fn require_child_welder(
    pool: &PgPool,
    path_welder_id: i64,
    child_welder_id: i64,
    user: &CurrentUser,
) -> ApiResult<WelderRow> {
    let welder = require_welder(pool, path_welder_id, user).await?;
    if child_welder_id != path_welder_id {
        // WorkforceEndpoints validates body-vs-path before it touches any child
        // row: two ways of naming the welder are two ways to disagree, and the
        // caller can fix a field. It is 400 validation_failed, never a 404 that
        // would suggest the welder does not exist.
        return Err(ApiError::invalid(
            "welderId",
            "The welder in the body must be the welder in the path.",
        ));
    }
    Ok(welder)
}

pub(super) fn audit_document(row: &PgRow, column: &str) -> ApiResult<Value> {
    let text: String = row.get(column);
    serde_json::from_str(&text).map_err(|_| {
        ApiError::new_internal("The workforce row could not be read for its audit entry.")
    })
}

pub(super) async fn record_audit(
    tx: &mut Transaction<'_, Postgres>,
    org_id: i64,
    entity: &str,
    action: &str,
    before: Option<&Value>,
    after: Option<&Value>,
    actor_id: i64,
) -> ApiResult<()> {
    let documents =
        crate::audit::for_row(entity, action, before, after, Some(actor_id), Some(org_id))?;
    crate::audit::record(
        tx,
        crate::audit::AuditRecord {
            org_id: documents.org_id,
            project_id: documents.project_id,
            operation_id: None,
            entity,
            entity_id: documents.entity_id.as_deref(),
            action,
            before: documents.before,
            after: documents.after,
            diff: documents.diff,
            actor_id: Some(actor_id),
        },
    )
    .await
}

pub(super) fn unique_constraint(error: &crate::db::Error) -> Option<&str> {
    if let crate::db::Error::Database(database_error) = error
        && database_error.is_unique_violation()
    {
        return Some(database_error.constraint().unwrap_or("unnamed constraint"));
    }
    None
}

pub(super) fn availability_unique_error(error: &crate::db::Error) -> Option<ApiError> {
    unique_constraint(error).map(|_| {
        ApiError::unique_violation(
            Some("welderId"),
            "This welder already has an identical block for the same dates.",
        )
    })
}

pub(super) fn training_unique_error(error: &crate::db::Error) -> Option<ApiError> {
    unique_constraint(error).map(|_| {
        ApiError::unique_violation(
            Some("trainingType"),
            "This welder already has a record of that training completed on the same date.",
        )
    })
}

pub(super) async fn changed_by(
    pool: &PgPool,
    user_id: Option<i64>,
) -> ApiResult<Option<wms_contract::UserRef>> {
    let Some(user_id) = user_id else {
        return Ok(None);
    };
    Ok(
        crate::db::query("SELECT id, display_name FROM app_user WHERE id = $1")
            .bind(user_id)
            .fetch_optional(pool)
            .await?
            .map(|row| wms_contract::UserRef {
                user_id: row.get("id"),
                display_name: row.get("display_name"),
            }),
    )
}

// The import/report service signatures mirror the .NET service calls;
// grouping them into a context struct would not change behavior.
pub(super) struct ConflictInfo<'a> {
    resource: &'a str,
    label: &'a str,
    id: i64,
    expected_version: i32,
    current_version: i32,
    updated_at: DateTime<Utc>,
    updated_by: Option<i64>,
    current: Value,
}

pub(super) async fn conflict(pool: &PgPool, info: ConflictInfo<'_>) -> ApiResult<ApiError> {
    let ConflictInfo {
        resource,
        label,
        id,
        expected_version,
        current_version,
        updated_at,
        updated_by,
        current,
    } = info;
    let changed_by = changed_by(pool, updated_by).await?;
    let who = changed_by
        .as_ref()
        .map(|user| user.display_name.as_str())
        .unwrap_or("somebody else");
    Ok(ApiError::conflict(
        format!("This {label} was changed by {who} while you were editing it."),
        wms_contract::ConflictBody {
            resource: resource.into(),
            id,
            expected_version,
            current_version,
            changed_by,
            changed_at: Some(updated_at),
            changed_fields: Vec::new(),
            current: Some(current),
        },
    ))
}

// ------------------------------------------------------------------- helpers

#[derive(Debug, Deserialize)]
pub struct AvailabilityQuery {
    #[serde(default)]
    pub on: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct ReadinessQuery {
    #[serde(default)]
    pub on: Option<String>,
    #[serde(rename = "requireQualification", default)]
    pub require_qualification: Option<bool>,
}

pub(super) fn parse_day(value: Option<&str>) -> ApiResult<NaiveDate> {
    match value.map(str::trim) {
        None | Some("") => Ok(wms_core::registers::today_local()),
        Some(value) => NaiveDate::parse_from_str(value, "%Y-%m-%d")
            .map_err(|_| ApiError::invalid("on", "on must be a valid date in YYYY-MM-DD format.")),
    }
}

pub(super) fn employment_field_errors(errors: Vec<String>) -> BTreeMap<String, String> {
    let mut fields = BTreeMap::new();
    for error in errors {
        let key = if error.starts_with("Start date") {
            "startDate"
        } else if error.starts_with("End date") {
            "endDate"
        } else if error.starts_with("Employment status") {
            "status"
        } else if error.starts_with("Employment type") {
            "employmentType"
        } else if error.starts_with("Welder") {
            "welderId"
        } else if error.starts_with("Role") {
            "role"
        } else if error.starts_with("Grade") {
            "grade"
        } else if error.starts_with("Notes") {
            "notes"
        } else {
            "value"
        };
        fields.entry(key.to_string()).or_insert(error);
    }
    fields
}

pub(super) fn availability_field_errors(errors: Vec<String>) -> BTreeMap<String, String> {
    let mut fields = BTreeMap::new();
    for error in errors {
        let key = if error.starts_with("Start date") {
            "startDate"
        } else if error.starts_with("End date") {
            "endDate"
        } else if error.starts_with("Availability status") {
            "status"
        } else if error.starts_with("Availability kind") {
            "kind"
        } else if error.starts_with("Reason") {
            "reason"
        } else if error.starts_with("Welder") {
            "welderId"
        } else {
            "value"
        };
        fields.entry(key.to_string()).or_insert(error);
    }
    fields
}

pub(super) fn training_field_errors(errors: Vec<String>) -> BTreeMap<String, String> {
    let mut fields = BTreeMap::new();
    for error in errors {
        let key = if error.starts_with("Welder id") {
            "welderId"
        } else if error.starts_with("Training type") {
            "trainingType"
        } else if error.starts_with("Provider") {
            "provider"
        } else if error.starts_with("Completed date") {
            "completedDate"
        } else if error.starts_with("Valid until") {
            "validUntil"
        } else if error.starts_with("Certificate reference") {
            "certificateRef"
        } else if error.starts_with("Notes") {
            "notes"
        } else {
            "value"
        };
        fields.entry(key.to_string()).or_insert(error);
    }
    fields
}

pub(super) fn reject_employment_timeline(periods: &[EmploymentPeriod]) -> ApiResult<()> {
    let errors = validate_employment_timeline(periods);
    if errors.is_empty() {
        Ok(())
    } else {
        Err(ApiError::rejected_by_rule(format!(
            "This employment period overlaps another one, or the history would have more than one open-ended period. {}",
            errors.join(" ")
        )))
    }
}

pub(super) async fn reject_overlapping_availability(
    state: &crate::AppState,
    welder_id: i64,
    user: &CurrentUser,
    candidate: &AvailabilityBlockRuleInput,
    except_id: Option<i64>,
) -> ApiResult<()> {
    for row in list_availability(&state.pool, welder_id, user.org_id).await? {
        if except_id == Some(row.id) {
            continue;
        }
        let existing = block_from_row(&row);
        if overlaps(candidate.start, candidate.end, existing.start, existing.end) {
            return Err(ApiError::rejected_by_rule(format!(
                "This block overlaps an existing block for this welder ({} to {}).",
                row.start_date,
                row.end_date
                    .map(|date| date.to_string())
                    .unwrap_or_else(|| "open".into())
            )));
        }
    }
    Ok(())
}

pub(super) async fn employment_conflict(
    state: &crate::AppState,
    current: &EmploymentRow,
    expected_version: i32,
    path_welder_id: i64,
) -> ApiResult<ApiError> {
    let fresh = find_employment(&state.pool, current.id, current.org_id)
        .await?
        .filter(|row| row.welder_id == path_welder_id)
        .unwrap_or_else(|| current.clone());
    conflict(
        &state.pool,
        ConflictInfo {
            resource: "welder_employment",
            label: "employment period",
            id: current.id,
            expected_version,
            current_version: fresh.version,
            updated_at: fresh.updated_at,
            updated_by: fresh.updated_by,
            current: serde_json::to_value(employment_dto(
                &fresh,
                wms_core::registers::today_local(),
            ))
            .expect("an employment DTO serializes"),
        },
    )
    .await
}

pub(super) async fn availability_conflict(
    state: &crate::AppState,
    current: &AvailabilityRow,
    expected_version: i32,
    path_welder_id: i64,
) -> ApiResult<ApiError> {
    let fresh = find_availability(&state.pool, current.id, current.org_id)
        .await?
        .filter(|row| row.welder_id == path_welder_id)
        .unwrap_or_else(|| current.clone());
    conflict(
        &state.pool,
        ConflictInfo {
            resource: "availability_block",
            label: "availability block",
            id: current.id,
            expected_version,
            current_version: fresh.version,
            updated_at: fresh.updated_at,
            updated_by: fresh.updated_by,
            current: serde_json::to_value(availability_dto(&fresh, "Available"))
                .expect("an availability DTO serializes"),
        },
    )
    .await
}

pub(super) async fn training_conflict(
    state: &crate::AppState,
    current: &TrainingRow,
    expected_version: i32,
    path_welder_id: i64,
) -> ApiResult<ApiError> {
    let fresh = find_training(&state.pool, current.id, current.org_id)
        .await?
        .filter(|row| row.welder_id == path_welder_id)
        .unwrap_or_else(|| current.clone());
    conflict(
        &state.pool,
        ConflictInfo {
            resource: "training_record",
            label: "training record",
            id: current.id,
            expected_version,
            current_version: fresh.version,
            updated_at: fresh.updated_at,
            updated_by: fresh.updated_by,
            current: serde_json::to_value(training_dto(&fresh, wms_core::registers::today_local()))
                .expect("a training DTO serializes"),
        },
    )
    .await
}
