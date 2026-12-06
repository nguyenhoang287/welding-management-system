//! WPS register writes: the head (WPS number, subcontractor), the revisions,
//! and the approval transition that keeps at most one Approved revision.
//!
//! <para>The shape is the drawing register's: the org fence runs before the
//! permission gate, every write commits its audit entry in the same
//! transaction, a stale version is a 409, and a duplicate natural key is a 422.
//! Approval is the one rule the other registers do not have: it demotes the
//! current Approved revision to Obsolete and approves the new one in ONE
//! transaction, serialised by locking the head row.</para>

use super::*;

use wms_contract::wps::{
    CreateWpsDocumentRequest, CreateWpsRevisionRequest, UpdateWpsDocumentRequest,
    UpdateWpsRevisionRequest, WpsDocumentDto, WpsRevisionActionRequest, WpsRevisionFields,
};

// ---------------------------------------------------------------- the head

#[derive(Debug, Clone)]
pub struct WpsHeadRow {
    pub project_id: i64,
    pub wps_no: String,
    pub subcontractor: Option<String>,
    pub updated_at: chrono::DateTime<chrono::Utc>,
    pub updated_by: Option<i64>,
    pub version: i32,
}

const HEAD_COLUMNS: &str = "project_id, wps_no, subcontractor, updated_at, updated_by, version";

fn map_head(row: crate::db::PgRow) -> WpsHeadRow {
    WpsHeadRow {
        project_id: row.get("project_id"),
        wps_no: row.get("wps_no"),
        subcontractor: row.get("subcontractor"),
        updated_at: row.get("updated_at"),
        updated_by: row.get("updated_by"),
        version: row.get("version"),
    }
}

/// One WPS head, WITHOUT an org filter; the caller resolves the project first.
pub async fn find_head(pool: &PgPool, id: i64) -> ApiResult<Option<WpsHeadRow>> {
    Ok(crate::db::query(&format!(
        "SELECT {HEAD_COLUMNS} FROM wps_document WHERE id = $1 AND deleted_at IS NULL"
    ))
    .bind(id)
    .fetch_optional(pool)
    .await?
    .map(map_head))
}

// ------------------------------------------------------------ a revision

#[derive(Debug, Clone)]
pub struct WpsRevisionRow {
    pub project_id: i64,
    pub wps_document_id: i64,
    pub revision: String,
    pub title: String,
    pub discipline: Option<String>,
    pub standard_code: Option<String>,
    pub process: Option<String>,
    pub position: Option<String>,
    pub joint_type: Option<String>,
    pub base_material: Option<String>,
    pub p_no: Option<String>,
    pub group_no: Option<String>,
    pub thickness_range: Option<String>,
    pub od_range: Option<String>,
    pub backing: Option<String>,
    pub consumable_range: Option<String>,
    pub preheat: Option<String>,
    pub interpass_temperature: Option<String>,
    pub pwht: Option<String>,
    pub shielding_gas: Option<String>,
    pub issued_date: Option<chrono::NaiveDate>,
    pub approval_date: Option<chrono::NaiveDate>,
    pub effective_date: Option<chrono::NaiveDate>,
    pub issuer: Option<String>,
    pub approver: Option<String>,
    pub notes: Option<String>,
    pub status: String,
    pub updated_at: chrono::DateTime<chrono::Utc>,
    pub updated_by: Option<i64>,
    pub version: i32,
}

const REVISION_COLUMNS: &str = "project_id, wps_document_id, revision, title, discipline, \
     standard_code, process, position, joint_type, base_material, p_no, group_no, \
     thickness_range, od_range, backing, consumable_range, preheat, interpass_temperature, \
     pwht, shielding_gas, issued_date, approval_date, effective_date, issuer, approver, \
     notes, status, updated_at, updated_by, version";

fn map_revision(row: crate::db::PgRow) -> WpsRevisionRow {
    WpsRevisionRow {
        project_id: row.get("project_id"),
        wps_document_id: row.get("wps_document_id"),
        revision: row.get("revision"),
        title: row.get("title"),
        discipline: row.get("discipline"),
        standard_code: row.get("standard_code"),
        process: row.get("process"),
        position: row.get("position"),
        joint_type: row.get("joint_type"),
        base_material: row.get("base_material"),
        p_no: row.get("p_no"),
        group_no: row.get("group_no"),
        thickness_range: row.get("thickness_range"),
        od_range: row.get("od_range"),
        backing: row.get("backing"),
        consumable_range: row.get("consumable_range"),
        preheat: row.get("preheat"),
        interpass_temperature: row.get("interpass_temperature"),
        pwht: row.get("pwht"),
        shielding_gas: row.get("shielding_gas"),
        issued_date: row.get("issued_date"),
        approval_date: row.get("approval_date"),
        effective_date: row.get("effective_date"),
        issuer: row.get("issuer"),
        approver: row.get("approver"),
        notes: row.get("notes"),
        status: row.get("status"),
        updated_at: row.get("updated_at"),
        updated_by: row.get("updated_by"),
        version: row.get("version"),
    }
}

