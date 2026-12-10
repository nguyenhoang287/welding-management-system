use super::*;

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