pub async fn find_revision(pool: &PgPool, id: i64) -> ApiResult<Option<WpsRevisionRow>> {
    Ok(crate::db::query(&format!(
        "SELECT {REVISION_COLUMNS} FROM wps_revision WHERE id = $1 AND deleted_at IS NULL"
    ))
    .bind(id)
    .fetch_optional(pool)
    .await?
    .map(map_revision))
}

// ------------------------------------------------------------ the values

/// One revision's full content AFTER merging a request with the stored row (or
/// with a cloned revision). Validation and the INSERT/UPDATE both read this,
/// so "what the file will hold" and "what was checked" are the same values.
#[derive(Debug, Clone)]
struct RevisionValues {
    revision: String,
    title: String,
    discipline: Option<String>,
    standard_code: Option<String>,
    process: Option<String>,
    position: Option<String>,
    joint_type: Option<String>,
    base_material: Option<String>,
    p_no: Option<String>,
    group_no: Option<String>,
    thickness_range: Option<String>,
    od_range: Option<String>,
    backing: Option<String>,
    consumable_range: Option<String>,
    preheat: Option<String>,
    interpass_temperature: Option<String>,
    pwht: Option<String>,
    shielding_gas: Option<String>,
    issued_date: Option<chrono::NaiveDate>,
    approval_date: Option<chrono::NaiveDate>,
    effective_date: Option<chrono::NaiveDate>,
    issuer: Option<String>,
    approver: Option<String>,
    notes: Option<String>,
}

fn current_text(value: Option<&String>) -> Option<&str> {
    value.map(String::as_str)
}

impl RevisionValues {
    fn merged(fields: &WpsRevisionFields, base: Option<&WpsRevisionRow>) -> Self {
        let revision = merged(
            fields.revision.as_deref(),
            base.map(|row| row.revision.as_str()),
        )
        .unwrap_or_default();
        let title =
            merged(fields.title.as_deref(), base.map(|row| row.title.as_str())).unwrap_or_default();
        let process = merged(
            fields.process.as_deref(),
            base.and_then(|row| current_text(row.process.as_ref())),
        )
        .and_then(|raw| wms_core::wps::normalize_process(&raw));
        Self {
            revision: revision.trim().to_string(),
            title: title.trim().to_string(),
            discipline: merged(
                fields.discipline.as_deref(),
                base.and_then(|row| current_text(row.discipline.as_ref())),
            ),
            standard_code: merged(
                fields.standard_code.as_deref(),
                base.and_then(|row| current_text(row.standard_code.as_ref())),
            ),
            process,
            position: merged(
                fields.position.as_deref(),
                base.and_then(|row| current_text(row.position.as_ref())),
            ),
            joint_type: merged(
                fields.joint_type.as_deref(),
                base.and_then(|row| current_text(row.joint_type.as_ref())),
            ),
            base_material: merged(
                fields.base_material.as_deref(),
                base.and_then(|row| current_text(row.base_material.as_ref())),
            ),
            p_no: merged(
                fields.p_no.as_deref(),
                base.and_then(|row| current_text(row.p_no.as_ref())),
            ),
            group_no: merged(
                fields.group_no.as_deref(),
                base.and_then(|row| current_text(row.group_no.as_ref())),
            ),
            thickness_range: merged(
                fields.thickness_range.as_deref(),
                base.and_then(|row| current_text(row.thickness_range.as_ref())),
            ),
            od_range: merged(
                fields.od_range.as_deref(),
                base.and_then(|row| current_text(row.od_range.as_ref())),
            ),
            backing: merged(
                fields.backing.as_deref(),
                base.and_then(|row| current_text(row.backing.as_ref())),
            ),
            consumable_range: merged(
                fields.consumable_range.as_deref(),
                base.and_then(|row| current_text(row.consumable_range.as_ref())),
            ),
            preheat: merged(
                fields.preheat.as_deref(),
                base.and_then(|row| current_text(row.preheat.as_ref())),
            ),
            interpass_temperature: merged(
                fields.interpass_temperature.as_deref(),
                base.and_then(|row| current_text(row.interpass_temperature.as_ref())),
            ),
            pwht: merged(
                fields.pwht.as_deref(),
                base.and_then(|row| current_text(row.pwht.as_ref())),
            ),
            shielding_gas: merged(
                fields.shielding_gas.as_deref(),
                base.and_then(|row| current_text(row.shielding_gas.as_ref())),
            ),
            issued_date: fields.issued_date.or(base.and_then(|row| row.issued_date)),
            approval_date: fields
                .approval_date
                .or(base.and_then(|row| row.approval_date)),
            effective_date: fields
                .effective_date
                .or(base.and_then(|row| row.effective_date)),
            issuer: merged(
                fields.issuer.as_deref(),
                base.and_then(|row| current_text(row.issuer.as_ref())),
            ),
            approver: merged(
                fields.approver.as_deref(),
                base.and_then(|row| current_text(row.approver.as_ref())),
            ),
            notes: merged(
                fields.notes.as_deref(),
                base.and_then(|row| current_text(row.notes.as_ref())),
            ),
        }
    }

    fn validate(&self, status: Option<&str>) -> BTreeMap<String, String> {
        wms_core::wps::revision_validate(wms_core::wps::WpsRevisionFields {
            revision: Some(&self.revision),
            title: Some(&self.title),
            status,
            issued_date: self.issued_date,
            approval_date: self.approval_date,
            effective_date: self.effective_date,
        })
    }
}

// ------------------------------------------------------------- the errors

fn wps_write_error(error: DbError) -> ApiError {
    match constraint_of(&error) {
        Some("idx_wps_document_no") => {
            unique_violation("wpsNo", "A WPS with this number already exists.".into())
        }
        Some("idx_wps_revision_key") => unique_violation(
            "revision",
            "This revision already exists on the WPS.".into(),
        ),
        Some("idx_wps_revision_approved") => unique_violation(
            "status",
            "Another revision of this WPS is already approved.".into(),
        ),
        _ => ApiError::from(error),
    }
}

async fn head_conflict(
    pool: &PgPool,
    id: i64,
    expected: i32,
    current: &WpsHeadRow,
) -> ApiResult<ApiError> {
    let fresh = find_head(pool, id)
        .await?
        .unwrap_or_else(|| current.clone());
    let changed_by = changed_by_ref(pool, fresh.updated_by).await?;
    let who = changed_by
        .as_ref()
        .map(|user| user.display_name.as_str())
        .unwrap_or("somebody else");
    // The current document lets the pending-writes screen offer "use the
    // server's" with a real version instead of a dead button.
    let current_doc = crate::wps::load_document(pool, id)
        .await
        .ok()
        .and_then(|document| serde_json::to_value(document).ok());
    Ok(ApiError::conflict(
        format!("This WPS was changed by {who} while you were editing it."),
        ConflictBody {
            resource: "wps_document".into(),
            id,
            expected_version: expected,
            current_version: fresh.version,
            changed_by,
            changed_at: Some(fresh.updated_at),
            changed_fields: Vec::new(),
            current: current_doc,
        },
    ))
}

async fn revision_conflict(
    pool: &PgPool,
    id: i64,
    expected: i32,
    current: &WpsRevisionRow,
) -> ApiResult<ApiError> {
    let fresh = find_revision(pool, id)
        .await?
        .unwrap_or_else(|| current.clone());
    let changed_by = changed_by_ref(pool, fresh.updated_by).await?;
    let who = changed_by
        .as_ref()
        .map(|user| user.display_name.as_str())
        .unwrap_or("somebody else");
    let current_doc = crate::wps::load_document(pool, fresh.wps_document_id)
        .await
        .ok()
        .and_then(|document| {
            document
                .revisions
                .into_iter()
                .find(|revision| revision.id == id)
        })
        .and_then(|revision| serde_json::to_value(revision).ok());
    Ok(ApiError::conflict(
        format!("This WPS revision was changed by {who} while you were editing it."),
        ConflictBody {
            resource: "wps_revision".into(),
            id,
            expected_version: expected,
            current_version: fresh.version,
            changed_by,
            changed_at: Some(fresh.updated_at),
            changed_fields: Vec::new(),
            current: current_doc,
        },
    ))
}

// ------------------------------------------------------------- head writes

pub async fn create_wps(
    pool: &PgPool,
    code: &str,
    request: &CreateWpsDocumentRequest,
    user: &CurrentUser,
) -> ApiResult<(String, WpsDocumentDto)> {
    let project = find_project_by_code(pool, code, user.org_id).await?;
    ensure_register_permission(pool, user, &project.code, permissions::WPS_EDIT).await?;

    let errors = wms_core::wps::document_validate(wms_core::wps::WpsDocumentFields {
        wps_no: Some(&request.wps_no),
    });
    if !errors.is_empty() {
        return Err(ApiError::validation(errors));
    }

    let mut tx = pool.begin().await?;
    let row = crate::db::query(
        "INSERT INTO wps_document (project_id, wps_no, subcontractor, created_by, updated_by)
         VALUES ($1, $2, $3, $4, $4)
         RETURNING to_jsonb(wps_document)::text AS doc, id",
    )
    .bind(project.id)
    .bind(request.wps_no.trim())
    .bind(clean(&request.subcontractor))
    .bind(user.id)
    .fetch_one(&mut *tx)
    .await
    .map_err(wps_write_error)?;
    let id: i64 = row.get("id");
    let doc = audit_document_from_row(&row, "doc")?;
    record_audit(
        &mut tx,
        user.org_id,
        "wps_document",
        "create",
        None,
        Some(&doc),
        user.id,
    )
    .await?;
    tx.commit().await?;

    Ok((
        new_operation_id(),
        crate::wps::load_document(pool, id).await?,
    ))
}

pub async fn update_wps(
    pool: &PgPool,
    id: i64,
    request: &UpdateWpsDocumentRequest,
    user: &CurrentUser,
) -> ApiResult<(String, WpsDocumentDto)> {
    let current = find_head(pool, id)
        .await?
        .ok_or_else(|| ApiError::not_found("No such WPS."))?;
    let project = find_project_by_id(pool, current.project_id, user.org_id).await?;
    ensure_register_permission(pool, user, &project.code, permissions::WPS_EDIT).await?;

    let wps_no = merged(request.wps_no.as_deref(), Some(&current.wps_no)).unwrap_or_default();
    let errors = wms_core::wps::document_validate(wms_core::wps::WpsDocumentFields {
        wps_no: Some(&wps_no),
    });
    if !errors.is_empty() {
        return Err(ApiError::validation(errors));
    }
    let subcontractor = merged(
        request.subcontractor.as_deref(),
        current.subcontractor.as_deref(),
    );

    let mut tx = pool.begin().await?;
    let row = crate::db::query(
        "WITH snapshot AS MATERIALIZED (
             SELECT to_jsonb(t)::text AS doc FROM wps_document t WHERE t.id = $1
         )
         UPDATE wps_document AS t
         SET wps_no = $2, subcontractor = $3,
             updated_at = now(), updated_by = $4, version = version + 1
         FROM snapshot
         WHERE t.id = $1 AND t.version = $5
         RETURNING snapshot.doc AS before_doc, to_jsonb(t)::text AS after_doc",
    )
    .bind(id)
    .bind(wps_no.trim())
    .bind(&subcontractor)
    .bind(user.id)
    .bind(request.version)
    .fetch_optional(&mut *tx)
    .await
    .map_err(wps_write_error)?;
    let Some(row) = row else {
        tx.rollback().await.ok();
        return Err(head_conflict(pool, id, request.version, &current).await?);
    };
    let before_doc = audit_document_from_row(&row, "before_doc")?;
    let after_doc = audit_document_from_row(&row, "after_doc")?;
    record_audit(
        &mut tx,
        user.org_id,
        "wps_document",
        "update",
        Some(&before_doc),
        Some(&after_doc),
        user.id,
    )
    .await?;
    tx.commit().await?;

    Ok((
        new_operation_id(),
        crate::wps::load_document(pool, id).await?,
    ))
}

pub async fn delete_wps(pool: &PgPool, id: i64, version: i32, user: &CurrentUser) -> ApiResult<()> {
    let current = find_head(pool, id)
        .await?
        .ok_or_else(|| ApiError::not_found("No such WPS."))?;
    let project = find_project_by_id(pool, current.project_id, user.org_id).await?;
    ensure_register_permission(pool, user, &project.code, permissions::WPS_EDIT).await?;

    let approved: i64 = crate::db::query_scalar(
        "SELECT count(*) FROM wps_revision
         WHERE wps_document_id = $1 AND status = 'Approved' AND deleted_at IS NULL",
    )
    .bind(id)
    .fetch_one(pool)
    .await?;
    if approved > 0 {
        return Err(ApiError::rejected_by_rule(
            "Obsolete the approved revision before deleting the WPS.",
        ));
    }
    let used: i64 = crate::db::query_scalar(
        "SELECT (SELECT count(*) FROM joint j
                 JOIN wps_revision r ON r.id = j.wps_revision_id
                 WHERE r.wps_document_id = $1)
              + (SELECT count(*) FROM weld_event e
                 JOIN wps_revision r ON r.id = e.wps_revision_id
                 WHERE r.wps_document_id = $1)
              + (SELECT count(*) FROM qc_repair q
                 JOIN wps_revision r ON r.id = q.wps_revision_id
                 WHERE r.wps_document_id = $1)",
    )
    .bind(id)
    .fetch_one(pool)
    .await?;
    if used > 0 {
        return Err(ApiError::rejected_by_rule(format!(
            "This WPS is used by {used} record(s); obsolete it instead."
        )));
    }

    let mut tx = pool.begin().await?;
    let row = crate::db::query(
        "WITH snapshot AS MATERIALIZED (
             SELECT to_jsonb(t)::text AS doc FROM wps_document t WHERE t.id = $1
         )
         UPDATE wps_document AS t
         SET deleted_at = now(), deleted_by = $2,
             updated_at = now(), updated_by = $2, version = version + 1
         FROM snapshot
         WHERE t.id = $1 AND t.version = $3
         RETURNING snapshot.doc AS before_doc, to_jsonb(t)::text AS after_doc",
    )
    .bind(id)
    .bind(user.id)
    .bind(version)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(row) = row else {
        tx.rollback().await.ok();
        return Err(head_conflict(pool, id, version, &current).await?);
    };
    crate::db::query(
        "UPDATE wps_revision
         SET deleted_at = now(), deleted_by = $2,
             updated_at = now(), updated_by = $2, version = version + 1
         WHERE wps_document_id = $1 AND deleted_at IS NULL",
    )
    .bind(id)
    .bind(user.id)
    .execute(&mut *tx)
    .await?;
    // Files follow their revision into the deleted state - never a hard
    // delete, because the audit can only describe a state that still exists.
    // The content-addressed blobs stay for any other reference.
    let files = crate::db::query(
        "WITH snapshot AS MATERIALIZED (
             SELECT id, to_jsonb(f)::text AS doc FROM wps_file f
             WHERE f.wps_revision_id IN (
                 SELECT id FROM wps_revision WHERE wps_document_id = $1
             ) AND f.deleted_at IS NULL
         )
         UPDATE wps_file f
         SET deleted_at = now(), deleted_by = $2, version = f.version + 1
         FROM snapshot s
         WHERE f.id = s.id
         RETURNING s.doc AS before_doc, to_jsonb(f)::text AS after_doc",
    )
    .bind(id)
    .bind(user.id)
    .fetch_all(&mut *tx)
    .await?;
    for row in files {
        let before_doc = audit_document_from_row(&row, "before_doc")?;
        let after_doc = audit_document_from_row(&row, "after_doc")?;
        record_audit(
            &mut tx,
            user.org_id,
            "wps_file",
            "delete",
            Some(&before_doc),
            Some(&after_doc),
            user.id,
        )
        .await?;
    }
    let before_doc = audit_document_from_row(&row, "before_doc")?;
    let after_doc = audit_document_from_row(&row, "after_doc")?;
    record_audit(
        &mut tx,
        user.org_id,
        "wps_document",
        "delete",
        Some(&before_doc),
        Some(&after_doc),
        user.id,
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

// --------------------------------------------------------- revision writes

pub async fn create_revision(
    pool: &PgPool,
    document_id: i64,
    request: &CreateWpsRevisionRequest,
    user: &CurrentUser,
) -> ApiResult<(String, WpsDocumentDto)> {
    let head = find_head(pool, document_id)
        .await?
        .ok_or_else(|| ApiError::not_found("No such WPS."))?;
    let project = find_project_by_id(pool, head.project_id, user.org_id).await?;
    ensure_register_permission(pool, user, &project.code, permissions::WPS_EDIT).await?;

    let base = match request.clone_from_revision_id {
        None => None,
        Some(source_id) => {
            let source = find_revision(pool, source_id)
                .await?
                .filter(|row| row.wps_document_id == document_id)
                .ok_or_else(|| {
                    ApiError::not_found("No such revision on this WPS to clone from.")
                })?;
            Some(source)
        }
    };
    let values = RevisionValues::merged(&request.fields, base.as_ref());
    let errors = values.validate(None);
    if !errors.is_empty() {
        return Err(ApiError::validation(errors));
    }

    let mut tx = pool.begin().await?;
    let row = crate::db::query(
        "INSERT INTO wps_revision
            (project_id, wps_document_id, revision, title, discipline, standard_code,
             process, position, joint_type, base_material, p_no, group_no,
             thickness_range, od_range, backing, consumable_range, preheat,
             interpass_temperature, pwht, shielding_gas, issued_date, approval_date,
             effective_date, issuer, approver, notes, created_by, updated_by)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14,
                 $15, $16, $17, $18, $19, $20, $21, $22, $23, $24, $25, $26, $27, $27)
         RETURNING to_jsonb(wps_revision)::text AS doc, id",
    )
    .bind(head.project_id)
    .bind(document_id)
    .bind(&values.revision)
    .bind(&values.title)
    .bind(&values.discipline)
    .bind(&values.standard_code)
    .bind(&values.process)
    .bind(&values.position)
    .bind(&values.joint_type)
    .bind(&values.base_material)
    .bind(&values.p_no)
    .bind(&values.group_no)
    .bind(&values.thickness_range)
    .bind(&values.od_range)
    .bind(&values.backing)
    .bind(&values.consumable_range)
    .bind(&values.preheat)
    .bind(&values.interpass_temperature)
    .bind(&values.pwht)
    .bind(&values.shielding_gas)
    .bind(values.issued_date)
    .bind(values.approval_date)
    .bind(values.effective_date)
    .bind(&values.issuer)
    .bind(&values.approver)
    .bind(&values.notes)
    .bind(user.id)
    .fetch_one(&mut *tx)
    .await
    .map_err(wps_write_error)?;
    let doc = audit_document_from_row(&row, "doc")?;
    record_audit(
        &mut tx,
        user.org_id,
        "wps_revision",
        "create",
        None,
        Some(&doc),
        user.id,
    )
    .await?;
    tx.commit().await?;

    Ok((
        new_operation_id(),
        crate::wps::load_document(pool, document_id).await?,
    ))
}

pub async fn update_revision(
    pool: &PgPool,
    id: i64,
    request: &UpdateWpsRevisionRequest,
    user: &CurrentUser,
) -> ApiResult<(String, WpsDocumentDto)> {
    let current = find_revision(pool, id)
        .await?
        .ok_or_else(|| ApiError::not_found("No such WPS revision."))?;
    let project = find_project_by_id(pool, current.project_id, user.org_id).await?;
    ensure_register_permission(pool, user, &project.code, permissions::WPS_EDIT).await?;

    if !wms_core::wps::can_edit(&current.status) {
        return Err(ApiError::rejected_by_rule(format!(
            "A revision in status {} is read-only; clone it into a new draft.",
            current.status
        )));
    }
    let values = RevisionValues::merged(&request.fields, Some(&current));
    let errors = values.validate(None);
    if !errors.is_empty() {
        return Err(ApiError::validation(errors));
    }

    let mut tx = pool.begin().await?;
    let row = crate::db::query(
        "WITH snapshot AS MATERIALIZED (
             SELECT to_jsonb(t)::text AS doc FROM wps_revision t WHERE t.id = $1
         )
         UPDATE wps_revision AS t
         SET revision = $2, title = $3, discipline = $4, standard_code = $5,
             process = $6, position = $7, joint_type = $8, base_material = $9,
             p_no = $10, group_no = $11, thickness_range = $12, od_range = $13,
             backing = $14, consumable_range = $15, preheat = $16,
             interpass_temperature = $17, pwht = $18, shielding_gas = $19,
             issued_date = $20, approval_date = $21, effective_date = $22,
             issuer = $23, approver = $24, notes = $25,
             updated_at = now(), updated_by = $26, version = version + 1
         FROM snapshot
         WHERE t.id = $1 AND t.version = $27
         RETURNING snapshot.doc AS before_doc, to_jsonb(t)::text AS after_doc",
    )
    .bind(id)
    .bind(&values.revision)
    .bind(&values.title)
    .bind(&values.discipline)
    .bind(&values.standard_code)
    .bind(&values.process)
    .bind(&values.position)
    .bind(&values.joint_type)
    .bind(&values.base_material)
    .bind(&values.p_no)
    .bind(&values.group_no)
    .bind(&values.thickness_range)
    .bind(&values.od_range)
    .bind(&values.backing)
    .bind(&values.consumable_range)
    .bind(&values.preheat)
    .bind(&values.interpass_temperature)
    .bind(&values.pwht)
    .bind(&values.shielding_gas)
    .bind(values.issued_date)
    .bind(values.approval_date)
    .bind(values.effective_date)
    .bind(&values.issuer)
    .bind(&values.approver)
    .bind(&values.notes)
    .bind(user.id)
    .bind(request.version)
    .fetch_optional(&mut *tx)
    .await
    .map_err(wps_write_error)?;
    let Some(row) = row else {
        tx.rollback().await.ok();
        return Err(revision_conflict(pool, id, request.version, &current).await?);
    };
    let before_doc = audit_document_from_row(&row, "before_doc")?;
    let after_doc = audit_document_from_row(&row, "after_doc")?;
    record_audit(
        &mut tx,
        user.org_id,
        "wps_revision",
        "update",
        Some(&before_doc),
        Some(&after_doc),
        user.id,
    )
    .await?;
    tx.commit().await?;

    Ok((
        new_operation_id(),
        crate::wps::load_document(pool, current.wps_document_id).await?,
    ))
}

pub async fn delete_revision(
    pool: &PgPool,
    id: i64,
    version: i32,
    user: &CurrentUser,
) -> ApiResult<()> {
    let current = find_revision(pool, id)
        .await?
        .ok_or_else(|| ApiError::not_found("No such WPS revision."))?;
    let project = find_project_by_id(pool, current.project_id, user.org_id).await?;
    ensure_register_permission(pool, user, &project.code, permissions::WPS_EDIT).await?;

    if current.status == wms_core::wps::WPS_STATUS_APPROVED {
        return Err(ApiError::rejected_by_rule(
            "A revision must be obsoleted before it can be deleted.",
        ));
    }
    let used: i64 = crate::db::query_scalar(
        "SELECT (SELECT count(*) FROM joint WHERE wps_revision_id = $1)
              + (SELECT count(*) FROM weld_event WHERE wps_revision_id = $1)
              + (SELECT count(*) FROM qc_repair WHERE wps_revision_id = $1)",
    )
    .bind(id)
    .fetch_one(pool)
    .await?;
    if used > 0 {
        return Err(ApiError::rejected_by_rule(format!(
            "This revision is used by {used} record(s) and cannot be deleted."
        )));
    }

    let mut tx = pool.begin().await?;
    let row = crate::db::query(
        "WITH snapshot AS MATERIALIZED (
             SELECT to_jsonb(t)::text AS doc FROM wps_revision t WHERE t.id = $1
         )
         UPDATE wps_revision AS t
         SET deleted_at = now(), deleted_by = $2,
             updated_at = now(), updated_by = $2, version = version + 1
         FROM snapshot
         WHERE t.id = $1 AND t.version = $3
         RETURNING snapshot.doc AS before_doc, to_jsonb(t)::text AS after_doc",
    )
    .bind(id)
    .bind(user.id)
    .bind(version)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(row) = row else {
        tx.rollback().await.ok();
        return Err(revision_conflict(pool, id, version, &current).await?);
    };
    let before_doc = audit_document_from_row(&row, "before_doc")?;
    let after_doc = audit_document_from_row(&row, "after_doc")?;
    record_audit(
        &mut tx,
        user.org_id,
        "wps_revision",
        "delete",
        Some(&before_doc),
        Some(&after_doc),
        user.id,
    )
    .await?;
    let files = crate::db::query(
        "WITH snapshot AS MATERIALIZED (
             SELECT id, to_jsonb(f)::text AS doc FROM wps_file f
             WHERE f.wps_revision_id = $1 AND f.deleted_at IS NULL
         )
         UPDATE wps_file f
         SET deleted_at = now(), deleted_by = $2, version = f.version + 1
         FROM snapshot s
         WHERE f.id = s.id
         RETURNING s.doc AS before_doc, to_jsonb(f)::text AS after_doc",
    )
    .bind(id)
    .bind(user.id)
    .fetch_all(&mut *tx)
    .await?;
    for row in files {
        let before_doc = audit_document_from_row(&row, "before_doc")?;
        let after_doc = audit_document_from_row(&row, "after_doc")?;
        record_audit(
            &mut tx,
            user.org_id,
            "wps_file",
            "delete",
            Some(&before_doc),
            Some(&after_doc),
            user.id,
        )
        .await?;
    }
    tx.commit().await?;
    Ok(())
}

// ------------------------------------------------------------ the transitions

pub async fn approve_revision(
    pool: &PgPool,
    id: i64,
    request: &WpsRevisionActionRequest,
    user: &CurrentUser,
) -> ApiResult<(String, WpsDocumentDto)> {
    let current = find_revision(pool, id)
        .await?
        .ok_or_else(|| ApiError::not_found("No such WPS revision."))?;
    let project = find_project_by_id(pool, current.project_id, user.org_id).await?;
    ensure_register_permission(pool, user, &project.code, permissions::QUALITY_APPROVE).await?;

    if !wms_core::wps::can_approve(&current.status) {
        return Err(ApiError::rejected_by_rule(format!(
            "Only a Draft can be approved (this is {}).",
            current.status
        )));
    }

    let mut tx = pool.begin().await?;
    // Two approvals racing on one head would each see "no approved revision".
    // The head lock makes them take turns: the second sees the first's result
    // and demotes it, so the partial unique index never sees two Approved rows.
    let locked = crate::db::query(
        "SELECT id FROM wps_document WHERE id = $1 AND deleted_at IS NULL FOR UPDATE",
    )
    .bind(current.wps_document_id)
    .fetch_optional(&mut *tx)
    .await?;
    if locked.is_none() {
        tx.rollback().await.ok();
        return Err(ApiError::not_found("No such WPS."));
    }

    let demoted = crate::db::query(
        "WITH snapshot AS MATERIALIZED (
             SELECT to_jsonb(t)::text AS doc FROM wps_revision t
             WHERE t.wps_document_id = $1 AND t.status = 'Approved' AND t.deleted_at IS NULL
         )
         UPDATE wps_revision AS t
         SET status = 'Obsolete', updated_at = now(), updated_by = $2,
             version = version + 1
         FROM snapshot
         WHERE t.wps_document_id = $1 AND t.status = 'Approved' AND t.deleted_at IS NULL
         RETURNING snapshot.doc AS before_doc, to_jsonb(t)::text AS after_doc",
    )
    .bind(current.wps_document_id)
    .bind(user.id)
    .fetch_all(&mut *tx)
    .await?;
    for row in demoted {
        let before_doc = audit_document_from_row(&row, "before_doc")?;
        let after_doc = audit_document_from_row(&row, "after_doc")?;
        record_audit(
            &mut tx,
            user.org_id,
            "wps_revision",
            "obsolete",
            Some(&before_doc),
            Some(&after_doc),
            user.id,
        )
        .await?;
    }

    let row = crate::db::query(
        "WITH snapshot AS MATERIALIZED (
             SELECT to_jsonb(t)::text AS doc FROM wps_revision t WHERE t.id = $1
         )
         UPDATE wps_revision AS t
         SET status = 'Approved', updated_at = now(), updated_by = $2,
             version = version + 1
         FROM snapshot
         WHERE t.id = $1 AND t.status = 'Draft' AND t.version = $3 AND t.deleted_at IS NULL
         RETURNING snapshot.doc AS before_doc, to_jsonb(t)::text AS after_doc",
    )
    .bind(id)
    .bind(user.id)
    .bind(request.version)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(row) = row else {
        tx.rollback().await.ok();
        return Err(revision_conflict(pool, id, request.version, &current).await?);
    };
    let before_doc = audit_document_from_row(&row, "before_doc")?;
    let after_doc = audit_document_from_row(&row, "after_doc")?;
    record_audit(
        &mut tx,
        user.org_id,
        "wps_revision",
        "approve",
        Some(&before_doc),
        Some(&after_doc),
        user.id,
    )
    .await?;
    tx.commit().await?;

    Ok((
        new_operation_id(),
        crate::wps::load_document(pool, current.wps_document_id).await?,
    ))
}

pub async fn obsolete_revision(
    pool: &PgPool,
    id: i64,
    request: &WpsRevisionActionRequest,
    user: &CurrentUser,
) -> ApiResult<(String, WpsDocumentDto)> {
    let current = find_revision(pool, id)
        .await?
        .ok_or_else(|| ApiError::not_found("No such WPS revision."))?;
    let project = find_project_by_id(pool, current.project_id, user.org_id).await?;
    ensure_register_permission(pool, user, &project.code, permissions::QUALITY_APPROVE).await?;

    if !wms_core::wps::can_obsolete(&current.status) {
        return Err(ApiError::rejected_by_rule(format!(
            "Only an Approved revision can be obsoleted (this is {}).",
            current.status
        )));
    }

    let mut tx = pool.begin().await?;
    let row = crate::db::query(
        "WITH snapshot AS MATERIALIZED (
             SELECT to_jsonb(t)::text AS doc FROM wps_revision t WHERE t.id = $1
         )
         UPDATE wps_revision AS t
         SET status = 'Obsolete', updated_at = now(), updated_by = $2,
             version = version + 1
         FROM snapshot
         WHERE t.id = $1 AND t.status = 'Approved' AND t.version = $3 AND t.deleted_at IS NULL
         RETURNING snapshot.doc AS before_doc, to_jsonb(t)::text AS after_doc",
    )
    .bind(id)
    .bind(user.id)
    .bind(request.version)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(row) = row else {
        tx.rollback().await.ok();
        return Err(revision_conflict(pool, id, request.version, &current).await?);
    };
    let before_doc = audit_document_from_row(&row, "before_doc")?;
    let after_doc = audit_document_from_row(&row, "after_doc")?;
    record_audit(
        &mut tx,
        user.org_id,
        "wps_revision",
        "obsolete",
        Some(&before_doc),
        Some(&after_doc),
        user.id,
    )
    .await?;
    tx.commit().await?;

    Ok((
        new_operation_id(),
        crate::wps::load_document(pool, current.wps_document_id).await?,
    ))
}
/// Link every joint waiting for one raw WPS number to an approved revision.
///
/// <para>The revision must be live, in THIS project and Approved: linking to
/// a Draft would let work cite a document nobody approved, and linking to
/// another project's WPS would cross a fence through a text match.</para>
pub async fn resolve_review(
    pool: &PgPool,
    code: &str,
    request: &wms_contract::wps::ResolveWpsReviewRequest,
    user: &CurrentUser,
) -> ApiResult<(String, i64)> {
    let project = find_project_by_code(pool, code, user.org_id).await?;
    ensure_register_permission(pool, user, &project.code, permissions::WPS_EDIT).await?;

    let revision = find_revision(pool, request.revision_id)
        .await?
        .ok_or_else(|| ApiError::not_found("No such WPS revision."))?;
    // The revision's own project runs the org fence first: a revision of
    // another organisation is missing, not a 422 that confirms it exists.
    let revision_project = find_project_by_id(pool, revision.project_id, user.org_id).await?;
    if revision_project.id != project.id {
        return Err(ApiError::rejected_by_rule(
            "The WPS revision must belong to this project.",
        ));
    }
    if revision.status != wms_core::wps::WPS_STATUS_APPROVED {
        return Err(ApiError::rejected_by_rule(
            "Only an Approved WPS revision can be linked to joints.",
        ));
    }

    let raw = request.wps_no_raw.trim();
    let mut tx = pool.begin().await?;
    let rows = crate::db::query(
        "WITH snapshot AS MATERIALIZED (
             SELECT id, to_jsonb(j)::text AS doc
             FROM joint j
             WHERE j.project_id = $1 AND j.wps_needs_review AND j.wps_no_raw = $2
         )
         UPDATE joint j
         SET wps_revision_id = $3, wps_needs_review = false,
             updated_at = now(), updated_by = $4
         FROM snapshot s
         WHERE j.id = s.id
         RETURNING s.doc AS before_doc, to_jsonb(j)::text AS after_doc",
    )
    .bind(project.id)
    .bind(raw)
    .bind(request.revision_id)
    .bind(user.id)
    .fetch_all(&mut *tx)
    .await?;
    if rows.is_empty() {
        tx.rollback().await.ok();
        return Err(ApiError::rejected_by_rule(format!(
            "No joint is waiting for WPS '{raw}' any more."
        )));
    }
    let count = rows.len() as i64;
    for row in rows {
        let before_doc = audit_document_from_row(&row, "before_doc")?;
        let after_doc = audit_document_from_row(&row, "after_doc")?;
        record_audit(
            &mut tx,
            user.org_id,
            "joint",
            "wps_link",
            Some(&before_doc),
            Some(&after_doc),
            user.id,
        )
        .await?;
    }
    tx.commit().await?;
    Ok((new_operation_id(), count))
}
